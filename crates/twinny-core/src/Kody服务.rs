use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use thiserror::Error;
#[cfg(test)]
use tokio::io::AsyncRead;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{OwnedRwLockReadGuard, OwnedSemaphorePermit, RwLock, Semaphore, oneshot};

use crate::command_router::{
    Kody命令, Kody能力, 严重度, 仓库身份, 命令, 命令协议值, 命令错误, 完成审查, 审查协调器,
    审查类型, 审查请求决定, 审查请求签名, 意见筛选, 拉取请求键, 目标覆盖, 能力协议值, 解析斜杠命令,
};

const 外部命令超时: Duration = Duration::from_secs(20);
const 审查历史初始上限: usize = 20;
const 审查历史最大上限: usize = 100;
const 错误输出上限: usize = 2 * 1024;
const 标准输出上限: usize = 8 * 1024 * 1024;
const 同步页数上限: usize = 20;
const 意见快照有效期: Duration = Duration::from_secs(10 * 60);
const 意见快照绝对寿命: Duration = Duration::from_secs(60 * 60);
const 意见快照数量上限: usize = 8;
const 意见快照字节上限: usize = 16 * 1024 * 1024;
const 意见响应字节上限: usize = 8 * 1024 * 1024 - 16 * 1024;

const 末次快照查询: &str = r#"
query ReviewSnapshot($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      number headRefOid baseRefOid headRepository { nameWithOwner } url isDraft state
    }
  }
}
"#;

const 根评论查询: &str = r#"
query($owner: String!, $name: String!, $number: Int!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      number headRefOid baseRefOid headRepository { nameWithOwner } url isDraft state
      comments(first: 100, after: $cursor) {
        pageInfo { hasNextPage endCursor }
        nodes { id body createdAt url author { login } }
      }
    }
  }
}
"#;

const 审查正文查询: &str = r#"
query($owner: String!, $name: String!, $number: Int!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      number headRefOid baseRefOid headRepository { nameWithOwner } url isDraft state
      reviews(first: 100, after: $cursor) {
        pageInfo { hasNextPage endCursor }
        nodes { id body state submittedAt url commit { oid } author { login } }
      }
    }
  }
}
"#;

const 审查线程查询: &str = r#"
query($owner: String!, $name: String!, $number: Int!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      number headRefOid baseRefOid headRepository { nameWithOwner } url isDraft state
      reviewThreads(first: 100, after: $cursor) {
        pageInfo { hasNextPage endCursor }
        nodes {
          id isResolved isOutdated path line originalLine
          comments(first: 100) {
            pageInfo { hasNextPage endCursor }
            nodes { id body createdAt url commit { oid } author { login } }
          }
        }
      }
    }
  }
}
"#;

const 线程评论查询: &str = r#"
query($threadId: ID!, $cursor: String) {
  node(id: $threadId) {
    ... on PullRequestReviewThread {
      pullRequest { number headRefOid baseRefOid headRepository { nameWithOwner } url isDraft state }
      comments(first: 100, after: $cursor) {
        pageInfo { hasNextPage endCursor }
        nodes { id body createdAt url commit { oid } author { login } }
      }
    }
  }
}
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kody运行上下文 {
    pub 工作树: PathBuf,
    pub 配置指纹: String,
    pub 范围指纹: String,
    pub 调用者: Kody调用者,
    pub 截止时间: Instant,
    pub 审查写入启动截止时间: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kody调用者 {
    宿主,
    访客,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum Kody执行错误 {
    #[error(transparent)]
    命令无效(#[from] 命令错误),
    #[error("外部命令缺少可用程序：{0}")]
    程序缺失(&'static str),
    #[error("外部命令执行失败：{0}，退出码 {1}")]
    命令失败(&'static str, String),
    #[error("外部命令执行超时：{0}，结果未确认")]
    命令超时(&'static str),
    #[error("外部命令输出无法解析：{0}")]
    输出无效(&'static str),
    #[error("外部命令启动后结果未知：{0}")]
    命令结果未知(&'static str),
    #[error("工作树不是有效的 Git 仓库")]
    工作树无效,
    #[error("无法从 origin 识别 GitHub 仓库")]
    GitHub仓库无效,
    #[error("当前上下文没有唯一的开放 Pull Request")]
    未选择拉取请求(Vec<Value>),
    #[error("命令尚未接入真实执行能力：{0}")]
    尚未支持(&'static str),
    #[error("调用者无权执行 Kody 工程操作")]
    权限拒绝,
    #[error("Kody 工程操作在开始副作用前已过期：{0}")]
    请求过期(&'static str),
    #[error("Pull Request 状态已变化，未发送审查请求")]
    拉取请求状态已变化,
    #[error("Kody 本地协调状态不可用")]
    协调状态不可用,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct 拉取请求快照 {
    pub 编号: u64,
    pub 头提交: String,
    pub 基础提交: String,
    pub 来源仓库: Option<仓库身份>,
    pub 来源链接: String,
    pub 草稿: bool,
    pub 状态: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct 定位结果 {
    仓库: 仓库身份,
    分支: String,
    本地头提交: String,
    拉取请求: 拉取请求快照,
}

#[derive(Debug, Clone)]
pub struct Kody服务 {
    kodus程序: PathBuf,
    gh程序: PathBuf,
    git程序: PathBuf,
    #[cfg(windows)]
    默认程序: bool,
    #[cfg(windows)]
    安全搜索路径: Option<std::ffi::OsString>,
    审查协调器: Arc<Mutex<审查协调器>>,
    #[cfg(test)]
    测试触发锁根: Option<PathBuf>,
    意见快照: Arc<Mutex<Vec<意见快照>>>,
    后台评论回执: bool,
    回执交接名额: Arc<Semaphore>,
    评论写入关停: Arc<评论写入关停>,
}

#[derive(Debug, Default)]
struct 评论写入关停 {
    停止接收: AtomicBool,
    在途写入: Arc<RwLock<()>>,
    落盘失败: AtomicBool,
    未交付的未知提交: AtomicUsize,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct 评论关停结果 {
    pub 等待超时: bool,
    pub 落盘失败: bool,
    pub 提交结果未知: bool,
}

#[derive(Debug, Clone)]
struct 意见快照 {
    标识: String,
    创建时间: Instant,
    有效截止: Instant,
    工作树: PathBuf,
    配置指纹: String,
    范围指纹: String,
    调用者: Kody调用者,
    目标: 目标覆盖,
    筛选: 意见筛选,
    结果: Arc<Value>,
    字节: usize,
    续页: Vec<(usize, usize)>,
}

struct 审查触发锁 {
    路径: PathBuf,
    保留: bool,
    _拥有锁: std::fs::File,
}

const 评论回执名: &str = "评论回执.json";
static 评论回执名额: Semaphore = Semaphore::const_new(4);
const 回执交接上限: u32 = 16;

impl Kody服务 {
    fn 派发评论回执(
        &self,
        触发锁: 审查触发锁,
        回执交接许可: OwnedSemaphorePermit,
        写入登记: OwnedRwLockReadGuard<()>,
        (主机, 提交, 评论编号): (String, String, u64),
    ) -> tokio::task::JoinHandle<bool> {
        let 关停 = self.评论写入关停.clone();
        tokio::spawn(async move {
            let 已保存 = 有界文件系统操作(&评论回执名额, move || {
                Ok(触发锁.写入评论回执(&主机, &提交, 评论编号).is_ok())
            })
            .await
            .unwrap_or(false);
            if !已保存 {
                关停.落盘失败.store(true, Ordering::Release);
            }
            drop(写入登记);
            drop(回执交接许可);
            已保存
        })
    }
}

impl 审查触发锁 {
    fn 写入评论回执(
        &self, 主机: &str, 提交: &str, 评论编号: u64
    ) -> std::io::Result<()> {
        let mut 文件 = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.路径.join(评论回执名))?;
        serde_json::to_writer(&mut 文件, &(主机, 提交, 评论编号))?;
        文件.flush()?;
        文件.sync_all()
    }

    fn 读取评论回执(&self) -> Option<(String, String, u64)> {
        let 路径 = self.路径.join(评论回执名);
        if !std::fs::symlink_metadata(&路径).ok()?.is_file() {
            return None;
        }
        let mut 内容 = Vec::new();
        std::fs::File::open(路径)
            .ok()?
            .take(1025)
            .read_to_end(&mut 内容)
            .ok()?;
        if 内容.len() > 1024 {
            return None;
        }
        let 回执: (String, String, u64) = serde_json::from_slice(&内容).ok()?;
        (!回执.0.is_empty() && !回执.1.is_empty() && 回执.2 > 0).then_some(回执)
    }

    fn 复用已结案预留(&mut self) -> std::io::Result<()> {
        std::fs::remove_file(self.路径.join(评论回执名))?;
        self.保留 = false;
        Ok(())
    }
}

impl Drop for 审查触发锁 {
    fn drop(&mut self) {
        if !self.保留 {
            let _ = std::fs::remove_dir_all(&self.路径);
        }
        // 显式解锁，避免 fork 或复制的文件句柄延长锁的生命周期。
        let _ = self._拥有锁.unlock();
    }
}

impl Kody执行错误 {
    fn 写入结果未知(&self) -> bool {
        matches!(self, Self::命令超时(_) | Self::命令结果未知(_))
    }
}

fn 获取审查触发锁(
    仓库: &仓库身份, 编号: u64
) -> std::io::Result<Option<审查触发锁>> {
    let 根 = 用户状态目录()?.join("kody-review-locks");
    获取审查触发锁于根(仓库, 编号, &根)
}

fn 获取审查触发锁于根(
    仓库: &仓库身份,
    编号: u64,
    根: &Path,
) -> std::io::Result<Option<审查触发锁>> {
    std::fs::create_dir_all(根)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(根, std::fs::Permissions::from_mode(0o700))?;
    }
    let 标识 = 十六进制摘要(format!("{}\0{编号}", 仓库.全名()).as_bytes());
    // 固定数量的锁槽避免每个 PR 永久产生独立锁文件；碰撞时保守拒绝并发触发。
    let 拥有锁 = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(根.join(format!("{}.owner", &标识[..2])))?;
    match 拥有锁.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
        Err(std::fs::TryLockError::Error(错误)) => return Err(错误),
    }
    let 路径 = 根.join(标识);
    match std::fs::create_dir(&路径) {
        Ok(()) => Ok(Some(审查触发锁 {
            路径,
            保留: false,
            _拥有锁: 拥有锁,
        })),
        Err(错误) if 错误.kind() == std::io::ErrorKind::AlreadyExists => {
            // 无回执意味着可能仍有未知写入。只让具备完整回执的占位进入远端核对。
            if !std::fs::symlink_metadata(&路径)?.is_dir() {
                return Ok(None);
            }
            let 锁 = 审查触发锁 {
                路径,
                保留: true,
                _拥有锁: 拥有锁,
            };
            Ok(锁.读取评论回执().is_some().then_some(锁))
        }
        Err(错误) => Err(错误),
    }
}

fn 用户状态目录() -> std::io::Result<PathBuf> {
    #[cfg(windows)]
    if let Some(根) = std::env::var_os("LOCALAPPDATA") {
        return Ok(PathBuf::from(根).join("Twinny").join("state"));
    }
    if let Some(根) = std::env::var_os("XDG_STATE_HOME") {
        return Ok(PathBuf::from(根).join("twinny"));
    }
    if let Some(家目录) = std::env::var_os("HOME") {
        return Ok(PathBuf::from(家目录)
            .join(".local")
            .join("state")
            .join("twinny"));
    }
    Err(std::io::Error::other("用户状态目录不可用"))
}

impl Default for Kody服务 {
    fn default() -> Self {
        Self {
            #[cfg(windows)]
            kodus程序: PathBuf::new(),
            #[cfg(not(windows))]
            kodus程序: PathBuf::from("kodus"),
            #[cfg(windows)]
            gh程序: PathBuf::new(),
            #[cfg(not(windows))]
            gh程序: PathBuf::from("gh"),
            #[cfg(windows)]
            git程序: PathBuf::new(),
            #[cfg(not(windows))]
            git程序: PathBuf::from("git"),
            #[cfg(windows)]
            默认程序: true,
            #[cfg(windows)]
            安全搜索路径: None,
            审查协调器: Arc::new(Mutex::new(审查协调器::default())),
            #[cfg(test)]
            测试触发锁根: None,
            意见快照: Arc::new(Mutex::new(Vec::new())),
            后台评论回执: false,
            回执交接名额: Arc::new(Semaphore::new(回执交接上限 as usize)),
            评论写入关停: Arc::default(),
        }
    }
}

pub struct 已授权审查命令(Kody命令);

impl 已授权审查命令 {
    pub fn 解析(输入: &str, 调用者: Kody调用者) -> Result<Self, Kody执行错误> {
        let 命令::Kody(命令) = 解析斜杠命令(输入)?;
        if 调用者 != Kody调用者::宿主 && !matches!(命令, Kody命令::帮助 { .. }) {
            return Err(Kody执行错误::权限拒绝);
        }
        Ok(Self(命令))
    }

    pub fn 是帮助(&self) -> bool {
        matches!(self.0, Kody命令::帮助 { .. })
    }
}

impl Kody服务 {
    pub fn 使用程序(kodus: PathBuf, gh: PathBuf, git: PathBuf) -> Self {
        Self {
            kodus程序: kodus,
            gh程序: gh,
            git程序: git,
            #[cfg(windows)]
            默认程序: false,
            #[cfg(windows)]
            安全搜索路径: None,
            审查协调器: Arc::new(Mutex::new(审查协调器::default())),
            #[cfg(test)]
            测试触发锁根: None,
            意见快照: Arc::new(Mutex::new(Vec::new())),
            后台评论回执: false,
            回执交接名额: Arc::new(Semaphore::new(回执交接上限 as usize)),
            评论写入关停: Arc::default(),
        }
    }

    fn 取得触发锁(
        &self,
        仓库: &仓库身份,
        编号: u64,
    ) -> std::io::Result<Option<审查触发锁>> {
        #[cfg(test)]
        if let Some(根) = &self.测试触发锁根 {
            return 获取审查触发锁于根(仓库, 编号, 根);
        }
        获取审查触发锁(仓库, 编号)
    }

    pub fn 使用后台评论回执(mut self) -> Self {
        self.后台评论回执 = true;
        self
    }

    pub fn 停止接收评论写入(&self) {
        self.评论写入关停.停止接收.store(true, Ordering::Release);
    }

    /// 停止接收新写入，限时等待已登记的评论提交及回执落盘。
    /// 等待超时后仍保持关停，并保留已知失败和未知提交的记录。
    pub async fn 等待评论回执交接(&self, 上限: Duration) -> 评论关停结果 {
        self.停止接收评论写入();
        let 关停 = &self.评论写入关停;
        let 屏障 = tokio::time::timeout(上限, 关停.在途写入.write()).await;
        评论关停结果 {
            等待超时: 屏障.is_err(),
            落盘失败: 关停.落盘失败.load(Ordering::Acquire),
            提交结果未知: self.存在未交付的未知评论(),
        }
    }

    pub fn 存在未交付的未知评论(&self) -> bool {
        self.评论写入关停.未交付的未知提交.load(Ordering::Acquire) != 0
    }

    /// 对本服务已登记的每条未知评论响应，在写出并刷新后确认一次。
    pub fn 确认未知评论已交付(&self) {
        let _ = self.评论写入关停.未交付的未知提交.try_update(
            Ordering::AcqRel,
            Ordering::Acquire,
            |数量| 数量.checked_sub(1),
        );
    }

    fn 登记评论写入(&self) -> Result<OwnedRwLockReadGuard<()>, Kody执行错误> {
        let 关停 = &self.评论写入关停;
        let 登记 = 关停
            .在途写入
            .clone()
            .try_read_owned()
            .map_err(|_| Kody执行错误::请求过期("审查评论"))?;
        if 关停.停止接收.load(Ordering::Acquire) {
            return Err(Kody执行错误::请求过期("审查评论"));
        }
        Ok(登记)
    }

    pub async fn 执行(
        &self,
        输入: &str,
        上下文: &Kody运行上下文,
    ) -> Result<Value, Kody执行错误> {
        let 命令 = 已授权审查命令::解析(输入, 上下文.调用者)?;
        self.执行已授权(命令, 上下文).await
    }

    pub async fn 执行已授权(
        &self,
        已授权审查命令(命令): 已授权审查命令,
        上下文: &Kody运行上下文,
    ) -> Result<Value, Kody执行错误> {
        if matches!(&命令, Kody命令::帮助 { .. }) {
            let 结果 = json!({
                "command": 命令协议值(&crate::command_router::命令::Kody(命令.clone())),
                "capabilitiesStatus": "unknown",
            });
            return Ok(添加显示文本(结果, &命令));
        }
        if 上下文.调用者 != Kody调用者::宿主 {
            return Err(Kody执行错误::权限拒绝);
        }
        if Instant::now() >= 上下文.截止时间 {
            return Err(Kody执行错误::请求过期("命令执行"));
        }
        if let Kody命令::意见 { 目标, 筛选 } = &命令
            && 筛选.快照.is_some()
        {
            return self
                .续页意见(目标, 筛选, 上下文)
                .map(|结果| 添加显示文本(结果, &命令));
        }
        #[cfg(windows)]
        if self.默认程序 {
            let 解析 = 解析Windows程序(Some(上下文.工作树.clone()));
            let (kodus程序, gh程序, git程序, 搜索路径) =
                tokio::time::timeout_at(上下文.截止时间.into(), 解析)
                    .await
                    .map_err(|_| Kody执行错误::请求过期("外部程序查找"))??;
            if Instant::now() >= 上下文.截止时间 {
                return Err(Kody执行错误::请求过期("外部程序查找"));
            }
            let mut 服务 = self.clone();
            服务.kodus程序 = kodus程序;
            服务.gh程序 = gh程序;
            服务.git程序 = git程序;
            服务.安全搜索路径 = Some(搜索路径);
            服务.默认程序 = false;
            return 服务.执行内部(命令, 上下文).await;
        }
        核验Kody工作树(&上下文.工作树, 上下文.截止时间).await?;
        self.执行内部(命令, 上下文).await
    }

    async fn 执行内部(
        &self,
        命令: Kody命令,
        上下文: &Kody运行上下文,
    ) -> Result<Value, Kody执行错误> {
        let 显示命令 = 命令.clone();
        let 结果 = async {
            let 能力 = self.检测能力().await;
            能力
                .确认可执行(&命令)
                .map_err(|_| Kody执行错误::程序缺失("Kody 或 GitHub"))?;
            match 命令 {
                Kody命令::工作台 { 目标 } | Kody命令::状态 { 目标 } => {
                    self.状态(&目标, 上下文, &能力).await
                }
                Kody命令::审查(请求) => {
                    let 定位 = self.定位(&请求.目标, 上下文).await?;
                    let 历史 = self.审查历史(&定位, 上下文).await?;
                    let 键 = 拉取请求键 {
                        仓库: 定位.仓库.clone(),
                        编号: 定位.拉取请求.编号,
                    };
                    if let Some(活动) = 活动审查(&历史) {
                        self.审查协调器
                            .lock()
                            .map_err(|_| Kody执行错误::协调状态不可用)?
                            .标记进行中(&键);
                        Ok(json!({
                            "status":"existing_review",
                            "submitted":false,
                            "coverage":"unknown",
                            "active":活动,
                            "pullRequest":拉取请求协议值(&定位.拉取请求),
                        }))
                    } else if let Some(完成) = 可复用覆盖(&历史, &定位.拉取请求.头提交)?
                    {
                        let 签名 = self.构建审查签名(&定位, &历史, 请求.类型, 上下文).await?;
                        let 已审提交 = 完成
                            .get("reviewedCommitSha")
                            .and_then(Value::as_str)
                            .unwrap_or(&定位.拉取请求.头提交)
                            .to_owned();
                        let 来源链接 = 完成
                            .get("url")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        self.审查协调器
                            .lock()
                            .map_err(|_| Kody执行错误::协调状态不可用)?
                            .标记完成(
                                &键,
                                完成审查 {
                                    签名: 签名.clone(),
                                    已审提交,
                                    来源链接,
                                    远端运行标识: 完成
                                        .get("executionId")
                                        .and_then(Value::as_str)
                                        .map(str::to_owned),
                                },
                            );
                        Ok(json!({
                            "status":"reused",
                            "submitted":false,
                            "coverage":"current",
                            "evidence":完成,
                            "pullRequest":拉取请求协议值(&定位.拉取请求),
                        }))
                    } else {
                        let 写入期限 = 上下文
                            .审查写入启动截止时间
                            .unwrap_or(上下文.截止时间)
                            .min(上下文.截止时间);
                        if Instant::now() >= 写入期限 {
                            return Err(Kody执行错误::请求过期("审查评论"));
                        }
                        let 回执交接许可 = self
                            .回执交接名额
                            .clone()
                            .try_acquire_owned()
                            .map_err(|_| Kody执行错误::协调状态不可用)?;
                        let mut 触发锁 = self
                            .取得触发锁(&定位.仓库, 定位.拉取请求.编号)
                            .map_err(|_| Kody执行错误::协调状态不可用)?;
                        if let Some(锁) = &mut 触发锁
                            && 锁.保留
                        {
                            let 已结案 = match 锁.读取评论回执() {
                                Some((主机, 提交, 评论))
                                    if 主机 == "github.com"
                                        && Some(主机.as_str())
                                            == 拉取请求主机(&定位.拉取请求.来源链接)
                                        && 提交 != 定位.拉取请求.头提交 =>
                                {
                                    tokio::time::timeout_at(
                                        写入期限.into(),
                                        self.评论已结案(&定位, 评论, 上下文),
                                    )
                                    .await
                                    .unwrap_or(false)
                                }
                                _ => false,
                            };
                            if 已结案 {
                                锁.复用已结案预留()
                                    .map_err(|_| Kody执行错误::协调状态不可用)?;
                                self.审查协调器
                                    .lock()
                                    .map_err(|_| Kody执行错误::协调状态不可用)?
                                    .标记失败(&键);
                            }
                        }
                        let Some(mut 触发锁) = 触发锁.filter(|锁| !锁.保留) else {
                            return Ok(json!({
                                "status":"coordination_busy",
                                "submitted":false,
                                "coverage":"unknown",
                                "message":"审查触发预留未解除，请核验远端审查状态",
                                "pullRequest":拉取请求协议值(&定位.拉取请求),
                            }));
                        };
                        let 最新拉取请求 = tokio::time::timeout_at(
                            写入期限.into(),
                            self.读取拉取请求(&定位.仓库, 定位.拉取请求.编号, None, 上下文),
                        )
                        .await
                        .map_err(|_| Kody执行错误::请求过期("锁内 Pull Request 查询"))??;
                        if 最新拉取请求 != 定位.拉取请求 {
                            return Err(Kody执行错误::拉取请求状态已变化);
                        }
                        let 历史 = tokio::time::timeout_at(
                            写入期限.into(),
                            self.按初始条数上限读取审查历史(
                                &定位,
                                上下文,
                                历史.len().saturating_add(1),
                            ),
                        )
                        .await
                        .map_err(|_| Kody执行错误::请求过期("锁内审查历史查询"))??;
                        if let Some(活动) = 活动审查(&历史) {
                            return Ok(json!({
                                "status":"existing_review",
                                "submitted":false,
                                "coverage":"unknown",
                                "active":活动,
                                "pullRequest":拉取请求协议值(&定位.拉取请求),
                            }));
                        }
                        if let Some(完成) = 可复用覆盖(&历史, &定位.拉取请求.头提交)?
                        {
                            let 签名 = tokio::time::timeout_at(
                                写入期限.into(),
                                self.构建审查签名(&定位, &历史, 请求.类型, 上下文),
                            )
                            .await
                            .map_err(|_| Kody执行错误::请求过期("锁内审查签名查询"))??;
                            let 已审提交 = 完成
                                .get("reviewedCommitSha")
                                .and_then(Value::as_str)
                                .unwrap_or(&定位.拉取请求.头提交)
                                .to_owned();
                            let 来源链接 = 完成
                                .get("url")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned();
                            self.审查协调器
                                .lock()
                                .map_err(|_| Kody执行错误::协调状态不可用)?
                                .标记完成(
                                    &键,
                                    完成审查 {
                                        签名,
                                        已审提交,
                                        来源链接,
                                        远端运行标识: 完成
                                            .get("executionId")
                                            .and_then(Value::as_str)
                                            .map(str::to_owned),
                                    },
                                );
                            return Ok(json!({
                                "status":"reused",
                                "submitted":false,
                                "coverage":"current",
                                "evidence":完成,
                                "pullRequest":拉取请求协议值(&定位.拉取请求),
                            }));
                        }
                        {
                            let 历史协调 = 分析历史协调状态(&历史, &定位.拉取请求.头提交)?;
                            let mut 协调器 = self
                                .审查协调器
                                .lock()
                                .map_err(|_| Kody执行错误::协调状态不可用)?;
                            应用历史协调状态(
                                &mut 协调器,
                                &键,
                                &定位.拉取请求.头提交,
                                &历史协调,
                            )?;
                        }
                        let 签名 = tokio::time::timeout_at(
                            写入期限.into(),
                            self.构建审查签名(&定位, &历史, 请求.类型, 上下文),
                        )
                        .await
                        .map_err(|_| Kody执行错误::请求过期("锁内审查签名查询"))??;
                        let 写入目标 = tokio::time::timeout_at(
                            写入期限.into(),
                            self.读取拉取请求(&定位.仓库, 定位.拉取请求.编号, None, 上下文),
                        )
                        .await
                        .map_err(|_| {
                            Kody执行错误::请求过期("评论前 Pull Request 查询")
                        })??;
                        if 写入目标 != 定位.拉取请求 {
                            return Err(Kody执行错误::拉取请求状态已变化);
                        }
                        let 评论前审查 = tokio::time::timeout_at(
                            写入期限.into(),
                            self.按初始条数上限读取审查历史(
                                &定位,
                                上下文,
                                历史.len().saturating_add(1),
                            ),
                        )
                        .await
                        .map_err(|_| Kody执行错误::请求过期("评论前审查历史查询"))??;
                        if let Some(活动) = 活动审查(&评论前审查) {
                            return Ok(json!({
                                "status":"existing_review",
                                "submitted":false,
                                "coverage":"unknown",
                                "active":活动,
                                "pullRequest":拉取请求协议值(&定位.拉取请求),
                            }));
                        }
                        if 评论前审查 != 历史 {
                            return Ok(json!({
                                "status":"coordination_busy",
                                "submitted":false,
                                "coverage":"unknown",
                                "message":"审查历史已变化，请重新查询",
                                "pullRequest":拉取请求协议值(&定位.拉取请求),
                            }));
                        }
                        // 锁内复核可以被关停跳过。进入评论写入边界后，等待写入和回执落盘。
                        let 写入登记 = self.登记评论写入()?;
                        // GitHub 评论写入不支持以 HEAD 或 Kodus 队列为前置条件。
                        // 本地预留仅约束同一宿主；Kodus 处理评论时仍可能看到新的提交或审查。
                        let 决定 = self
                            .审查协调器
                            .lock()
                            .map_err(|_| Kody执行错误::协调状态不可用)?
                            .请求审查(键.clone(), 签名.clone());
                        match 决定 {
                            审查请求决定::开始请求 => {
                                触发锁.保留 = true;
                                let 评论 = match self.触发审查(&定位, 上下文).await {
                                    Ok(评论) => 评论,
                                    Err(错误) => {
                                        if 错误.写入结果未知() {
                                            if matches!(错误, Kody执行错误::命令结果未知(_))
                                                && self.后台评论回执
                                            {
                                                self.评论写入关停
                                                    .未交付的未知提交
                                                    .fetch_add(1, Ordering::AcqRel);
                                            }
                                        } else {
                                            触发锁.保留 = false;
                                            self.审查协调器
                                                .lock()
                                                .map_err(|_| {
                                                    Kody执行错误::协调状态不可用
                                                })?
                                                .标记失败(&键);
                                        }
                                        return Err(错误);
                                    }
                                };
                                let 回执已保存 = if let Some(评论) = 评论
                                    && let Some(主机) = 拉取请求主机(&定位.拉取请求.来源链接)
                                {
                                    let 接收 = self.派发评论回执(
                                        触发锁,
                                        回执交接许可,
                                        写入登记,
                                        (主机.to_owned(), 签名.头提交.clone(), 评论),
                                    );
                                    if self.后台评论回执 {
                                        None
                                    } else {
                                        tokio::time::timeout_at(上下文.截止时间.into(), 接收)
                                            .await
                                            .ok()
                                            .and_then(Result::ok)
                                    }
                                } else {
                                    self.评论写入关停.落盘失败.store(true, Ordering::Release);
                                    Some(false)
                                };
                                Ok(json!({
                                    "status":"accepted",
                                    "submitted":true,
                                    "commentId":评论,
                                    "commentReceiptSaved":回执已保存,
                                    "coverage":"unknown",
                                    "headSha":签名.头提交,
                                    "reviewType": 审查类型名称(签名.类型),
                                    "pullRequest":拉取请求协议值(&定位.拉取请求),
                                }))
                            }
                            审查请求决定::复用完成(完成) => Ok(json!({
                                "status":"reused",
                                "submitted":false,
                                "coverage":"current",
                                "evidence":完成协议值(&完成),
                            })),
                            审查请求决定::观察进行中 { 兼容回执 }
                            | 审查请求决定::观察排队 { 兼容回执 } => Ok(json!({
                                "status":"observed",
                                "submitted":false,
                                "coverage":"unknown",
                                "currentRequestAccepted":兼容回执,
                            })),
                        }
                    }
                }
                Kody命令::同步 { 目标 } => self.同步(&目标, 上下文).await,
                Kody命令::意见 { 目标, 筛选 } => self.意见(&目标, &筛选, 上下文).await,
                Kody命令::业务审查 { .. }
                | Kody命令::规则 { .. }
                | Kody命令::修复 { .. }
                | Kody命令::历史 { .. }
                | Kody命令::报告 { .. }
                | Kody命令::诊断
                | Kody命令::配置
                | Kody命令::帮助 { .. } => Err(Kody执行错误::尚未支持("非 P0 命令")),
            }
        }
        .await;
        Ok(添加显示文本(结果?, &显示命令))
    }

    pub async fn 检测能力(&self) -> Kody能力 {
        #[cfg(windows)]
        if self.默认程序 {
            let mut 服务 = self.clone();
            if let Ok(Ok((kodus程序, gh程序, git程序, 搜索路径))) =
                tokio::time::timeout(外部命令超时, 解析Windows程序(None)).await
            {
                服务.kodus程序 = kodus程序;
                服务.gh程序 = gh程序;
                服务.git程序 = git程序;
                服务.安全搜索路径 = Some(搜索路径);
            }
            return 服务.检测已解析能力().await;
        }
        self.检测已解析能力().await
    }

    async fn 检测已解析能力(&self) -> Kody能力 {
        let 版本 = self
            .运行文本(&self.kodus程序, &["--version"], None)
            .await
            .ok()
            .map(|值| 值.trim().to_owned())
            .filter(|值| !值.is_empty());
        let github可用 = self
            .运行文本(&self.gh程序, &["--version"], None)
            .await
            .is_ok();
        let 已认证 = github可用
            && self
                .运行文本(&self.gh程序, &["auth", "status"], None)
                .await
                .is_ok();
        Kody能力 {
            cli可用: 版本.is_some(),
            cli版本: 版本,
            github可用,
            已认证,
            可触发增量审查: github可用 && 已认证,
            可触发完整审查: false,
        }
    }

    async fn 状态(
        &self,
        目标: &目标覆盖,
        上下文: &Kody运行上下文,
        能力: &Kody能力,
    ) -> Result<Value, Kody执行错误> {
        let 定位 = self.定位(目标, 上下文).await?;
        let 仓库 = 定位.仓库.全名();
        let (历史, 审查门禁) = tokio::join!(
            self.读取审查历史从(&定位, 上下文, 审查历史初始上限, true),
            crate::pr_review_gate::核对(
                &self.gh程序,
                &self.kodus程序,
                &上下文.工作树,
                &仓库,
                定位.拉取请求.编号
            ),
        );
        let (历史, 截断) = 历史?;
        self.确认拉取请求未变化(&定位, 上下文).await?;
        let 审查门禁 = if 审查门禁["headSha"] == 定位.拉取请求.头提交
            && 审查门禁["baseSha"] == 定位.拉取请求.基础提交
        {
            审查门禁
        } else {
            json!({"state":"unknown","kodyGatePassed":false})
        };
        let (覆盖, 活动, 当前) = 状态历史覆盖(&历史, &定位.拉取请求.头提交, 截断);
        Ok(json!({
            "status":覆盖,
            "repository":定位.仓库.全名(),
            "branch":定位.分支,
            "localHeadSha":定位.本地头提交,
            "pullRequest":拉取请求协议值(&定位.拉取请求),
            "coverage":覆盖,
            "activeReview":活动,
            "currentEvidence":当前,
            "reviewGate":审查门禁,
            "recentReviews":历史,
            "historyTruncated":截断,
            "capabilities":能力协议值(能力),
        }))
    }

    async fn 同步(
        &self,
        目标: &目标覆盖,
        上下文: &Kody运行上下文,
    ) -> Result<Value, Kody执行错误> {
        let 定位 = self.定位(目标, 上下文).await?;
        let mut 分页快照 = 定位.拉取请求.clone();
        let 根评论 = self
            .读取全部分页(
                根评论查询,
                "comments",
                &定位.仓库,
                &mut 分页快照,
                true,
                上下文,
            )
            .await?;
        let 审查正文 = self
            .读取全部分页(
                审查正文查询,
                "reviews",
                &定位.仓库,
                &mut 分页快照,
                false,
                上下文,
            )
            .await?;
        let mut 线程 = self
            .读取全部分页(
                审查线程查询,
                "reviewThreads",
                &定位.仓库,
                &mut 分页快照,
                false,
                上下文,
            )
            .await?;
        for 项 in &mut 线程 {
            let 评论连接 = 项
                .get("comments")
                .ok_or(Kody执行错误::输出无效("审查线程评论"))?;
            let (有下一页, 游标) = 解析分页信息(评论连接)?;
            let 评论 = 评论连接
                .get("nodes")
                .and_then(Value::as_array)
                .ok_or(Kody执行错误::输出无效("审查线程评论节点"))?;
            if !有下一页 {
                continue;
            }
            let mut 评论 = 评论.clone();
            let 标识 = 项
                .get("id")
                .and_then(Value::as_str)
                .ok_or(Kody执行错误::输出无效("审查线程标识"))?;
            评论.extend(
                self.读取线程评论全部分页(标识, 游标, &分页快照, 上下文)
                    .await?,
            );
            项["comments"] = json!({"nodes":评论});
        }
        let 输出 = self
            .运行文本(
                &self.gh程序,
                &[
                    "api",
                    "graphql",
                    "-f",
                    &format!("query={末次快照查询}"),
                    "-f",
                    &format!("owner={}", 定位.仓库.所有者()),
                    "-f",
                    &format!("name={}", 定位.仓库.名称()),
                    "-F",
                    &format!("number={}", 分页快照.编号),
                ],
                Some(&上下文.工作树),
            )
            .await?;
        let 最新 = serde_json::from_str::<Value>(&输出)
            .map_err(|_| Kody执行错误::输出无效("GitHub GraphQL PR 快照"))?;
        校验分页快照(最新.pointer("/data/repository/pullRequest"), &分页快照)?;
        Ok(json!({
            "repository":定位.仓库.全名(),
            "pullRequest":拉取请求协议值(&分页快照),
            "headSha":分页快照.头提交,
            "rootComments":根评论,
            "reviews":审查正文,
            "threads":线程,
            "paginationComplete":true,
        }))
    }

    async fn 意见(
        &self,
        目标: &目标覆盖,
        筛选: &意见筛选,
        上下文: &Kody运行上下文,
    ) -> Result<Value, Kody执行错误> {
        let 同步 = self.同步(目标, 上下文).await?;
        let mut 意见 = Vec::new();
        if let Some(线程) = 同步.get("threads").and_then(Value::as_array) {
            for 项 in 线程 {
                let Some(线程标识) = 项.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let 已解决 = 项
                    .get("isResolved")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let 已过期 = 项
                    .get("isOutdated")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let 状态 = if 已解决 {
                    "resolved"
                } else if 已过期 {
                    "outdated"
                } else {
                    "unresolved"
                };
                let 评论 = 项
                    .pointer("/comments/nodes")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for 评论项 in 评论 {
                    let Some(评论标识) = 评论项.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let 正文 = 评论项.get("body").and_then(Value::as_str).unwrap_or("");
                    let 严重度 = 解析严重度(正文);
                    let 标识 = format!("thread-comment:{评论标识}");
                    意见.push(json!({
                        "id":标识,
                        "threadId":线程标识,
                        "kind":"thread",
                        "status":状态,
                        "new":null,
                        "severity":严重度.名称(),
                        "path":项.get("path").and_then(Value::as_str),
                        "line":项.get("line").and_then(Value::as_u64),
                        "originalLine":项.get("originalLine").and_then(Value::as_u64),
                        "commitSha":评论项.pointer("/commit/oid").and_then(Value::as_str),
                        "author":评论项.pointer("/author/login").and_then(Value::as_str),
                        "body":正文,
                        "url":评论项.get("url").and_then(Value::as_str),
                        "createdAt":评论项.get("createdAt").and_then(Value::as_str),
                    }));
                }
            }
        }
        if let Some(根评论) = 同步.get("rootComments").and_then(Value::as_array) {
            for 项 in 根评论 {
                let Some(标识) = 项.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let 正文 = 项.get("body").and_then(Value::as_str).unwrap_or("");
                let 严重度 = 解析严重度(正文);
                let 标识 = format!("root-comment:{标识}");
                意见.push(json!({
                    "id":标识,
                    "kind":"root-comment",
                    "status":"unknown",
                    "new":null,
                    "severity":严重度.名称(),
                    "author":项.pointer("/author/login").and_then(Value::as_str),
                    "body":正文,
                    "url":项.get("url").and_then(Value::as_str),
                    "createdAt":项.get("createdAt").and_then(Value::as_str),
                }));
            }
        }
        if let Some(审查正文) = 同步.get("reviews").and_then(Value::as_array) {
            for 项 in 审查正文 {
                let Some(标识) = 项.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let 正文 = 项.get("body").and_then(Value::as_str).unwrap_or("");
                if 正文.trim().is_empty() {
                    continue;
                }
                let 严重度 = 解析严重度(正文);
                let 标识 = format!("review:{标识}");
                意见.push(json!({
                    "id":标识,
                    "kind":"review",
                    "status":项.get("state").and_then(Value::as_str).unwrap_or("unknown").to_ascii_lowercase(),
                    "new":null,
                    "severity":严重度.名称(),
                    "commitSha":项.pointer("/commit/oid").and_then(Value::as_str),
                    "author":项.pointer("/author/login").and_then(Value::as_str),
                    "body":正文,
                    "url":项.get("url").and_then(Value::as_str),
                    "createdAt":项.get("submittedAt").and_then(Value::as_str),
                }));
            }
        }
        let 筛选后: Vec<Value> = 意见
            .into_iter()
            .filter(|项| {
                !筛选.仅未解决 || 项.get("status").and_then(Value::as_str) == Some("unresolved")
            })
            .filter(|项| {
                筛选.严重度.is_empty()
                    || 项
                        .get("severity")
                        .and_then(Value::as_str)
                        .and_then(严重度::解析)
                        .is_some_and(|等级| 筛选.严重度.contains(&等级))
            })
            .collect();
        let 页码 = 筛选.页码.unwrap_or(1);
        let 严重度: Vec<_> = 筛选.严重度.iter().map(|等级| 等级.名称()).collect();
        let mut 随机 = [0u8; 32];
        getrandom::fill(&mut 随机).map_err(|_| Kody执行错误::协调状态不可用)?;
        let 快照 = 随机
            .iter()
            .map(|字节| format!("{字节:02x}"))
            .collect::<String>();
        let 下一页 = {
            let 仓库 = 同步
                .get("repository")
                .and_then(Value::as_str)
                .ok_or(Kody执行错误::输出无效("仓库"))?;
            let 编号 = 同步
                .pointer("/pullRequest/number")
                .and_then(Value::as_u64)
                .ok_or(Kody执行错误::输出无效("Pull Request 编号"))?;
            let mut 命令 = format!("/kody findings --repo {仓库} --pr {编号}");
            if 筛选.仅新增 {
                命令.push_str(" --new");
            }
            if 筛选.仅未解决 {
                命令.push_str(" --unresolved");
            }
            if !严重度.is_empty() {
                命令.push_str(&format!(" --severity {}", 严重度.join(",")));
            }
            命令.push_str(&format!(" --page 2 --snapshot {快照}"));
            Some(命令)
        };
        let 结果 = json!({
            "repository":同步.get("repository"),
            "pullRequest":同步.get("pullRequest"),
            "headSha":同步.get("headSha"),
            "paginationComplete":同步.get("paginationComplete"),
            "findings":筛选后,
            "count":筛选后.len(),
            "page":页码,
            "snapshot":快照,
            "nextPage":下一页,
            "deliveryStatus":"unknown",
        });
        let 当前页 = 意见分页结果(&结果, 页码, 0)?;
        if 当前页["nextPage"].is_string() {
            let 仓库 = 仓库身份::解析(
                结果["repository"]
                    .as_str()
                    .ok_or(Kody执行错误::输出无效("仓库"))?,
            )?;
            let 编号 = 结果
                .pointer("/pullRequest/number")
                .and_then(Value::as_u64)
                .ok_or(Kody执行错误::输出无效("Pull Request 编号"))?;
            let 字节 = serde_json::to_vec(&结果)
                .map_err(|_| Kody执行错误::协调状态不可用)?
                .len();
            let mut 缓存 = self
                .意见快照
                .lock()
                .map_err(|_| Kody执行错误::协调状态不可用)?;
            let 当前 = Instant::now();
            缓存.retain(|项| {
                当前 < 项.有效截止 && 当前.duration_since(项.创建时间) < 意见快照绝对寿命
            });
            let 目标 = 目标覆盖 {
                仓库: Some(仓库),
                拉取请求: Some(编号),
            };
            let 等价 = |项: &&mut 意见快照| {
                项.工作树 == 上下文.工作树
                    && 项.配置指纹 == 上下文.配置指纹
                    && 项.范围指纹 == 上下文.范围指纹
                    && 项.调用者 == 上下文.调用者
                    && 项.目标 == 目标
                    && 项.筛选.仅新增 == 筛选.仅新增
                    && 项.筛选.仅未解决 == 筛选.仅未解决
                    && 项.筛选.严重度 == 筛选.严重度
                    && [
                        "repository",
                        "pullRequest",
                        "headSha",
                        "paginationComplete",
                        "findings",
                        "count",
                        "deliveryStatus",
                    ]
                    .iter()
                    .all(|键| 项.结果.get(*键) == 结果.get(*键))
            };
            if let Some(项) = 缓存
                .iter_mut()
                .find(|项| 当前 + 意见快照有效期 <= 项.创建时间 + 意见快照绝对寿命 && 等价(项))
            {
                项.有效截止 = 当前 + 意见快照有效期;
                let 续页匹配 = 当前页["nextOffset"]
                    .as_u64()
                    .and_then(|值| usize::try_from(值).ok())
                    .is_some_and(|值| 项.续页.contains(&(2, 值)));
                let 旧结果 = Arc::clone(&项.结果);
                let 旧标识 = 项.标识.clone();
                drop(缓存);
                // 标识是无需 JSON 转义的小写十六进制；若格式改变，须重新校验响应字节数。
                if 续页匹配
                    && 旧标识.len() == 快照.len()
                    && let Some((前缀, 尾部)) = 当前页["nextPage"]
                        .as_str()
                        .and_then(|值| 值.rsplit_once(" --snapshot "))
                    && 尾部 == 快照
                {
                    let 下一页 = format!("{前缀} --snapshot {旧标识}");
                    let mut 当前页 = 当前页;
                    当前页["snapshot"] = json!(旧标识);
                    当前页["nextPage"] = json!(下一页);
                    return Ok(当前页);
                }
                return 绑定快照标识(意见分页结果(&旧结果, 1, 0)?, &旧标识);
            }
            if let Some(旧项) = 缓存.iter_mut().find(等价) {
                let 共享结果 = Arc::clone(&旧项.结果);
                let mut 新项 = 旧项.clone();
                新项.标识 = 快照;
                新项.创建时间 = 当前;
                新项.有效截止 = 当前 + 意见快照有效期;
                新项.续页 = vec![(
                    2,
                    当前页["nextOffset"]
                        .as_u64()
                        .ok_or(Kody执行错误::协调状态不可用)? as usize,
                )];
                if 缓存
                    .iter()
                    .filter(|项| Arc::ptr_eq(&项.结果, &共享结果))
                    .count()
                    >= 2
                {
                    return Err(命令错误::参数错误(
                        "意见快照租约容量已满，请稍后重新查询".into(),
                    )
                    .into());
                }
                缓存.push(新项);
                return Ok(当前页);
            }
            // 结果容量按共享载荷计数，租约数量另行限制。
            let mut 已计结果: Vec<&Arc<Value>> = Vec::new();
            let mut 已用字节 = 0usize;
            for 项 in 缓存.iter() {
                if !已计结果.iter().any(|结果| Arc::ptr_eq(结果, &项.结果)) {
                    已计结果.push(&项.结果);
                    已用字节 = 已用字节.saturating_add(项.字节);
                }
            }
            检查意见快照容量(字节, 已计结果.len(), 已用字节)?;
            缓存.push(意见快照 {
                标识: 快照,
                创建时间: 当前,
                有效截止: 当前 + 意见快照有效期,
                工作树: 上下文.工作树.clone(),
                配置指纹: 上下文.配置指纹.clone(),
                范围指纹: 上下文.范围指纹.clone(),
                调用者: 上下文.调用者,
                目标,
                筛选: 筛选.clone(),
                结果: Arc::new(结果),
                字节,
                续页: vec![(
                    2,
                    当前页["nextOffset"]
                        .as_u64()
                        .ok_or(Kody执行错误::协调状态不可用)? as usize,
                )],
            });
        }
        Ok(当前页)
    }

    fn 续页意见(
        &self,
        目标: &目标覆盖,
        筛选: &意见筛选,
        上下文: &Kody运行上下文,
    ) -> Result<Value, Kody执行错误> {
        let mut 缓存 = self
            .意见快照
            .lock()
            .map_err(|_| Kody执行错误::协调状态不可用)?;
        let 当前 = Instant::now();
        缓存.retain(|项| {
            当前 < 项.有效截止 && 当前.duration_since(项.创建时间) < 意见快照绝对寿命
        });
        let 项 = 缓存
            .iter_mut()
            .find(|项| {
                Some(&项.标识) == 筛选.快照.as_ref()
                    && &项.目标 == 目标
                    && 项.工作树 == 上下文.工作树
                    && 项.配置指纹 == 上下文.配置指纹
                    && 项.范围指纹 == 上下文.范围指纹
                    && 项.调用者 == 上下文.调用者
                    && 项.筛选.仅新增 == 筛选.仅新增
                    && 项.筛选.仅未解决 == 筛选.仅未解决
                    && 项.筛选.严重度 == 筛选.严重度
            })
            .ok_or_else(|| {
                命令错误::参数错误(
                    "意见快照不存在、已过期或与当前上下文不匹配，请从第一页重新查询".into(),
                )
            })?;
        let 页码 = 筛选.页码.unwrap_or(1);
        let 偏移 = 筛选
            .偏移
            .or_else(|| {
                项.续页
                    .iter()
                    .find(|(页, _)| *页 == 页码)
                    .map(|(_, 偏移)| *偏移)
            })
            .unwrap_or(0);
        if !项.续页.contains(&(页码, 偏移)) {
            return Err(命令错误::参数错误("续页偏移与快照不匹配".into()).into());
        }
        let 快照结果 = Arc::clone(&项.结果);
        let 标识 = 项.标识.clone();
        drop(缓存);
        let 结果 = 绑定快照标识(意见分页结果(&快照结果, 页码, 偏移)?, &标识)?;
        if let Some(下一偏移) = 结果["nextOffset"].as_u64() {
            let 游标 = (
                页码.checked_add(1).ok_or(Kody执行错误::协调状态不可用)?,
                下一偏移 as usize,
            );
            let mut 缓存 = self
                .意见快照
                .lock()
                .map_err(|_| Kody执行错误::协调状态不可用)?;
            let 当前 = Instant::now();
            let 项 = 缓存
                .iter_mut()
                .find(|项| {
                    项.标识 == 标识
                        && 当前 < 项.有效截止
                        && 当前.duration_since(项.创建时间) < 意见快照绝对寿命
                })
                .ok_or_else(|| {
                    命令错误::参数错误("意见快照已过期，请从第一页重新查询".into())
                })?;
            if !项.续页.contains(&游标) {
                项.续页.push(游标);
            }
        }
        Ok(结果)
    }

    async fn 读取全部分页(
        &self,
        查询: &str,
        路径: &str,
        仓库: &仓库身份,
        快照: &mut 拉取请求快照,
        允许补全来源: bool,
        上下文: &Kody运行上下文,
    ) -> Result<Vec<Value>, Kody执行错误> {
        let mut 结果 = Vec::new();
        let mut 游标: Option<String> = None;
        for 页号 in 0..同步页数上限 {
            let mut 参数 = vec![
                "api".to_owned(),
                "graphql".to_owned(),
                "-f".to_owned(),
                format!("query={查询}"),
                "-f".to_owned(),
                format!("owner={}", 仓库.所有者()),
                "-f".to_owned(),
                format!("name={}", 仓库.名称()),
                "-F".to_owned(),
                format!("number={}", 快照.编号),
            ];
            if let Some(游标) = &游标 {
                参数.push("-f".to_owned());
                参数.push(format!("cursor={游标}"));
            }
            let 借用: Vec<&str> = 参数.iter().map(String::as_str).collect();
            let 输出 = self
                .运行文本(&self.gh程序, &借用, Some(&上下文.工作树))
                .await?;
            let 值 = serde_json::from_str::<Value>(&输出)
                .map_err(|_| Kody执行错误::输出无效("GitHub GraphQL"))?;
            let 页面快照 = 值.pointer("/data/repository/pullRequest");
            // 旧版 gh 可缺省来源仓库字段，仅在读取根评论首页时补全。
            if 允许补全来源 && 页号 == 0 && 快照.来源仓库.is_none() {
                let 来源 = 页面快照
                    .and_then(|值| 值.pointer("/headRepository/nameWithOwner"))
                    .and_then(Value::as_str)
                    .and_then(|名称| 仓库身份::解析(名称).ok());
                let mut 补全快照 = 快照.clone();
                补全快照.来源仓库 = 来源;
                校验分页快照(页面快照, &补全快照)?;
                *快照 = 补全快照;
            } else {
                校验分页快照(页面快照, 快照)?;
            }
            let 连接 = 值
                .pointer(&format!("/data/repository/pullRequest/{路径}"))
                .ok_or(Kody执行错误::输出无效("GitHub GraphQL 分页"))?;
            let 节点 = 连接
                .get("nodes")
                .and_then(Value::as_array)
                .ok_or(Kody执行错误::输出无效("GitHub GraphQL 节点"))?;
            结果.extend(节点.iter().cloned());
            let (有下一页, 下一游标) = 解析分页信息(连接)?;
            if !有下一页 {
                return Ok(结果);
            }
            游标 = 下一游标.map(str::to_owned);
        }
        Err(Kody执行错误::输出无效("GitHub GraphQL 页数超限"))
    }

    async fn 读取线程评论全部分页(
        &self,
        线程标识: &str,
        首个游标: Option<&str>,
        快照: &拉取请求快照,
        上下文: &Kody运行上下文,
    ) -> Result<Vec<Value>, Kody执行错误> {
        let mut 结果 = Vec::new();
        let mut 游标: Option<String> = 首个游标.map(str::to_owned);
        for _ in 0..同步页数上限 {
            if Instant::now() >= 上下文.截止时间 {
                return Err(Kody执行错误::请求过期("线程评论分页"));
            }
            let mut 参数 = vec![
                "api".to_owned(),
                "graphql".to_owned(),
                "-f".to_owned(),
                format!("query={线程评论查询}"),
                "-f".to_owned(),
                format!("threadId={线程标识}"),
            ];
            if let Some(游标) = &游标 {
                参数.push("-f".to_owned());
                参数.push(format!("cursor={游标}"));
            }
            let 借用: Vec<&str> = 参数.iter().map(String::as_str).collect();
            let 输出 = self
                .运行文本(&self.gh程序, &借用, Some(&上下文.工作树))
                .await?;
            let 值 = serde_json::from_str::<Value>(&输出)
                .map_err(|_| Kody执行错误::输出无效("GitHub GraphQL"))?;
            校验分页快照(值.pointer("/data/node/pullRequest"), 快照)?;
            let 连接 = 值
                .pointer("/data/node/comments")
                .ok_or(Kody执行错误::输出无效("GitHub GraphQL 线程评论"))?;
            let 节点 = 连接.get("nodes").and_then(Value::as_array).ok_or(
                Kody执行错误::输出无效("GitHub GraphQL 线程评论节点"),
            )?;
            结果.extend(节点.iter().cloned());
            let (有下一页, 下一游标) = 解析分页信息(连接)?;
            if !有下一页 {
                return Ok(结果);
            }
            游标 = 下一游标.map(str::to_owned);
        }
        Err(Kody执行错误::输出无效(
            "GitHub GraphQL 线程评论页数超限",
        ))
    }

    async fn 定位(
        &self,
        目标: &目标覆盖,
        上下文: &Kody运行上下文,
    ) -> Result<定位结果, Kody执行错误> {
        let 分支 = self
            .运行文本(
                &self.git程序,
                &["-C", 路径文本(&上下文.工作树)?, "branch", "--show-current"],
                None,
            )
            .await?
            .trim()
            .to_owned();
        let 本地头提交 = self
            .运行文本(
                &self.git程序,
                &["-C", 路径文本(&上下文.工作树)?, "rev-parse", "HEAD"],
                None,
            )
            .await?
            .trim()
            .to_owned();
        let 需要本地仓库 = 目标.仓库.is_none() || 目标.拉取请求.is_none();
        let 本地仓库 = if 需要本地仓库 {
            let 远端地址 = self
                .运行文本(
                    &self.git程序,
                    &[
                        "-C",
                        路径文本(&上下文.工作树)?,
                        "remote",
                        "get-url",
                        "origin",
                    ],
                    None,
                )
                .await?;
            Some(解析远端仓库(&远端地址).ok_or(Kody执行错误::GitHub仓库无效)?)
        } else {
            None
        };
        let 仓库 = 目标
            .仓库
            .clone()
            .or_else(|| 本地仓库.clone())
            .ok_or(Kody执行错误::GitHub仓库无效)?;
        let 拉取请求 = if let Some(编号) = 目标.拉取请求 {
            self.读取拉取请求(&仓库, 编号, None, 上下文).await?
        } else {
            let 输出 = self
                .运行文本(
                    &self.gh程序,
                    &[
                        "pr",
                        "list",
                        "--repo",
                        &仓库.全名(),
                        "--head",
                        &分支,
                        "--state",
                        "open",
                        "--limit",
                        "20",
                        "--json",
                        "number,headRefOid,baseRefOid,headRepository,url,isDraft,state",
                    ],
                    Some(&上下文.工作树),
                )
                .await?;
            let 候选 = serde_json::from_str::<Value>(&输出)
                .map_err(|_| Kody执行错误::输出无效("Pull Request 候选列表"))?;
            let 列表 = 候选
                .as_array()
                .ok_or(Kody执行错误::输出无效("Pull Request 候选列表"))?;
            let 匹配本地来源: Vec<&Value> = 列表
                .iter()
                .filter(|项| {
                    let Some(本地仓库) = &本地仓库 else {
                        return false;
                    };
                    解析拉取请求(项)
                        .and_then(|拉取请求| 拉取请求.来源仓库)
                        .is_some_and(|来源| &来源 == 本地仓库)
                })
                .collect();
            match 匹配本地来源.as_slice() {
                [] => return Err(Kody执行错误::未选择拉取请求(Vec::new())),
                [一项] => {
                    解析拉取请求(一项).ok_or(Kody执行错误::输出无效("Pull Request"))?
                }
                多项 => {
                    let 候选 = 多项.iter().filter_map(|项| 候选协议值(项)).collect();
                    return Err(Kody执行错误::未选择拉取请求(候选));
                }
            }
        };
        Ok(定位结果 {
            仓库,
            分支,
            本地头提交,
            拉取请求,
        })
    }

    async fn 读取拉取请求(
        &self,
        仓库: &仓库身份,
        编号: u64,
        分支: Option<&str>,
        上下文: &Kody运行上下文,
    ) -> Result<拉取请求快照, Kody执行错误> {
        let 编号文本 = 编号.to_string();
        let 仓库全名 = 仓库.全名();
        let mut 参数 = vec![
            "pr",
            "view",
            &编号文本,
            "--repo",
            &仓库全名,
            "--json",
            "number,headRefOid,baseRefOid,headRepository,url,isDraft,state",
        ];
        if let Some(分支) = 分支 {
            参数.extend(["--head", 分支]);
        }
        let 输出 = self
            .运行文本(&self.gh程序, &参数, Some(&上下文.工作树))
            .await?;
        let 值 = serde_json::from_str::<Value>(&输出)
            .map_err(|_| Kody执行错误::输出无效("Pull Request"))?;
        解析拉取请求(&值).ok_or(Kody执行错误::输出无效("Pull Request"))
    }

    async fn 确认拉取请求未变化(
        &self,
        定位: &定位结果,
        上下文: &Kody运行上下文,
    ) -> Result<(), Kody执行错误> {
        let 最新 = self
            .读取拉取请求(&定位.仓库, 定位.拉取请求.编号, None, 上下文)
            .await?;
        if 最新 != 定位.拉取请求 {
            return Err(Kody执行错误::拉取请求状态已变化);
        }
        Ok(())
    }

    async fn 审查历史(
        &self,
        定位: &定位结果,
        上下文: &Kody运行上下文,
    ) -> Result<Vec<Value>, Kody执行错误> {
        self.按初始条数上限读取审查历史(定位, 上下文, 审查历史初始上限)
            .await
    }

    async fn 按初始条数上限读取审查历史(
        &self,
        定位: &定位结果,
        上下文: &Kody运行上下文,
        初始上限: usize,
    ) -> Result<Vec<Value>, Kody执行错误> {
        let (历史, 截断) = self.读取审查历史从(定位, 上下文, 初始上限, true).await?;
        if 截断 && 活动审查(&历史).is_none() {
            return Err(Kody执行错误::输出无效(
                "Kody 审查历史可能被截断，未触发审查",
            ));
        }
        Ok(历史)
    }

    async fn 读取审查历史从(
        &self,
        定位: &定位结果,
        上下文: &Kody运行上下文,
        初始上限: usize,
        活动时停止: bool,
    ) -> Result<(Vec<Value>, bool), Kody执行错误> {
        let 编号 = 定位.拉取请求.编号.to_string();
        let mut 上限 = 初始上限.clamp(审查历史初始上限, 审查历史最大上限);
        loop {
            let 上限文本 = 上限.to_string();
            let 输出 = tokio::time::timeout_at(
                上下文.截止时间.into(),
                self.运行文本(
                    &self.kodus程序,
                    &[
                        "pr",
                        "reviews",
                        &编号,
                        "--repo",
                        &定位.仓库.全名(),
                        "--limit",
                        &上限文本,
                        "--json",
                    ],
                    Some(&上下文.工作树),
                ),
            )
            .await
            .map_err(|_| Kody执行错误::请求过期("审查历史查询"))??;
            let 值 = serde_json::from_str::<Value>(&输出)
                .map_err(|_| Kody执行错误::输出无效("Kodus 审查历史"))?;
            let 列表 = 值
                .pointer("/runs")
                .and_then(Value::as_array)
                .or_else(|| 值.as_array())
                .ok_or(Kody执行错误::输出无效("Kodus 审查历史"))?;
            let 截断 = 值
                .get("truncated")
                .and_then(Value::as_bool)
                .unwrap_or(列表.len() >= 上限);
            if 截断
                && 上限 < 审查历史最大上限
                && !(活动时停止
                    && 列表
                        .iter()
                        .any(|项| matches!(审查运行状态(项), "in_progress" | "pending")))
            {
                上限 = (上限 * 2).min(审查历史最大上限);
                continue;
            }
            let 历史 = 列表
                .iter()
                .map(|项| {
                    let 状态 = 审查运行状态(项);
                    let 已审提交 = 项.get("reviewedCommitSha").and_then(Value::as_str);
                    json!({
                        "reviewedCommitSha":已审提交,
                        "status":状态,
                        "createdAt":项.get("createdAt").and_then(Value::as_str),
                        "executionId":项.pointer("/automationExecution/uuid").and_then(Value::as_str),
                        "url":项.get("url").and_then(Value::as_str),
                    })
                })
                .collect();
            return Ok((历史, 截断));
        }
    }

    async fn 配置指纹(
        &self,
        定位: &定位结果,
        上下文: &Kody运行上下文,
    ) -> Result<String, Kody执行错误> {
        let 输出 = self
            .运行文本(
                &self.kodus程序,
                &["config", "remote", "show", &定位.仓库.全名(), "--json"],
                Some(&上下文.工作树),
            )
            .await?;
        let 值 = serde_json::from_str::<Value>(&输出)
            .map_err(|_| Kody执行错误::输出无效("Kodus 生效配置"))?;
        Ok(十六进制摘要(
            &serde_json::to_vec(&值).unwrap_or_default(),
        ))
    }

    async fn 构建审查签名(
        &self,
        定位: &定位结果,
        历史: &[Value],
        审查类型: 审查类型,
        上下文: &Kody运行上下文,
    ) -> Result<审查请求签名, Kody执行错误> {
        Ok(审查请求签名 {
            头提交: 定位.拉取请求.头提交.clone(),
            配置指纹: self.配置指纹(定位, 上下文).await?,
            范围指纹: self.范围指纹(定位, 历史, 审查类型, 上下文).await?,
            类型: 审查类型,
        })
    }

    async fn 范围指纹(
        &self,
        定位: &定位结果,
        历史: &[Value],
        审查类型: 审查类型,
        上下文: &Kody运行上下文,
    ) -> Result<String, Kody执行错误> {
        let 基线 = if 审查类型 == 审查类型::完整 {
            定位.拉取请求.基础提交.clone()
        } else {
            历史
                .iter()
                .filter(|项| 项.get("status").and_then(Value::as_str) == Some("success"))
                .filter_map(|项| 项.get("reviewedCommitSha").and_then(Value::as_str))
                .find(|提交| *提交 != 定位.拉取请求.头提交)
                .unwrap_or(&定位.拉取请求.基础提交)
                .to_owned()
        };
        let 范围 = format!("{}..{}", 基线, 定位.拉取请求.头提交);
        let 输出 = self
            .运行文本(
                &self.git程序,
                &[
                    "-C",
                    路径文本(&上下文.工作树)?,
                    "diff",
                    "--name-only",
                    &范围,
                ],
                None,
            )
            .await?;
        let mut 文件: Vec<&str> = 输出.lines().filter(|项| !项.is_empty()).collect();
        文件.sort_unstable();
        let 摘要输入 = format!(
            "{}\0{}\0{}\0{}",
            审查类型名称(审查类型),
            基线,
            定位.拉取请求.头提交,
            文件.join("\0")
        );
        Ok(十六进制摘要(摘要输入.as_bytes()))
    }

    async fn 触发审查(
        &self,
        定位: &定位结果,
        上下文: &Kody运行上下文,
    ) -> Result<Option<u64>, Kody执行错误> {
        let 写入启动截止时间 = 上下文
            .审查写入启动截止时间
            .unwrap_or(上下文.截止时间)
            .min(上下文.截止时间);
        if Instant::now() >= 写入启动截止时间 {
            return Err(Kody执行错误::请求过期("审查评论"));
        }
        let 编号 = 定位.拉取请求.编号.to_string();
        let 主机 = 拉取请求主机(&定位.拉取请求.来源链接)
            .ok_or(Kody执行错误::输出无效("Pull Request 主机"))?;
        let 端点 = format!("repos/{}/issues/{编号}/comments", 定位.仓库.全名());
        tokio::time::timeout_at(
            上下文.截止时间.into(),
            self.运行评论写入(
                &self.gh程序,
                &[
                    "api",
                    "--hostname",
                    主机,
                    "--include",
                    "-X",
                    "POST",
                    &端点,
                    "-f",
                    "body=@kody start-review",
                ],
                Some(&上下文.工作树),
                写入启动截止时间,
            ),
        )
        .await
        .map_err(|_| Kody执行错误::命令结果未知(程序名称(&self.gh程序)))?
    }

    async fn 评论已结案(
        &self, 定位: &定位结果, 评论: u64, 上下文: &Kody运行上下文
    ) -> bool {
        let 端点 = format!(
            "repos/{}/issues/comments/{评论}/reactions?per_page=100",
            定位.仓库.全名()
        );
        let 输出 = self
            .运行文本(
                &self.gh程序,
                &[
                    "api",
                    "--hostname",
                    "github.com",
                    "--paginate",
                    "--slurp",
                    &端点,
                ],
                Some(&上下文.工作树),
            )
            .await;
        输出.ok().is_some_and(|内容| kody终态评论反应(&内容))
    }

    pub async fn 工作台定位(
        &self,
        上下文: &Kody运行上下文,
    ) -> Result<Value, Kody执行错误> {
        let 定位 = match self.定位(&目标覆盖::default(), 上下文).await {
            Ok(定位) => 定位,
            Err(Kody执行错误::未选择拉取请求(候选)) => {
                return Ok(
                    json!({"selection": if 候选.is_empty() { "none" } else { "ambiguous" }}),
                );
            }
            Err(错误) => return Err(错误),
        };
        let 编号 = 定位.拉取请求.编号.to_string();
        let 输出 = self
            .运行文本(
                &self.gh程序,
                &[
                    "pr",
                    "view",
                    &编号,
                    "--repo",
                    &定位.仓库.全名(),
                    "--json",
                    "number,headRefOid,baseRefName,mergeStateStatus,statusCheckRollup",
                ],
                Some(&上下文.工作树),
            )
            .await?;
        let 检查: Value = serde_json::from_str(&输出)
            .map_err(|_| Kody执行错误::输出无效("Pull Request 检查"))?;
        if 检查["number"].as_u64() != Some(定位.拉取请求.编号)
            || 检查["headRefOid"].as_str() != Some(&定位.拉取请求.头提交)
        {
            return Err(Kody执行错误::拉取请求状态已变化);
        }
        let 检查列表 = 检查["statusCheckRollup"].as_array().map(|检查列表| {
            检查列表
                .iter()
                .map(|项| {
                    json!({
                        "name": 项["name"].as_str().or_else(|| 项["context"].as_str()),
                        "state": 项["status"].as_str().or_else(|| 项["state"].as_str()),
                        "conclusion": 项["conclusion"].as_str().filter(|值| !值.is_empty()),
                    })
                })
                .collect::<Vec<_>>()
        });
        Ok(json!({
            "selection": "resolved",
            "repository": 定位.仓库.全名(),
            "branch": 定位.分支,
            "localHeadSha": 定位.本地头提交,
            "pullRequest": 拉取请求协议值(&定位.拉取请求),
            "pullRequestBase": 检查["baseRefName"].as_str(),
            "mergeState": 检查["mergeStateStatus"].as_str(),
            "checks": 检查列表,
        }))
    }

    /// 仅从所打开工作树读取远端。凭据及原始 URL 不返回至界面。
    pub async fn 工作树GitHub仓库(
        &self,
        工作树: &Path,
    ) -> Result<Vec<(String, String)>, Kody执行错误> {
        let 目录 = 工作树.to_owned();
        let 有Git = tokio::task::spawn_blocking(move || {
            for 父目录 in 目录.ancestors() {
                match std::fs::symlink_metadata(父目录.join(".git")) {
                    Ok(_) => return Ok(true),
                    Err(错误) if 错误.kind() == std::io::ErrorKind::NotFound => {}
                    Err(错误) => return Err(错误),
                }
            }
            Ok(false)
        })
        .await
        .map_err(|_| Kody执行错误::输出无效("Git 工作树"))?
        .map_err(|_| Kody执行错误::输出无效("Git 工作树"))?;
        if !有Git {
            return Ok(Vec::new());
        }
        #[cfg(windows)]
        let 已解析;
        #[cfg(windows)]
        let 服务 = if self.默认程序 {
            let (_, _, 程序, 路径) =
                tokio::time::timeout(外部命令超时, 解析Windows程序(Some(工作树.to_owned())))
                    .await
                    .map_err(|_| Kody执行错误::命令超时("git"))??;
            if 程序.as_os_str().is_empty() {
                return Err(Kody执行错误::程序缺失("git"));
            }
            let mut 服务 = self.clone();
            服务.git程序 = 程序;
            服务.安全搜索路径 = Some(路径);
            已解析 = 服务;
            &已解析
        } else {
            self
        };
        #[cfg(not(windows))]
        let 服务 = self;
        match 服务
            .运行文本(
                &服务.git程序,
                &["-C", 路径文本(工作树)?, "remote", "-v"],
                None,
            )
            .await
        {
            Ok(输出) => Ok(读取工作树远端(&输出)),
            Err(Kody执行错误::工作树无效) => Ok(Vec::new()),
            Err(错误) => Err(错误),
        }
    }

    async fn 运行文本(
        &self,
        程序: &Path,
        参数: &[&str],
        工作目录: Option<&Path>,
    ) -> Result<String, Kody执行错误> {
        let (输出, 状态) = Box::pin(self.运行原始输出(程序, 参数, 工作目录, None)).await?;
        if !状态.success() {
            let 退出码 = 状态
                .code()
                .map_or_else(|| "未知".into(), |值| 值.to_string());
            return Err(Kody执行错误::命令失败(程序名称(程序), 退出码));
        }
        String::from_utf8(输出).map_err(|_| 写入输出错误(程序, false))
    }

    async fn 运行评论写入(
        &self,
        程序: &Path,
        参数: &[&str],
        工作目录: Option<&Path>,
        截止时间: Instant,
    ) -> Result<Option<u64>, Kody执行错误> {
        let (输出, 状态) =
            Box::pin(self.运行原始输出(程序, 参数, 工作目录, Some(截止时间))).await?;
        match (状态.success(), 解析HTTP状态码(&输出)) {
            (true, Some(201)) => Ok(解析评论回执(&输出)),
            (false, Some(状态码 @ (400 | 401 | 403 | 404 | 410 | 422))) => Err(
                Kody执行错误::命令失败(程序名称(程序), format!("HTTP {状态码}")),
            ),
            _ => Err(Kody执行错误::命令结果未知(程序名称(程序))),
        }
    }

    async fn 运行原始输出(
        &self,
        程序: &Path,
        参数: &[&str],
        工作目录: Option<&Path>,
        写入截止时间: Option<Instant>,
    ) -> Result<(Vec<u8>, std::process::ExitStatus), Kody执行错误> {
        let 可能写入 = 写入截止时间.is_some();
        let mut 命令 = 构建外部命令(程序, 参数)?;
        命令
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("GH_PAGER", "cat")
            .env("NO_COLOR", "1")
            .kill_on_drop(true);
        if let Some(工作目录) = 工作目录 {
            命令.current_dir(工作目录);
        }
        #[cfg(windows)]
        {
            if let Some(搜索路径) = &self.安全搜索路径 {
                命令.env("PATH", 搜索路径);
            }
            if 工作目录.is_none() || (self.安全搜索路径.is_some() && 程序 == self.kodus程序)
            {
                let 系统目录 =
                    Windows系统目录().ok_or(Kody执行错误::程序缺失("Windows 系统目录"))?;
                命令.current_dir(系统目录);
            }
            命令.creation_flags(0x0800_0000);
        }
        if 写入截止时间.is_some_and(|截止时间| Instant::now() >= 截止时间) {
            return Err(Kody执行错误::请求过期("审查评论"));
        }
        let mut 子进程 = 命令
            .spawn()
            .map_err(|_| Kody执行错误::程序缺失(程序名称(程序)))?;
        let 标准输出 = 子进程
            .stdout
            .take()
            .ok_or_else(|| 写入输出错误(程序, 可能写入))?;
        let 标准错误 = 子进程
            .stderr
            .take()
            .ok_or_else(|| 写入输出错误(程序, 可能写入))?;
        let (输出, _错误, 状态) = tokio::time::timeout(外部命令超时, async {
            let mut 标准输出 = 标准输出;
            let mut 标准错误 = 标准错误;
            let mut 输出 = Vec::with_capacity(8192);
            let mut 错误 = Vec::with_capacity(错误输出上限);
            let mut 输出结束 = false;
            let mut 错误结束 = false;
            let mut 状态 = None;
            let mut 输出缓冲 = [0_u8; 8192];
            let mut 错误缓冲 = [0_u8; 1024];
            while 状态.is_none() || !输出结束 || !错误结束 {
                tokio::select! {
                    读取结果 = 标准输出.read(&mut 输出缓冲), if !输出结束 => {
                        let 数量 = 读取结果.map_err(|错误| 错误.to_string())?;
                        输出结束 = 数量 == 0;
                        if 输出.len().saturating_add(数量) > 标准输出上限 {
                            return Err(format!("{} 标准输出超过字节上限", 程序名称(程序)));
                        }
                        输出.extend_from_slice(&输出缓冲[..数量]);
                    }
                    读取结果 = 标准错误.read(&mut 错误缓冲), if !错误结束 => {
                        let 数量 = 读取结果.map_err(|错误| 错误.to_string())?;
                        错误结束 = 数量 == 0;
                        if 错误.len().saturating_add(数量) > 错误输出上限 {
                            return Err(format!("{} 标准错误超过字节上限", 程序名称(程序)));
                        }
                        错误.extend_from_slice(&错误缓冲[..数量]);
                    }
                    读取结果 = 子进程.wait(), if 状态.is_none() => {
                        状态 = Some(读取结果.map_err(|错误| 错误.to_string())?);
                    }
                }
            }
            Ok::<_, String>((输出, 错误, 状态.expect("process status must be available")))
        })
        .await
        .map_err(|_| {
            if 可能写入 {
                Kody执行错误::命令结果未知(程序名称(程序))
            } else {
                Kody执行错误::命令超时(程序名称(程序))
            }
        })?
        .map_err(|_| {
            if 可能写入 {
                Kody执行错误::命令结果未知(程序名称(程序))
            } else {
                Kody执行错误::输出无效(程序名称(程序))
            }
        })?;
        Ok((输出, 状态))
    }
}

fn 解析HTTP状态码(输出: &[u8]) -> Option<u16> {
    let 有头部结束 = 输出.windows(4).any(|窗口| 窗口 == b"\r\n\r\n")
        || 输出.windows(2).any(|窗口| 窗口 == b"\n\n");
    if !有头部结束 {
        return None;
    }
    let 首行结束 = 输出.iter().position(|字节| *字节 == b'\n')?;
    let mut 首行 = &输出[..首行结束];
    if 首行.ends_with(b"\r") {
        首行 = &首行[..首行.len() - 1];
    }
    let 余下 = ["HTTP/1.0 ", "HTTP/1.1 ", "HTTP/2 ", "HTTP/2.0 "]
        .iter()
        .find_map(|前缀| 首行.strip_prefix(前缀.as_bytes()))?;
    if 余下.len() < 3 || !余下[..3].iter().all(|字节| 字节.is_ascii_digit()) {
        return None;
    }
    if 余下.len() > 3 && 余下[3] != b' ' {
        return None;
    }
    let 状态码文本 = std::str::from_utf8(&余下[..3]).ok()?;
    let 状态码 = 状态码文本.parse().ok()?;
    (100..=599).contains(&状态码).then_some(状态码)
}

fn 解析评论回执(输出: &[u8]) -> Option<u64> {
    let mut 偏移 = 0;
    for 行 in 输出.split_inclusive(|字节| *字节 == b'\n') {
        偏移 += 行.len();
        if matches!(行, b"\r\n" | b"\n") {
            return serde_json::from_slice::<Value>(&输出[偏移..])
                .ok()?
                .get("id")?
                .as_u64()
                .filter(|编号| *编号 > 0);
        }
    }
    None
}

fn kody终态评论反应(输出: &str) -> bool {
    // 对照 GitHub 上 Kody 官方 App 在触发评论上的状态反应。
    // 这里只释放本地占位，审查覆盖仍以独立的运行记录和提交为准。
    let Ok(页面) = serde_json::from_str::<Vec<Vec<Value>>>(输出) else {
        return false;
    };
    let mut 终态数量 = 0;
    for 反应 in 页面.iter().flatten().filter(|反应| {
        反应.pointer("/user/id").and_then(Value::as_u64) == Some(148_880_201)
            && 反应.pointer("/user/login").and_then(Value::as_str) == Some("kody-ai[bot]")
            && 反应.pointer("/user/type").and_then(Value::as_str) == Some("Bot")
    }) {
        match 反应.get("content").and_then(Value::as_str) {
            Some("hooray" | "confused" | "eyes") => 终态数量 += 1,
            _ => return false,
        }
    }
    终态数量 == 1
}

fn 写入输出错误(程序: &Path, 可能写入: bool) -> Kody执行错误 {
    if 可能写入 {
        Kody执行错误::命令结果未知(程序名称(程序))
    } else {
        Kody执行错误::输出无效(程序名称(程序))
    }
}

#[cfg(test)]
async fn 读取上限(
    mut 输入: impl AsyncRead + Unpin, 上限: usize
) -> std::io::Result<Vec<u8>> {
    let mut 输出 = Vec::with_capacity(上限.min(8192));
    let mut 缓冲 = [0_u8; 8192];
    loop {
        let 数量 = 输入.read(&mut 缓冲).await?;
        if 数量 == 0 {
            return Ok(输出);
        }
        if 输出.len().saturating_add(数量) > 上限 {
            return Err(std::io::Error::other("外部命令输出超过字节上限"));
        }
        输出.extend_from_slice(&缓冲[..数量]);
    }
}

fn 十六进制摘要(输入: &[u8]) -> String {
    format!("{:x}", Sha256::digest(输入))
}

fn 添加显示文本(mut 结果: Value, 命令: &Kody命令) -> Value {
    let 显示 = match 命令 {
        Kody命令::帮助 { .. } => 显示帮助(&结果),
        Kody命令::工作台 { .. } | Kody命令::状态 { .. } => 显示状态(&结果),
        Kody命令::审查(_) => 显示审查(&结果),
        Kody命令::同步 { .. } => 显示同步(&结果),
        Kody命令::意见 { .. } => 显示意见(&结果),
        _ => String::new(),
    };
    if !显示.is_empty() {
        结果["display"] = Value::String(显示);
    }
    结果
}

fn 显示帮助(结果: &Value) -> String {
    let mut 行 = vec!["Kody 命令已由 Rust Core 路由。".to_string()];
    if let Some(命令) = 结果
        .pointer("/command/command/commands")
        .and_then(Value::as_array)
    {
        for 项 in 命令 {
            let Some(名称) = 项.get("name").and_then(Value::as_str) else {
                continue;
            };
            let 阶段 = 项
                .get("phase")
                .and_then(Value::as_str)
                .map_or(String::new(), |值| format!("[{值}] "));
            let 摘要 = 项
                .get("description")
                .and_then(Value::as_str)
                .map_or(String::new(), |值| format!("：{值}"));
            行.push(format!("- {阶段}`{名称}`{摘要}"));
        }
    }
    行.join("\n")
}

struct 有界字节计数器 {
    字节数: usize,
    上限: usize,
    超限: bool,
}

impl std::io::Write for 有界字节计数器 {
    fn write(&mut self, 数据: &[u8]) -> std::io::Result<usize> {
        if 数据.len() > self.上限.saturating_sub(self.字节数) {
            self.超限 = true;
            return Err(std::io::Error::other("字节上限"));
        }
        self.字节数 += 数据.len();
        Ok(数据.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn 计量条目字节(项: &Value, 上限: usize) -> Result<Option<usize>, Kody执行错误> {
    let mut 计数器 = 有界字节计数器 {
        字节数: 0,
        上限,
        超限: false,
    };
    match serde_json::to_writer(&mut 计数器, 项) {
        Ok(()) => Ok(Some(计数器.字节数)),
        Err(_) if 计数器.超限 => Ok(None),
        Err(_) => Err(Kody执行错误::协调状态不可用),
    }
}

fn 检查意见快照容量(
    字节: usize,
    数量: usize,
    已用字节: usize,
) -> Result<(), Kody执行错误> {
    if 字节 > 意见快照字节上限 {
        return Err(命令错误::参数错误(
            "单份意见快照超过 16 MiB 上限，无法分页；请缩小筛选范围".into(),
        )
        .into());
    }
    if 数量 >= 意见快照数量上限 || 字节 > 意见快照字节上限.saturating_sub(已用字节)
    {
        return Err(命令错误::参数错误("意见快照容量已满，请稍后重新查询".into()).into());
    }
    Ok(())
}

fn 绑定快照标识(mut 页: Value, 标识: &str) -> Result<Value, Kody执行错误> {
    let 原标识 = 页["snapshot"]
        .as_str()
        .ok_or(Kody执行错误::协调状态不可用)?;
    if 原标识.len() != 标识.len() {
        return Err(Kody执行错误::协调状态不可用);
    }
    if let Some(命令) = 页["nextPage"].as_str() {
        let (前缀, 尾部) = 命令
            .rsplit_once(" --snapshot ")
            .ok_or(Kody执行错误::协调状态不可用)?;
        if 尾部 != 原标识 {
            return Err(Kody执行错误::协调状态不可用);
        }
        页["nextPage"] = json!(format!("{前缀} --snapshot {标识}"));
    }
    页["snapshot"] = json!(标识);
    Ok(页)
}

fn 意见分页结果(
    快照: &Value, 页码: usize, 起点: usize
) -> Result<Value, Kody执行错误> {
    let 意见 = 快照["findings"]
        .as_array()
        .ok_or(Kody执行错误::协调状态不可用)?;
    if 页码 > 1 && 起点 >= 意见.len() {
        return Err(命令错误::参数错误("页码超出范围".into()).into());
    }
    let mut 对象 = 快照
        .as_object()
        .ok_or(Kody执行错误::协调状态不可用)?
        .iter()
        .filter(|(键, _)| 键.as_str() != "findings")
        .map(|(键, 值)| (键.clone(), 值.clone()))
        .collect::<serde_json::Map<_, _>>();
    对象.insert("page".into(), json!(页码));
    let 构造 = |条目: &[Value]| -> Result<Value, Kody执行错误> {
        let 结束 = 起点 + 条目.len();
        let mut 页 = 对象.clone();
        页.insert("findings".into(), json!(条目));
        页.insert("offset".into(), json!(起点));
        let 下一偏移 = (结束 < 意见.len()).then_some(结束);
        页.insert("nextOffset".into(), json!(下一偏移));
        let 下一页 = if let Some(偏移) = 下一偏移 {
            let 模板 = 快照["nextPage"]
                .as_str()
                .ok_or(Kody执行错误::协调状态不可用)?;
            let 页码 = 页码.checked_add(1).ok_or(Kody执行错误::协调状态不可用)?;
            json!(模板.replace(
                " --page 2 --snapshot ",
                &format!(" --page {页码} --offset {偏移} --snapshot ")
            ))
        } else {
            Value::Null
        };
        页.insert("nextPage".into(), 下一页);
        Ok(Value::Object(页))
    };
    let 符合响应字节上限 = |页: &Value| -> Result<bool, Kody执行错误> {
        let 数据 = serde_json::to_vec(页)
            .map_err(|_| Kody执行错误::协调状态不可用)?
            .len();
        let 显示 = serde_json::to_vec(&显示意见(页))
            .map_err(|_| Kody执行错误::协调状态不可用)?
            .len();
        Ok(数据.saturating_add(显示) <= 意见响应字节上限)
    };
    let mut 预算页 = if 起点 < 意见.len() {
        构造(&[Value::Null])?
    } else {
        构造(&[])?
    };
    预算页["findings"] = json!([]);
    if let Some(模板) = 快照["nextPage"].as_str() {
        // 此片段须与首页生成的续页命令一致；最大整数预留页码和偏移的最长编码。
        预算页["nextPage"] = json!(模板.replace(
            " --page 2 --snapshot ",
            &format!(" --page {} --offset {} --snapshot ", usize::MAX, usize::MAX)
        ));
        预算页["nextOffset"] = json!(usize::MAX);
    }
    let 空显示 = json!({"findings":[]});
    let 空显示字节 = serde_json::to_vec(&显示意见(&空显示))
        .map_err(|_| Kody执行错误::协调状态不可用)?
        .len();
    let 条目字节 = |项: &Value| -> Result<(usize, usize), Kody执行错误> {
        let Some(数据) = 计量条目字节(项, 意见响应字节上限)? else {
            // 第一项跳过单条精确校验，第二项阻止条目进入当前页；均为超限哨兵。
            return Ok((
                意见响应字节上限.saturating_add(1),
                意见响应字节上限.saturating_add(1),
            ));
        };
        let 显示项: serde_json::Map<String, Value> =
            ["severity", "status", "path", "line", "url", "bodyOmitted"]
                .iter()
                .filter_map(|键| 项.get(*键).map(|值| ((*键).to_owned(), 值.clone())))
                .collect();
        let 显示 = serde_json::to_vec(&显示意见(&json!({"findings":[显示项]})))
            .map_err(|_| Kody执行错误::协调状态不可用)?
            .len();
        Ok((
            数据,
            数据
                .saturating_add(显示.saturating_sub(空显示字节))
                .saturating_add(1),
        ))
    };
    let mut 已用字节 = serde_json::to_vec(&预算页)
        .map_err(|_| Kody执行错误::协调状态不可用)?
        .len()
        .saturating_add(
            serde_json::to_vec(&显示意见(&预算页))
                .map_err(|_| Kody执行错误::协调状态不可用)?
                .len(),
        );
    let mut 条目 = Vec::new();
    for 项 in 意见.iter().skip(起点).take(20) {
        let (条目序列化字节, 新增字节) = 条目字节(项)?;
        if 已用字节.saturating_add(新增字节) > 意见响应字节上限 {
            if 条目.is_empty() {
                if 条目序列化字节 <= 意见响应字节上限 {
                    let 精确页 = 构造(std::slice::from_ref(项))?;
                    if 符合响应字节上限(&精确页)? {
                        return Ok(精确页);
                    }
                }
                let 链接 = 项
                    .get("url")
                    .and_then(Value::as_str)
                    .filter(|值| 值.starts_with("https://") || 值.starts_with("http://"));
                let mut 精简 = json!({"id":项.get("id"), "url":链接, "bodyOmitted":true});
                for 键 in [
                    "kind",
                    "severity",
                    "status",
                    "path",
                    "line",
                    "commitSha",
                    "author",
                    "createdAt",
                ] {
                    if let Some(值) = 项.get(键) {
                        精简[键] = 值.clone();
                        if 已用字节.saturating_add(条目字节(&精简)?.1) > 意见响应字节上限
                        {
                            精简.as_object_mut().unwrap().remove(键);
                        }
                    }
                }
                条目.push(精简);
                if !符合响应字节上限(&构造(&条目)?)? {
                    return Err(命令错误::参数错误(
                        "意见链接或标识超过桥接传输上限".into(),
                    )
                    .into());
                }
            }
            break;
        }
        已用字节 += 新增字节;
        条目.push(项.clone());
    }
    let 结果 = 构造(&条目)?;
    if !符合响应字节上限(&结果)? {
        return Err(命令错误::参数错误("意见页超过桥接传输上限".into()).into());
    }
    Ok(结果)
}

pub fn 投影工作台意见(结果: &mut Value) {
    let Some(意见) = 结果.get_mut("findings").and_then(Value::as_array_mut) else {
        return;
    };
    for 条目 in 意见 {
        if !matches!(条目["author"].as_str(), Some("kody-ai" | "kody-ai[bot]")) {
            continue;
        }
        let Some(正文) = 条目["body"].as_str() else {
            continue;
        };
        let mut 行 = 正文.lines().map(str::trim).filter(|行| !行.is_empty());
        let Some(首行) = 行.next() else {
            continue;
        };
        let 标题行 = if 首行.starts_with("![kody code-review](") {
            首行
                .find("**")
                .map(|位置| &首行[位置..])
                .or_else(|| 行.next())
                .unwrap_or_default()
        } else {
            首行
        };
        let Some(标题) = 标题行
            .strip_prefix("**")
            .and_then(|值| 值.strip_suffix("**"))
        else {
            continue;
        };
        if 标题.is_empty() || 标题.chars().count() > 200 {
            continue;
        }
        let 说明 = 行
            .next()
            .filter(|行| !行.starts_with('<') && !行.starts_with("Kody rule violation:"))
            .map(|行| 行.chars().take(360).collect::<String>());
        let 标题 = 标题.to_owned();
        let 类型 = [
            ("![Bug](", "bug"),
            ("![Performance](", "performance"),
            ("![Security](", "security"),
            ("![Kody Rules](", "kody_rule"),
            ("![Code Quality](", "code_quality"),
        ]
        .into_iter()
        .find_map(|(标识, 类别)| 首行.contains(标识).then_some(类别));
        条目["title"] = json!(标题);
        条目["type"] = json!(类型);
        条目["summary"] = json!(说明);
    }
}

fn 显示意见(结果: &Value) -> String {
    let 意见 = 结果
        .get("findings")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let 数量 = 结果
        .get("count")
        .and_then(Value::as_u64)
        .map_or(意见.len(), |值| usize::try_from(值).unwrap_or(usize::MAX));
    let mut 行 = vec![format!("Kody 意见：{数量}")];
    let 提交 = 结果
        .get("headSha")
        .and_then(Value::as_str)
        .filter(|值| matches!(值.len(), 40 | 64) && 值.bytes().all(|字节| 字节.is_ascii_hexdigit()))
        .unwrap_or("未知");
    行.push(format!("开始同步时观察到的 PR HEAD：{提交}；不代表每条意见所属提交或审查覆盖，同步期间远端提交可能已变化。"));
    for 项 in 意见.iter().take(20) {
        let 严重度 = 项
            .get("severity")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let 状态 = 项
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let 路径 = 项.get("path").and_then(Value::as_str).unwrap_or("PR 评论");
        let 行号 = 项
            .get("line")
            .and_then(Value::as_u64)
            .map_or(String::new(), |值| format!(":{值}"));
        let 链接 = 项
            .get("url")
            .and_then(Value::as_str)
            .map_or(String::new(), |值| format!(" {值}"));
        行.push(format!("- [{严重度}/{状态}] {路径}{行号}{链接}"));
        if 项.get("bodyOmitted").and_then(Value::as_bool) == Some(true) {
            行.push(if 项.get("url").and_then(Value::as_str).is_some() {
                "  意见内容过大，已省略；请通过原始链接查看。".to_string()
            } else {
                "  意见内容过大，已省略；没有可用原始链接，无法在此查看原文。".to_string()
            });
        }
    }
    if let Some(下一页) = 结果.get("nextPage").and_then(Value::as_str) {
        行.push(format!("下一页：{下一页}"));
    }
    if 结果.get("deliveryStatus").and_then(Value::as_str) == Some("unknown") {
        行.push("投递状态未知，--new 包含所有未确认意见。".to_string());
    }
    行.join("\n")
}

fn 解析分页信息(连接: &Value) -> Result<(bool, Option<&str>), Kody执行错误> {
    let 有下一页 = 连接
        .pointer("/pageInfo/hasNextPage")
        .and_then(Value::as_bool)
        .ok_or(Kody执行错误::输出无效("GitHub GraphQL 分页状态"))?;
    let 游标 = 连接.pointer("/pageInfo/endCursor").and_then(Value::as_str);
    if 有下一页 && 游标.is_none_or(str::is_empty) {
        return Err(Kody执行错误::输出无效("GitHub GraphQL 游标"));
    }
    Ok((有下一页, 游标))
}

fn 显示同步(结果: &Value) -> String {
    let 计数 = |字段: &str| 结果.get(字段).and_then(Value::as_array).map_or(0, Vec::len);
    [
        "Kody 同步完成。".to_string(),
        format!("根评论：{}", 计数("rootComments")),
        format!("Review：{}", 计数("reviews")),
        format!("行内线程：{}", 计数("threads")),
        format!(
            "分页完整：{}",
            if 结果.get("paginationComplete").and_then(Value::as_bool) == Some(true) {
                "是"
            } else {
                "否"
            }
        ),
    ]
    .join("\n")
}

fn 显示状态(结果: &Value) -> String {
    let 状态 = 结果
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let mut 行 = vec![format!("Kody 状态：{状态}")];
    for (标签, 字段) in [
        ("仓库", "repository"),
        ("分支", "branch"),
        ("本地 HEAD", "localHeadSha"),
    ] {
        if let Some(值) = 结果.get(字段).and_then(Value::as_str) {
            行.push(format!("{标签}：{值}"));
        }
    }
    if let Some(拉取请求) = 结果.get("pullRequest") {
        let 编号 = 拉取请求
            .get("number")
            .and_then(Value::as_u64)
            .map_or_else(|| "未知".to_string(), |值| format!("#{值}"));
        let 状态 = 拉取请求.get("state").and_then(Value::as_str).unwrap_or("");
        行.push(format!("PR：{编号} {状态}").trim().to_string());
        if let Some(提交) = 拉取请求.get("headSha").and_then(Value::as_str) {
            行.push(format!("PR HEAD：{提交}"));
        }
        if let Some(链接) = 拉取请求.get("url").and_then(Value::as_str) {
            行.push(format!("来源：{链接}"));
        }
    }
    if let Some(覆盖) = 结果.get("coverage").and_then(Value::as_str) {
        行.push(format!("审查覆盖：{覆盖}"));
    }
    if 结果.get("historyTruncated").and_then(Value::as_bool) == Some(true) {
        行.push("审查历史已截断，结果可能不完整".to_string());
    }
    if let Some(状态) = 结果.pointer("/activeReview/status").and_then(Value::as_str) {
        行.push(format!("活动审查：{状态}"));
    }
    if let Some(提交) = 结果
        .pointer("/currentEvidence/reviewedCommitSha")
        .and_then(Value::as_str)
    {
        行.push(format!("已审提交：{提交}"));
    }
    if let Some(版本) = 结果
        .pointer("/capabilities/kodusCli/version")
        .and_then(Value::as_str)
        .filter(|值| !值.is_empty())
    {
        行.push(format!("Kodus：可用 {版本}"));
    }
    if let (Some(增量), Some(完整)) = (
        结果
            .pointer("/capabilities/review/incremental")
            .and_then(Value::as_bool),
        结果
            .pointer("/capabilities/review/full")
            .and_then(Value::as_bool),
    ) {
        行.push(format!(
            "审查能力：增量 {}，完整 {}",
            if 增量 { "可用" } else { "不可用" },
            if 完整 { "可用" } else { "不可用" }
        ));
    }
    行.join("\n")
}

fn 显示审查(结果: &Value) -> String {
    let 状态 = 结果
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let 覆盖 = 结果
        .get("coverage")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let 已提交 = 结果
        .get("submitted")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut 行 = vec![
        format!("Kody 审查：{状态}"),
        format!("审查覆盖：{覆盖}"),
        format!("已发送：{}", if 已提交 { "是" } else { "否" }),
    ];
    if 状态 == "coordination_busy" {
        行.push("审查触发预留未解除，请核验远端审查状态。".to_owned());
    }
    if let Some(提交) = 结果.get("headSha").and_then(Value::as_str) {
        行.push(format!("HEAD：{提交}"));
    }
    if let Some(状态) = 结果.pointer("/active/status").and_then(Value::as_str) {
        行.push(format!("活动审查：{状态}"));
    }
    行.join("\n")
}

async fn 核验Kody工作树(
    工作树: &Path, 截止时间: Instant
) -> Result<(), Kody执行错误> {
    const 操作: &str = "工作树检查";
    static 名额: Semaphore = Semaphore::const_new(8);
    if Instant::now() >= 截止时间 {
        return Err(Kody执行错误::请求过期(操作));
    }
    let 工作树 = 工作树.to_owned();
    let 检查 = 有界文件系统操作(&名额, move || {
        if 工作树.is_dir() {
            Ok(())
        } else {
            Err(Kody执行错误::工作树无效)
        }
    });
    tokio::time::timeout_at(截止时间.into(), 检查)
        .await
        .map_err(|_| Kody执行错误::请求过期(操作))??;
    if Instant::now() >= 截止时间 {
        return Err(Kody执行错误::请求过期(操作));
    }
    Ok(())
}

async fn 有界文件系统操作<T: Send + 'static>(
    名额: &'static Semaphore,
    操作: impl FnOnce() -> Result<T, Kody执行错误> + Send + 'static,
) -> Result<T, Kody执行错误> {
    let 许可 = 名额
        .acquire()
        .await
        .map_err(|_| Kody执行错误::协调状态不可用)?;
    let (发送, 接收) = oneshot::channel();
    // 慢速挂载点可能在请求过期后才返回，运行时关闭时不能等待这个线程。
    std::thread::Builder::new()
        .spawn(move || {
            let _许可 = 许可;
            if !发送.is_closed() {
                let _ = 发送.send(操作());
            }
        })
        .map_err(|_| Kody执行错误::协调状态不可用)?;
    接收.await.map_err(|_| Kody执行错误::协调状态不可用)?
}

#[cfg(windows)]
fn Windows系统目录() -> Option<PathBuf> {
    twinny_win_process::系统目录()
}

#[cfg(windows)]
async fn 解析Windows程序(
    工作树: Option<PathBuf>,
) -> Result<(PathBuf, PathBuf, PathBuf, std::ffi::OsString), Kody执行错误> {
    static 名额: Semaphore = Semaphore::const_new(4);
    有界文件系统操作(&名额, move || {
        let 工作树 = 工作树
            .map(|目录| 目录.canonicalize().map_err(|_| Kody执行错误::工作树无效))
            .transpose()?;
        if 工作树.as_ref().is_some_and(|目录| !目录.is_dir()) {
            return Err(Kody执行错误::工作树无效);
        }
        Ok((
            查找Windows程序("kodus.cmd", 工作树.as_deref()),
            查找Windows程序("gh.exe", 工作树.as_deref()),
            查找Windows程序("git.exe", 工作树.as_deref()),
            安全Windows搜索路径(工作树.as_deref())?,
        ))
    })
    .await
}

#[cfg(windows)]
fn 安全Windows目录(
    目录: &Path, 工作树: Option<&Path>, 当前目录: Option<&Path>
) -> bool {
    工作树.is_none_or(|工作树| !目录.starts_with(工作树))
        && 当前目录.is_none_or(|当前| {
            if 工作树.is_some() {
                目录 != 当前
            } else {
                !目录.starts_with(当前)
            }
        })
}

#[cfg(windows)]
fn 安全Windows搜索路径(
    工作树: Option<&Path>,
) -> Result<std::ffi::OsString, Kody执行错误> {
    let 当前目录 = std::env::current_dir()
        .ok()
        .and_then(|目录| 目录.canonicalize().ok());
    let 目录: Vec<_> = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|路径| std::env::split_paths(&路径).collect::<Vec<_>>())
        .filter(|目录| 目录.is_absolute())
        .filter_map(|目录| 目录.canonicalize().ok())
        .filter(|目录| 安全Windows目录(目录, 工作树, 当前目录.as_deref()))
        .collect();
    std::env::join_paths(目录).map_err(|_| Kody执行错误::程序缺失("外部程序搜索路径"))
}

#[cfg(windows)]
fn 查找Windows程序(名称: &str, 工作树: Option<&Path>) -> PathBuf {
    let 当前目录 = std::env::current_dir()
        .ok()
        .and_then(|目录| 目录.canonicalize().ok());
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|路径| std::env::split_paths(&路径).collect::<Vec<_>>())
        .filter(|目录| 目录.is_absolute())
        .map(|目录| 目录.join(名称))
        .find_map(|程序| {
            let 真实目录 = 程序.parent()?.canonicalize().ok()?;
            let 真实程序 = 程序.canonicalize().ok()?;
            (真实程序.is_file()
                && 安全Windows目录(&真实目录, 工作树, 当前目录.as_deref())
                && 真实程序
                    .parent()
                    .is_some_and(|目录| 安全Windows目录(目录, 工作树, 当前目录.as_deref())))
            .then_some(真实程序)
        })
        .unwrap_or_default()
}

fn 构建外部命令(程序: &Path, 参数: &[&str]) -> Result<Command, Kody执行错误> {
    #[cfg(windows)]
    if 程序
        .extension()
        .and_then(|值| 值.to_str())
        .is_some_and(|值| matches!(值.to_ascii_lowercase().as_str(), "cmd" | "bat"))
    {
        use std::os::windows::process::CommandExt;
        let 程序路径 = 程序.to_string_lossy();
        let 程序路径 = if let Some(路径) = 程序路径.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{路径}")
        } else {
            程序路径
                .strip_prefix(r"\\?\")
                .unwrap_or(&程序路径)
                .to_owned()
        };
        let mut 行 = 安全cmd参数(&程序路径)?;
        for 参数 in 参数 {
            行.push(' ');
            行.push_str(&安全cmd参数(参数)?);
        }
        let 系统目录 =
            Windows系统目录().ok_or(Kody执行错误::程序缺失("Windows 系统目录"))?;
        let mut 命令 = Command::new(系统目录.join("cmd.exe"));
        命令.args(["/D", "/S"]);
        命令.as_std_mut().raw_arg(format!("/C \"{行}\""));
        return Ok(命令);
    }
    let mut 命令 = Command::new(程序);
    命令.args(参数);
    Ok(命令)
}

#[cfg(windows)]
fn 安全cmd参数(值: &str) -> Result<String, Kody执行错误> {
    if 值.contains(['"', '%', '\r', '\n']) || 值.chars().any(|字符| 字符.is_control()) {
        return Err(Kody执行错误::输出无效("外部命令参数"));
    }
    Ok(format!("\"{值}\""))
}

fn 解析严重度(正文: &str) -> 严重度 {
    let 小写 = 正文.to_ascii_lowercase();
    for (标记, 等级) in [
        ("severity_level-critical", 严重度::严重),
        ("severity_level-high", 严重度::高),
        ("severity_level-medium", 严重度::中),
        ("severity_level-low", 严重度::低),
    ] {
        if 小写.contains(标记) {
            return 等级;
        }
    }
    严重度::未知
}

fn 路径文本(路径: &Path) -> Result<&str, Kody执行错误> {
    路径.to_str().ok_or(Kody执行错误::工作树无效)
}

fn 程序名称(程序: &Path) -> &'static str {
    match 程序.file_stem().and_then(|值| 值.to_str()) {
        Some("kodus") => "kodus",
        Some("gh") => "gh",
        Some("git") => "git",
        _ => "外部命令",
    }
}

pub fn 解析远端仓库(远端: &str) -> Option<仓库身份> {
    let 远端 = 远端.trim().trim_end_matches('/');
    let 路径 = 远端
        .strip_prefix("https://github.com/")
        .or_else(|| 远端.strip_prefix("http://github.com/"))
        .or_else(|| 远端.strip_prefix("ssh://git@github.com/"))
        .or_else(|| 远端.strip_prefix("git@github.com:"))?;
    仓库身份::解析(路径.trim_end_matches(".git")).ok()
}

fn 读取工作树远端(输出: &str) -> Vec<(String, String)> {
    输出
        .lines()
        .filter_map(|行| {
            let (远端, 地址) = 行.split_once('\t')?;
            let 地址 = 地址.strip_suffix(" (fetch)")?;
            let 仓库 = 解析远端仓库(地址)?.全名();
            let (所有者, 名称) = 仓库.split_once('/')?;
            if 远端.is_empty()
                || 远端.chars().any(char::is_control)
                || !所有者
                    .bytes()
                    .all(|值| 值.is_ascii_alphanumeric() || 值 == b'-')
                || !名称
                    .bytes()
                    .all(|值| 值.is_ascii_alphanumeric() || matches!(值, b'-' | b'.' | b'_'))
            {
                return None;
            }
            Some((远端.to_owned(), 仓库))
        })
        .collect()
}

fn 校验分页快照(
    值: Option<&Value>, 预期: &拉取请求快照
) -> Result<(), Kody执行错误> {
    let 值 = 值.ok_or(Kody执行错误::输出无效("GitHub GraphQL PR 快照"))?;
    if !值.get("isDraft").is_some_and(Value::is_boolean)
        || !值.get("state").is_some_and(Value::is_string)
        || !值.get("headRepository").is_some_and(|仓库| {
            仓库.is_null()
                || 仓库
                    .get("nameWithOwner")
                    .and_then(Value::as_str)
                    .and_then(|名称| 仓库身份::解析(名称).ok())
                    .is_some()
        })
    {
        return Err(Kody执行错误::输出无效("GitHub GraphQL PR 快照"));
    }
    let 快照 = 解析拉取请求(值).ok_or(Kody执行错误::输出无效("GitHub GraphQL PR 快照"))?;
    if &快照 != 预期 {
        return Err(Kody执行错误::拉取请求状态已变化);
    }
    Ok(())
}

fn 拉取请求主机(链接: &str) -> Option<&str> {
    let (主机, 路径) = 链接.strip_prefix("https://")?.split_once('/')?;
    if 路径.is_empty()
        || 主机.is_empty()
        || !主机
            .bytes()
            .all(|字节| 字节.is_ascii_alphanumeric() || matches!(字节, b'.' | b'-'))
    {
        return None;
    }
    Some(主机)
}

fn 解析拉取请求(值: &Value) -> Option<拉取请求快照> {
    Some(拉取请求快照 {
        编号: 值.get("number")?.as_u64().filter(|值| *值 > 0)?,
        头提交: 值.get("headRefOid")?.as_str()?.into(),
        基础提交: 值.get("baseRefOid")?.as_str()?.into(),
        来源仓库: 值
            .pointer("/headRepository/nameWithOwner")
            .and_then(Value::as_str)
            .and_then(|值| 仓库身份::解析(值).ok()),
        来源链接: 值.get("url")?.as_str()?.into(),
        草稿: 值.get("isDraft").and_then(Value::as_bool).unwrap_or(false),
        状态: 值
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("UNKNOWN")
            .into(),
    })
}

fn 候选协议值(值: &Value) -> Option<Value> {
    let 拉取请求 = 解析拉取请求(值)?;
    Some(拉取请求协议值(&拉取请求))
}

fn 拉取请求协议值(拉取请求: &拉取请求快照) -> Value {
    json!({
        "number":拉取请求.编号,
        "headSha":拉取请求.头提交,
        "headRepository":拉取请求.来源仓库.as_ref().map(仓库身份::全名),
        "url":拉取请求.来源链接,
        "isDraft":拉取请求.草稿,
        "state":拉取请求.状态,
    })
}

fn 审查运行状态(运行: &Value) -> &str {
    let 状态 = 运行
        .pointer("/automationExecution/status")
        .and_then(Value::as_str);
    match 状态 {
        Some("success") => {}
        Some("skipped")
            if 运行
                .pointer("/automationExecution/errorMessage")
                .and_then(Value::as_str)
                == Some("PR is paused due to multiple pushes in a short time window.") =>
        {
            return "paused_retryable";
        }
        Some(状态 @ ("in_progress" | "pending" | "error" | "failed" | "partial_error")) => {
            return 状态;
        }
        _ => return "unknown",
    }
    let 阶段: Vec<_> = 运行
        .get("codeReviewTimeline")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|阶段记录| {
            阶段记录.get("stageName").and_then(Value::as_str) == Some("AgentReviewStage")
        })
        .collect();
    if 阶段
        .iter()
        .any(|阶段记录| 阶段记录.get("status").and_then(Value::as_str) == Some("success"))
    {
        "success"
    } else if !阶段.is_empty()
        && 阶段
            .iter()
            .all(|阶段记录| 阶段记录.get("status").and_then(Value::as_str) == Some("skipped"))
    {
        "skipped"
    } else {
        "unknown"
    }
}

fn 可复用覆盖(历史: &[Value], 头提交: &str) -> Result<Option<Value>, Kody执行错误> {
    for 项 in 历史 {
        let 状态 = 项.get("status").and_then(Value::as_str);
        let 提交 = 项.get("reviewedCommitSha").and_then(Value::as_str);
        if 状态 == Some("unknown") && 提交.is_none_or(|提交| 提交 == 头提交) {
            return Err(Kody执行错误::输出无效(
                "Kody 审查阶段状态未知，未触发审查",
            ));
        }
        if matches!(状态, Some("error" | "failed" | "partial_error")) && 提交 == Some(头提交)
        {
            return Ok(None);
        }
        if 状态 == Some("success") && 提交 == Some(头提交) {
            return Ok(Some(项.clone()));
        }
    }
    Ok(None)
}

struct 历史协调状态<'a> {
    已覆盖: bool,
    当前失败: bool,
    运行位置: HashMap<&'a str, (usize, usize)>,
    首个可确认失败: Option<usize>,
    历史: &'a [Value],
}

fn 分析历史协调状态<'a>(
    历史: &'a [Value],
    头提交: &str,
) -> Result<历史协调状态<'a>, Kody执行错误> {
    let 已覆盖 = 可复用覆盖(历史, 头提交)?.is_some();
    let 当前失败 = !已覆盖
        && 历史.iter().any(|项| {
            matches!(
                项.get("status").and_then(Value::as_str),
                Some("error" | "failed" | "partial_error")
            ) && 项.get("reviewedCommitSha").and_then(Value::as_str) == Some(头提交)
        });
    let mut 运行位置 = HashMap::new();
    if 当前失败 {
        for (位置, 项) in 历史.iter().enumerate() {
            if let Some(标识) = 项
                .get("executionId")
                .and_then(Value::as_str)
                .filter(|值| !值.is_empty())
            {
                let 条目 = 运行位置.entry(标识).or_insert((位置, 0));
                条目.1 += 1;
            }
        }
    }
    let 首个可确认失败 = if 当前失败 {
        历史.iter().enumerate().find_map(|(位置, 项)| {
            let 标识 = 项
                .get("executionId")
                .and_then(Value::as_str)
                .filter(|值| !值.is_empty())?;
            (matches!(
                项.get("status").and_then(Value::as_str),
                Some("error" | "failed" | "partial_error")
            ) && 项.get("reviewedCommitSha").and_then(Value::as_str) == Some(头提交)
                && 运行位置.get(标识).is_some_and(|条目| 条目.1 == 1))
            .then_some(位置)
        })
    } else {
        None
    };
    Ok(历史协调状态 {
        已覆盖,
        当前失败,
        运行位置,
        首个可确认失败,
        历史,
    })
}

fn 应用历史协调状态(
    协调器: &mut 审查协调器,
    键: &拉取请求键,
    头提交: &str,
    状态: &历史协调状态<'_>,
) -> Result<(), Kody执行错误> {
    if 状态.已覆盖 {
        return Ok(());
    }
    if 状态.当前失败 {
        for 完成 in 协调器.已完成(键).iter().filter(|项| 项.已审提交 == 头提交) {
            let 标识 = 完成.远端运行标识.as_deref().filter(|项| !项.is_empty());
            let 可确认 = 标识
                .and_then(|值| 状态.运行位置.get(值))
                .is_some_and(|&(位置, 次数)| {
                    次数 == 1
                        && 状态.历史[位置].get("status").and_then(Value::as_str) == Some("success")
                        && 状态.历史[位置]
                            .get("reviewedCommitSha")
                            .and_then(Value::as_str)
                            == Some(头提交)
                        && 状态.首个可确认失败.is_some_and(|失败位置| 失败位置 < 位置)
                });
            if !可确认 {
                return Err(Kody执行错误::输出无效(
                    "同一提交存在成功缓存与失败记录，无法确认先后，未触发审查",
                ));
            }
        }
        协调器.清除提交的完成记录(键, 头提交);
    } else {
        协调器.标记失败(键);
    }
    Ok(())
}

#[cfg(test)]
fn 更新历史后的协调状态(
    协调器: &mut 审查协调器,
    键: &拉取请求键,
    历史: &[Value],
    头提交: &str,
) -> Result<(), Kody执行错误> {
    let 状态 = 分析历史协调状态(历史, 头提交)?;
    应用历史协调状态(协调器, 键, 头提交, &状态)
}

fn 活动审查(历史: &[Value]) -> Option<Value> {
    历史.iter().find_map(|项| {
        let 状态 = 项.get("status")?.as_str()?;
        matches!(状态, "in_progress" | "pending").then(|| 项.clone())
    })
}

fn 状态历史覆盖(
    历史: &[Value],
    头提交: &str,
    截断: bool,
) -> (&'static str, Option<Value>, Option<Value>) {
    let 当前覆盖判定 = if 截断 {
        Err(Kody执行错误::输出无效("Kody 审查历史可能被截断"))
    } else {
        可复用覆盖(历史, 头提交)
    };
    let 当前覆盖记录 = 当前覆盖判定.as_ref().ok().and_then(Clone::clone);
    let 活动 = 活动审查(历史);
    let 覆盖 = if 当前覆盖判定.is_err() && 活动.is_none() {
        "unknown"
    } else {
        覆盖状态(头提交, 历史, 活动.as_ref(), 当前覆盖记录.as_ref())
    };
    (覆盖, 活动, 当前覆盖记录)
}

fn 覆盖状态(
    头提交: &str,
    历史: &[Value],
    活动: Option<&Value>,
    当前: Option<&Value>,
) -> &'static str {
    if 活动.is_some() {
        return "running-or-queued";
    }
    if 当前.is_some() {
        return "current";
    }
    let 当前失败 = 历史.iter().any(|项| {
        项.get("reviewedCommitSha").and_then(Value::as_str) == Some(头提交)
            && matches!(
                项.get("status").and_then(Value::as_str),
                Some("error" | "failed" | "partial_error")
            )
    });
    if 当前失败 {
        return "failed";
    }
    let 旧覆盖 = 历史.iter().any(|项| {
        项.get("status").and_then(Value::as_str) == Some("success")
            && 项
                .get("reviewedCommitSha")
                .and_then(Value::as_str)
                .is_some_and(|提交| 提交 != 头提交)
    });
    if 旧覆盖 { "stale" } else { "unknown" }
}

fn 完成协议值(完成: &完成审查) -> Value {
    json!({
        "reviewedCommitSha":完成.已审提交,
        "url":完成.来源链接,
        "reviewType":审查类型名称(完成.签名.类型),
    })
}

fn 审查类型名称(类型: 审查类型) -> &'static str {
    match 类型 {
        审查类型::增量 => "incremental",
        审查类型::完整 => "full",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn 取消等待后文件系统检查仍持有名额直至完成() {
        static 名额: Semaphore = Semaphore::const_new(1);
        let (开始发送, 开始接收) = oneshot::channel();
        let (放行发送, 放行接收) = std::sync::mpsc::channel();
        let 检查 = tokio::spawn(有界文件系统操作(&名额, move || {
            开始发送.send(()).unwrap();
            放行接收.recv().unwrap();
            Ok(())
        }));
        开始接收.await.unwrap();
        检查.abort();
        assert!(检查.await.unwrap_err().is_cancelled());
        assert!(名额.try_acquire().is_err());

        放行发送.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), 有界文件系统操作(&名额, || Ok(())))
            .await
            .unwrap()
            .unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 快照续页无需解析外部程序() {
        let 服务 = Kody服务::default();
        let 上下文 = Kody运行上下文 {
            工作树: PathBuf::from("不存在的工作树"),
            配置指纹: String::new(),
            范围指纹: String::new(),
            调用者: Kody调用者::宿主,
            审查写入启动截止时间: None,
            截止时间: Instant::now() + Duration::from_secs(5),
        };
        let 错误 = 服务.执行(
            "/kody findings --page 2 --snapshot aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            &上下文,
        ).await.unwrap_err();
        assert!(错误.to_string().contains("意见快照不存在"));
    }

    #[test]
    fn 历史索引保持失败排序和标识校验() {
        let 键 = 拉取请求键 {
            仓库: 仓库身份::解析("example/repo").unwrap(),
            编号: 108,
        };
        let 签名 = 审查请求签名 {
            头提交: "head".into(),
            配置指纹: "config".into(),
            范围指纹: "scope".into(),
            类型: 审查类型::增量,
        };
        let 成功 = json!({"status":"success", "reviewedCommitSha":"head", "executionId":"success"});
        let 失败 = json!({"status":"failed", "reviewedCommitSha":"head", "executionId":"failure"});
        let 情况 = [
            (vec![失败.clone(), 成功.clone()], Some("success"), true),
            (
                vec![失败.clone(), 成功.clone(), 失败.clone()],
                Some("success"),
                false,
            ),
            (
                vec![失败.clone(), 成功.clone(), 成功.clone()],
                Some("success"),
                false,
            ),
            (
                vec![
                    json!({"status":"failed", "reviewedCommitSha":"head"}),
                    成功.clone(),
                ],
                Some("success"),
                false,
            ),
            (
                vec![
                    json!({"status":"failed", "reviewedCommitSha":"head", "executionId":""}),
                    成功.clone(),
                ],
                Some("success"),
                false,
            ),
            (
                vec![
                    失败.clone(),
                    json!({"status":"success", "reviewedCommitSha":"other", "executionId":"success"}),
                ],
                Some("success"),
                false,
            ),
            (
                vec![
                    json!({"status":"failed", "reviewedCommitSha":"other", "executionId":"other"}),
                    失败.clone(),
                    成功.clone(),
                ],
                Some("success"),
                true,
            ),
            (vec![失败.clone(), 成功.clone()], None, false),
            (vec![失败.clone(), 成功.clone()], Some(""), false),
            (
                vec![
                    失败.clone(),
                    成功.clone(),
                    json!({"status":"failed", "reviewedCommitSha":"other", "executionId":"failure"}),
                ],
                Some("success"),
                false,
            ),
        ];
        for (历史, 标识, 可重试) in 情况 {
            let mut 协调器 = 审查协调器::default();
            协调器.标记完成(
                &键,
                完成审查 {
                    签名: 签名.clone(),
                    已审提交: "head".into(),
                    来源链接: String::new(),
                    远端运行标识: 标识.map(str::to_owned),
                },
            );
            assert_eq!(
                更新历史后的协调状态(&mut 协调器, &键, &历史, "head").is_ok(),
                可重试,
                "{历史:?}"
            );
            let 决定 = 协调器.请求审查(键.clone(), 签名.clone());
            assert!(
                if 可重试 {
                    matches!(决定, 审查请求决定::开始请求)
                } else {
                    matches!(决定, 审查请求决定::复用完成(_))
                },
                "{历史:?}"
            );
        }
    }

    #[test]
    fn 多个完成记录必须全部可确认才能清理() {
        let 键 = 拉取请求键 {
            仓库: 仓库身份::解析("example/repo").unwrap(),
            编号: 108,
        };
        let 签名 = 审查请求签名 {
            头提交: "head".into(),
            配置指纹: "config".into(),
            范围指纹: "scope".into(),
            类型: 审查类型::增量,
        };
        let mut 协调器 = 审查协调器::default();
        for 标识 in [Some("success"), None] {
            协调器.标记完成(
                &键,
                完成审查 {
                    签名: 签名.clone(),
                    已审提交: "head".into(),
                    来源链接: String::new(),
                    远端运行标识: 标识.map(str::to_owned),
                },
            );
        }
        let 重复记录 = 协调器.已完成(&键)[0].clone();
        协调器.标记完成(&键, 重复记录);
        assert_eq!(协调器.已完成(&键).len(), 2);
        let 历史 = vec![
            json!({"status":"failed", "reviewedCommitSha":"head", "executionId":"failure"}),
            json!({"status":"success", "reviewedCommitSha":"head", "executionId":"success"}),
        ];
        assert!(更新历史后的协调状态(&mut 协调器, &键, &历史, "head").is_err());
        assert_eq!(协调器.已完成(&键).len(), 2);
        assert!(matches!(
            协调器.请求审查(键, 签名),
            审查请求决定::复用完成(_)
        ));
    }

    #[test]
    fn 远端历史回退时保留缓存并阻止重试() {
        let 键 = 拉取请求键 {
            仓库: 仓库身份::解析("example/repo").unwrap(),
            编号: 108,
        };
        let 签名 = 审查请求签名 {
            头提交: "head".into(),
            配置指纹: "config".into(),
            范围指纹: "scope".into(),
            类型: 审查类型::增量,
        };
        let mut 协调器 = 审查协调器::default();
        协调器.标记完成(
            &键,
            完成审查 {
                签名: 签名.clone(),
                已审提交: "head".into(),
                来源链接: "https://example.test/review".into(),
                远端运行标识: Some("success-id".into()),
            },
        );
        let 其他历史 = vec![json!({"status":"failed", "reviewedCommitSha":"other"})];
        更新历史后的协调状态(&mut 协调器, &键, &其他历史, "head").unwrap();
        assert!(matches!(
            协调器.请求审查(键.clone(), 签名.clone()),
            审查请求决定::复用完成(_)
        ));
        let 未知 = vec![json!({"status":"unknown", "reviewedCommitSha":"head"})];
        assert!(更新历史后的协调状态(&mut 协调器, &键, &未知, "head").is_err());
        let 当前失败 = vec![json!({"status":"failed", "reviewedCommitSha":"head"})];
        assert!(更新历史后的协调状态(&mut 协调器, &键, &当前失败, "head").is_err());
        assert!(matches!(
            协调器.请求审查(键.clone(), 签名.clone()),
            审查请求决定::复用完成(_)
        ));
        let 新失败 = vec![
            json!({"status":"failed", "reviewedCommitSha":"head", "executionId":"failure-id"}),
            json!({"status":"success", "reviewedCommitSha":"head", "executionId":"success-id"}),
        ];
        let 重复 = vec![新失败[0].clone(), 新失败[1].clone(), 新失败[1].clone()];
        assert!(更新历史后的协调状态(&mut 协调器, &键, &重复, "head").is_err());
        更新历史后的协调状态(&mut 协调器, &键, &新失败, "head").unwrap();
        assert_eq!(协调器.请求审查(键, 签名), 审查请求决定::开始请求);
    }

    #[test]
    fn 分页快照缺失或变化时拒绝() {
        let 值 = json!({"number":108,"headRefOid":"head","baseRefOid":"base","headRepository":{"nameWithOwner":"example/repo"},"url":"https://github.com/example/repo/pull/108","isDraft":false,"state":"OPEN"});
        let 预期 = 解析拉取请求(&值).unwrap();
        assert!(校验分页快照(Some(&值), &预期).is_ok());
        for 字段 in [
            "number",
            "headRefOid",
            "baseRefOid",
            "headRepository",
            "url",
            "isDraft",
            "state",
        ] {
            let mut 不完整 = 值.clone();
            不完整.as_object_mut().unwrap().remove(字段);
            assert_eq!(
                校验分页快照(Some(&不完整), &预期),
                Err(Kody执行错误::输出无效("GitHub GraphQL PR 快照"))
            );
        }
        let mut 变化 = 值.clone();
        变化["headRefOid"] = json!("other");
        assert_eq!(
            校验分页快照(Some(&变化), &预期),
            Err(Kody执行错误::拉取请求状态已变化)
        );
    }

    #[test]
    fn 分页状态必须可验证且下一页必须有游标() {
        for 无效 in [
            json!({}),
            json!({"pageInfo":{"hasNextPage":null}}),
            json!({"pageInfo":{"hasNextPage":"false"}}),
            json!({"pageInfo":{"hasNextPage":true,"endCursor":null}}),
            json!({"pageInfo":{"hasNextPage":true,"endCursor":""}}),
        ] {
            assert!(解析分页信息(&无效).is_err());
        }
        assert_eq!(
            解析分页信息(&json!({"pageInfo":{"hasNextPage":false,"endCursor":null}})).unwrap(),
            (false, None)
        );
        assert_eq!(
            解析分页信息(&json!({"pageInfo":{"hasNextPage":true,"endCursor":"cursor"}})).unwrap(),
            (true, Some("cursor"))
        );
    }

    #[tokio::test]
    async fn 访客不能读取或触发审查且帮助可用() {
        let 临时路径 = std::env::temp_dir().join(format!(
            "twinny-访客权限-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&临时路径).unwrap();
        struct 临时目录守卫(PathBuf);
        impl Drop for 临时目录守卫 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 临时目录 = 临时目录守卫(临时路径);
        let 程序 = 临时目录.0.join(if cfg!(windows) {
            "fixture.cmd"
        } else {
            "fixture"
        });
        let 标记 = 临时目录.0.join("called");
        #[cfg(windows)]
        std::fs::write(&程序, "@echo off\r\necho called > \"%~dp0called\"\r\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(
                &程序,
                "#!/bin/sh\nprintf called > \"$(dirname \"$0\")/called\"\n",
            )
            .unwrap();
            std::fs::set_permissions(&程序, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        assert!(
            构建外部命令(&程序, &["--version"])
                .unwrap()
                .status()
                .await
                .unwrap()
                .success()
        );
        assert!(标记.exists());
        std::fs::remove_file(&标记).unwrap();
        let 服务 = Kody服务::使用程序(程序.clone(), 程序.clone(), 程序);
        let 上下文 = Kody运行上下文 {
            工作树: PathBuf::new(),
            配置指纹: String::new(),
            范围指纹: String::new(),
            调用者: Kody调用者::访客,
            审查写入启动截止时间: None,
            截止时间: Instant::now() + Duration::from_secs(30),
        };
        for 命令 in [
            "/kody status",
            "/kody findings",
            "/kody sync",
            "/kody review",
        ] {
            assert_eq!(
                服务.执行(命令, &上下文).await.unwrap_err(),
                Kody执行错误::权限拒绝
            );
        }
        assert!(服务.执行("/kody help", &上下文).await.is_ok());
        assert!(!标记.exists(), "访客命令启动了外部工具");
    }

    #[test]
    fn 截断状态展示提示历史不完整() {
        for 状态 in ["unknown", "running-or-queued"] {
            let 显示 =
                显示状态(&json!({"status":状态,"coverage":状态,"historyTruncated":true}));
            assert!(显示.contains("审查历史已截断"));
            assert!(显示.contains(状态));
        }
        let 完整 = 显示状态(&json!({"status":"current","historyTruncated":false}));
        assert!(!完整.contains("审查历史已截断"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn 截断历史逐步扩展并有界失败() {
        use std::os::unix::fs::PermissionsExt;
        struct 临时目录(PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 目录路径 = std::env::temp_dir().join(format!(
            "kody-history-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&目录路径).unwrap();
        let 目录 = 临时目录(目录路径);
        let 程序 = 目录.0.join("kodus");
        std::fs::write(&程序, r##"#!/bin/sh
printf '%s\n' "$7" >> limits
if [ -f pending-truncated ]; then
  printf '{"runs":[{"automationExecution":{"status":"pending"}}],"truncated":true}\n'
elif [ -f empty-truncated ]; then
  printf '{"runs":[],"truncated":true}\n'
elif [ -f 强制审查历史始终截断 ]; then
  printf '{"runs":[{"reviewedCommitSha":"head","automationExecution":{"status":"in_progress"}}],"truncated":true}\n'
elif [ "$7" = 20 ]; then
  printf '{"runs":[],"truncated":true}\n'
else
  printf '{"runs":[{"reviewedCommitSha":"head","automationExecution":{"status":"success"},"codeReviewTimeline":[{"stageName":"AgentReviewStage","status":"success"}]}],"truncated":false}\n'
fi
"##).unwrap();
        std::fs::set_permissions(&程序, std::fs::Permissions::from_mode(0o700)).unwrap();
        let 服务 = Kody服务::使用程序(程序.clone(), 程序.clone(), 程序);
        let 上下文 = Kody运行上下文 {
            工作树: 目录.0.clone(),
            配置指纹: String::new(),
            范围指纹: String::new(),
            调用者: Kody调用者::宿主,
            审查写入启动截止时间: None,
            截止时间: Instant::now() + Duration::from_secs(30),
        };
        let 定位 = 定位结果 {
            仓库: 仓库身份::解析("example/repo").unwrap(),
            分支: String::new(),
            本地头提交: "head".into(),
            拉取请求: 拉取请求快照 {
                编号: 108,
                头提交: "head".into(),
                基础提交: "base".into(),
                来源仓库: None,
                来源链接: String::new(),
                草稿: false,
                状态: "OPEN".into(),
            },
        };
        let 历史 = 服务.审查历史(&定位, &上下文).await.unwrap();
        assert!(可复用覆盖(&历史, "head").unwrap().is_some());
        assert_eq!(
            std::fs::read_to_string(目录.0.join("limits")).unwrap(),
            "20\n40\n"
        );
        let 复核 = 服务
            .按初始条数上限读取审查历史(&定位, &上下文, 40)
            .await
            .unwrap();
        assert_eq!(复核, 历史);
        assert_eq!(
            std::fs::read_to_string(目录.0.join("limits")).unwrap(),
            "20\n40\n40\n"
        );
        std::fs::write(目录.0.join("强制审查历史始终截断"), "").unwrap();
        let (历史, 截断) = 服务
            .读取审查历史从(&定位, &上下文, 审查历史初始上限, true)
            .await
            .unwrap();
        assert!(截断);
        assert_eq!(活动审查(&历史).unwrap()["status"], "in_progress");
        assert_eq!(状态历史覆盖(&历史, "head", true).0, "running-or-queued");
        assert_eq!(
            std::fs::read_to_string(目录.0.join("limits")).unwrap(),
            "20\n40\n40\n20\n"
        );
        assert!(
            显示状态(&json!({"status":"running-or-queued", "historyTruncated":true}))
                .contains("审查历史已截断")
        );
        let 成功 = vec![json!({"status":"success", "reviewedCommitSha":"head"})];
        assert_eq!(状态历史覆盖(&成功, "head", true).0, "unknown");
        assert_eq!(状态历史覆盖(&成功, "head", false).0, "current");
        let 写入历史 = 服务.审查历史(&定位, &上下文).await.unwrap();
        assert_eq!(活动审查(&写入历史).unwrap()["status"], "in_progress");
        std::fs::write(目录.0.join("pending-truncated"), "").unwrap();
        let 排队历史 = 服务.审查历史(&定位, &上下文).await.unwrap();
        assert_eq!(活动审查(&排队历史).unwrap()["status"], "pending");
        assert_eq!(
            std::fs::read_to_string(目录.0.join("limits")).unwrap(),
            "20\n40\n40\n20\n20\n20\n"
        );
        std::fs::remove_file(目录.0.join("pending-truncated")).unwrap();
        std::fs::write(目录.0.join("empty-truncated"), "").unwrap();
        std::fs::write(目录.0.join("limits"), "").unwrap();
        assert_eq!(
            服务.审查历史(&定位, &上下文).await.unwrap_err(),
            Kody执行错误::输出无效("Kody 审查历史可能被截断，未触发审查")
        );
        assert_eq!(
            std::fs::read_to_string(目录.0.join("limits")).unwrap(),
            "20\n40\n80\n100\n"
        );
        let (历史, 截断) = 服务.读取审查历史从(&定位, &上下文, 20, true).await.unwrap();
        assert!(截断);
        assert_eq!(状态历史覆盖(&历史, "head", 截断).0, "unknown");
    }

    #[test]
    fn 超大单页省略正文并保留链接和空结果协议() {
        let 空 = json!({"findings":[],"count":0,"page":1,"nextPage":null});
        assert_eq!(意见分页结果(&空, 1, 0).unwrap()["findings"], json!([]));
        let 大 = json!({"findings":[{"id":"one","url":"https://example.com/one","body":"x".repeat(意见响应字节上限)}],"count":1,"page":1,"nextPage":null});
        let 页 = 意见分页结果(&大, 1, 0).unwrap();
        assert_eq!(页["findings"][0]["bodyOmitted"], true);
        assert_eq!(页["findings"][0]["url"], "https://example.com/one");
        assert!(页["findings"][0].get("body").is_none());
        assert!(显示意见(&页).contains("已省略"));
        let 无链接 = json!({"findings":[{"id":"two","body":"x".repeat(意见响应字节上限),"severity":"high","path":"a.rs"}],"count":1,"nextPage":null});
        let 页 = 意见分页结果(&无链接, 1, 0).unwrap();
        assert_eq!(页["findings"][0]["severity"], "high");
        assert_eq!(页["findings"][0]["path"], "a.rs");
        assert!(显示意见(&页).contains("没有可用原始链接"));
    }

    #[test]
    fn 多页意见快照超限与缓存暂满分别提示() {
        let mut 快照 = json!({"findings": [
            {"id":"first", "body": "a".repeat(8 * 1024 * 1024)},
            {"id":"second", "body": ""}
        ], "count":2, "nextPage":"/kody findings --page 2 --snapshot a"});
        let 基础字节 = serde_json::to_vec(&快照).unwrap().len();
        快照["findings"][1]["body"] = json!("b".repeat(意见快照字节上限 - 基础字节));
        let 上限字节 = serde_json::to_vec(&快照).unwrap().len();
        assert_eq!(上限字节, 意见快照字节上限);
        assert!(意见分页结果(&快照, 1, 0).unwrap()["nextPage"].is_string());
        assert!(检查意见快照容量(上限字节, 0, 0).is_ok());
        let 暂满 = 检查意见快照容量(上限字节, 1, 1).unwrap_err().to_string();
        assert!(暂满.contains("容量已满"));
        assert!(暂满.contains("稍后重新查询"));
        快照["findings"][1]["body"] = json!("b".repeat(意见快照字节上限 - 基础字节 + 1));
        let 超限字节 = serde_json::to_vec(&快照).unwrap().len();
        assert_eq!(超限字节, 意见快照字节上限 + 1);
        for (数量, 已用字节) in [(0, 0), (意见快照数量上限, 意见快照字节上限)]
        {
            let 超限 = 检查意见快照容量(超限字节, 数量, 已用字节)
                .unwrap_err()
                .to_string();
            assert!(超限.contains("单份意见快照超过 16 MiB 上限"));
            assert!(超限.contains("缩小筛选范围"));
            assert!(!超限.contains("稍后重新查询"));
        }
    }

    #[test]
    fn 有界计量正确处理转义和边界() {
        let 项 = json!({"body":"中文\n\"\\", "id":"x"});
        let 长度 = serde_json::to_vec(&项).unwrap().len();
        assert_eq!(计量条目字节(&项, 长度).unwrap(), Some(长度));
        assert_eq!(计量条目字节(&项, 长度 - 1).unwrap(), None);
        assert_eq!(计量条目字节(&项, 0).unwrap(), None);
    }

    #[test]
    fn 末条意见在实际字节边界内保留正文() {
        let mut 快照 = json!({"findings":[{"id":"first"},{"id":"last","body":"","url":"https://example.com/last"}],"count":2,"nextPage":"/kody findings --page 2 --snapshot a"});
        let 空页 = 意见分页结果(&快照, 2, 1).unwrap();
        let 基础 = serde_json::to_vec(&空页).unwrap().len()
            + serde_json::to_vec(&显示意见(&空页)).unwrap().len();
        快照["findings"][1]["body"] = json!("x".repeat(意见响应字节上限 - 基础));
        let 页 = 意见分页结果(&快照, 2, 1).unwrap();
        assert!(页["findings"][0]["body"].is_string());
        assert!(页["findings"][0].get("bodyOmitted").is_none());
        assert_eq!(
            serde_json::to_vec(&页).unwrap().len()
                + serde_json::to_vec(&显示意见(&页)).unwrap().len(),
            意见响应字节上限
        );
        快照["findings"][1]["body"] = json!("x".repeat(意见响应字节上限 - 基础 + 1));
        assert_eq!(
            意见分页结果(&快照, 2, 1).unwrap()["findings"][0]["bodyOmitted"],
            true
        );
    }

    #[test]
    fn 字节限制按实际偏移分页且不丢意见() {
        let 大 = "x".repeat(意见响应字节上限 / 2 + 100);
        let 超大 = "y".repeat(意见响应字节上限);
        let 快照 = json!({"findings":[
            {"id":"1","body":大,"url":"https://example.com/1"},
            {"id":"2","body":大,"url":"https://example.com/2"},
            {"id":"3","body":超大,"url":"https://example.com/3","severity":"high"},
            {"id":"4","body":"last","url":"https://example.com/4"}],
            "count":4,"nextPage":"/kody findings --page 2 --snapshot a"});
        let mut 偏移 = 0;
        let mut 标识 = Vec::new();
        for 页码 in 1..=4 {
            let 页 = 意见分页结果(&快照, 页码, 偏移).unwrap();
            assert_eq!(页["count"], 4);
            assert_eq!(页["offset"], 偏移);
            for 项 in 页["findings"].as_array().unwrap() {
                标识.push(项["id"].as_str().unwrap().to_owned());
                if 项["id"] == "3" {
                    assert_eq!(项["bodyOmitted"], true);
                    assert_eq!(项["severity"], "high");
                    assert_eq!(项["url"], "https://example.com/3");
                    assert!(项.get("body").is_none());
                }
            }
            if let Some(下一偏移) = 页["nextOffset"].as_u64() {
                assert!(
                    页["nextPage"]
                        .as_str()
                        .unwrap()
                        .contains(&format!("--offset {下一偏移}"))
                );
                偏移 = 下一偏移 as usize;
            } else {
                break;
            }
        }
        assert_eq!(标识, ["1", "2", "3", "4"]);
    }

    #[tokio::test]
    async fn 意见查询和未确认发送不会消费后续查询() {
        struct 临时目录守卫(std::path::PathBuf);
        impl Drop for 临时目录守卫 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 编号 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let 临时路径 = std::env::temp_dir().join(format!(
            "twinny-kody-findings-{}-{编号}",
            std::process::id()
        ));
        std::fs::create_dir(&临时路径).unwrap();
        let 临时目录 = 临时目录守卫(临时路径);
        let 源码 = 临时目录.0.join("意见查询替身.rs");
        let 程序 = 临时目录.0.join(if cfg!(windows) {
            "fixture.exe"
        } else {
            "fixture"
        });
        std::fs::write(&源码, r####"
use std::env;
use std::io::Write;
macro_rules! println {
    ($($arg:tt)*) => {{
        let 参数: Vec<String> = env::args().collect();
        let 是续页 = 参数.iter().any(|值| 值 == "threadId=thread");
        let 是线程 = 参数.iter().any(|值| 值.contains("reviewThreads(first"));
        let 是末次快照 = 参数.iter().any(|值| 值.contains("query ReviewSnapshot("));
        let 路径存在 = |名称| std::path::Path::new(名称).exists();
        let 已变化 = std::path::Path::new("change-on-read").exists()
            || (std::path::Path::new("aba-thread").exists() && 是线程)
            || (std::path::Path::new("aba-reply").exists() && 是续页)
            || (是末次快照 && 路径存在("new-head"));
        let 头提交 = if 已变化 { "new-head" } else { "head" };
        let 来源 = if (是续页 && 路径存在("来源变化")) || (是末次快照 && 路径存在("末次来源变化")) { "other/repo" } else { "example/repo" };
        let 快照 = format!(r#""number":108,"headRefOid":"{}","baseRefOid":"base","headRepository":{{"nameWithOwner":"{}"}},"url":"https://github.com/example/repo/pull/108","isDraft":false,"state":"OPEN","#, 头提交, 来源);
        let 值 = format!($($arg)*).replace("\"pullRequest\":{", &format!("\"pullRequest\":{{{快照}"))
            .replace("\"node\":{", &format!("\"node\":{{\"pullRequest\":{{{}}},", 快照.trim_end_matches(',')));
        std::println!("{}", 值);
        if 是续页 && std::path::Path::new("末页后切换").exists() { std::fs::write("new-head", "").unwrap(); }
    }};
}
fn main() {
    let args: Vec<String> = env::args().collect();
    if args.iter().any(|x| x == "graphql") {
        let mut 日志 = std::fs::OpenOptions::new().create(true).append(true).open("calls").unwrap();
        let 查询 = args.iter().find(|x| x.starts_with("query=")).unwrap();
        writeln!(日志, "graphql:{}:{}", args.iter().any(|x| x == "threadId=thread"), 查询.contains("headRefOid baseRefOid headRepository")).unwrap();
    } else if args.iter().any(|x| x == "view") {
        let mut 日志 = std::fs::OpenOptions::new().create(true).append(true).open("calls").unwrap();
        writeln!(日志, "view").unwrap();
    }
    if args.iter().any(|x| x == "graphql") {
        if std::path::Path::new("change-on-read").exists() { std::fs::write("new-head", "").unwrap(); }
        if std::path::Path::new("意见查询不可用").exists() { std::process::exit(1); }
        if args.iter().any(|值| 值.contains("query ReviewSnapshot(")) {
            println!("{}", r#"{"data":{"repository":{"pullRequest":{"__typename":"PullRequest"}}}}"#);
            return;
        }
        if std::path::Path::new("bad-root").exists() {
            println!("{}", r#"{"data":{"repository":{"pullRequest":{"comments":{"nodes":[]}}}}}"#);
            return;
        }
        if std::path::Path::new("bad-thread").exists() {
            println!("{}", r#"{"data":{"repository":{"pullRequest":{"comments":{"nodes":[],"pageInfo":{"hasNextPage":false}},"reviews":{"nodes":[],"pageInfo":{"hasNextPage":false}},"reviewThreads":{"nodes":[{"id":"thread","comments":{"nodes":[]}}],"pageInfo":{"hasNextPage":false}}}}}}"#);
            return;
        }
        if std::path::Path::new("thread-pages").exists() {
            if args.iter().any(|x| x == "threadId=thread") {
                if std::path::Path::new("bad-next").exists() {
                    println!("{}", r#"{"data":{"node":{"comments":{"nodes":[]}}}}"#);
                } else {
                    println!("{}", r#"{"data":{"node":{"comments":{"nodes":[{"id":"second","body":"second"}],"pageInfo":{"hasNextPage":false}}}}}"#);
                }
            } else {
                println!("{}", r#"{"data":{"repository":{"pullRequest":{"comments":{"nodes":[],"pageInfo":{"hasNextPage":false}},"reviews":{"nodes":[],"pageInfo":{"hasNextPage":false}},"reviewThreads":{"nodes":[{"id":"thread","comments":{"nodes":[{"id":"first","body":"first"}],"pageInfo":{"hasNextPage":true,"endCursor":"next"}}}],"pageInfo":{"hasNextPage":false}}}}}}"#);
            }
            return;
        }
        let 意见正文 = if std::path::Path::new("意见正文已变化").exists() { "changed" } else { "issue" };
        let nodes = (0..45).map(|i| format!(r#"{{"id":"comment{}","body":"{}","url":"https://example.com/{}"}}"#, i, 意见正文, i)).collect::<Vec<_>>().join(",");
        println!(r#"{{"data":{{"repository":{{"pullRequest":{{"comments":{{"nodes":[{}],"pageInfo":{{"hasNextPage":false}}}},"reviews":{{"nodes":[],"pageInfo":{{"hasNextPage":false}}}},"reviewThreads":{{"nodes":[],"pageInfo":{{"hasNextPage":false}}}}}}}}}}}}"#, nodes);
    } else if args.iter().any(|x| x == "reviews") {
        if std::path::Path::new("change-on-read").exists() { std::fs::write("new-head", "").unwrap(); }
        println!(r#"{{"runs":[{{"reviewedCommitSha":"head","automationExecution":{{"status":"success"}},"codeReviewTimeline":[{{"stageName":"AgentReviewStage","status":"success"}}]}}],"truncated":false}}"#);
    } else if args.iter().any(|x| x == "view") {
        let head = if std::path::Path::new("new-head").exists() { "new-head" } else { "head" };
        let 来源 = if std::path::Path::new("旧版gh").exists() { "" } else { "example/repo" };
        println!(r#"{{"number":108,"headRefOid":"{}","baseRefOid":"base","headRepository":{{"nameWithOwner":"{}"}},"url":"https://github.com/example/repo/pull/108","isDraft":false,"state":"OPEN"}}"#, head, 来源);
    } else { println!("fixture"); }
}
"####).unwrap();
        let 编译 = std::process::Command::new("rustc")
            .arg("--crate-name")
            .arg("kody_findings_fixture")
            .arg(&源码)
            .arg("-o")
            .arg(&程序)
            .output()
            .unwrap();
        assert!(
            编译.status.success(),
            "{}",
            String::from_utf8_lossy(&编译.stderr)
        );
        let 服务 = Kody服务::使用程序(程序.clone(), 程序.clone(), 程序.clone());
        let 上下文 = || Kody运行上下文 {
            工作树: 临时目录.0.clone(),
            配置指纹: String::new(),
            范围指纹: String::new(),
            调用者: Kody调用者::宿主,
            审查写入启动截止时间: None,
            截止时间: Instant::now() + std::time::Duration::from_secs(60),
        };
        let 命令 = "/kody findings --repo example/repo --pr 108 --new";
        for 查询 in [
            "/kody status --repo example/repo --pr 108",
            "/kody sync --repo example/repo --pr 108",
        ] {
            std::fs::write(临时目录.0.join("change-on-read"), "").unwrap();
            assert_eq!(
                服务.执行(查询, &上下文()).await.unwrap_err(),
                Kody执行错误::拉取请求状态已变化
            );
            std::fs::remove_file(临时目录.0.join("change-on-read")).unwrap();
            std::fs::remove_file(临时目录.0.join("new-head")).unwrap();
        }
        for 场景 in ["bad-root", "bad-thread"] {
            let 标记 = 临时目录.0.join(场景);
            std::fs::write(&标记, "").unwrap();
            assert_eq!(
                服务
                    .执行("/kody sync --repo example/repo --pr 108", &上下文())
                    .await
                    .unwrap_err(),
                Kody执行错误::输出无效("GitHub GraphQL 分页状态")
            );
            std::fs::remove_file(标记).unwrap();
        }
        let 分页标记 = 临时目录.0.join("thread-pages");
        std::fs::write(&分页标记, "").unwrap();
        let 旧版标记 = 临时目录.0.join("旧版gh");
        std::fs::write(&旧版标记, "").unwrap();
        for 查询 in [
            "/kody sync --repo example/repo --pr 108",
            "/kody findings --repo example/repo --pr 108",
        ] {
            let 结果 = Box::pin(服务.执行(查询, &上下文())).await.unwrap();
            assert!(结果.is_object());
            assert_eq!(结果["pullRequest"]["headRepository"], "example/repo");
        }
        let 末次来源变化 = 临时目录.0.join("末次来源变化");
        std::fs::write(&末次来源变化, "").unwrap();
        for 查询 in [
            "/kody sync --repo example/repo --pr 108",
            "/kody findings --repo example/repo --pr 108",
        ] {
            assert_eq!(
                Box::pin(服务.执行(查询, &上下文())).await.unwrap_err(),
                Kody执行错误::拉取请求状态已变化
            );
        }
        std::fs::remove_file(末次来源变化).unwrap();
        let 来源变化 = 临时目录.0.join("来源变化");
        std::fs::write(&来源变化, "").unwrap();
        assert_eq!(
            Box::pin(服务.执行("/kody sync --repo example/repo --pr 108", &上下文()))
                .await
                .unwrap_err(),
            Kody执行错误::拉取请求状态已变化
        );
        std::fs::remove_file(来源变化).unwrap();
        std::fs::remove_file(旧版标记).unwrap();
        std::fs::write(临时目录.0.join("calls"), "").unwrap();
        let 同步 = 服务
            .执行("/kody sync --repo example/repo --pr 108", &上下文())
            .await
            .unwrap();
        assert_eq!(同步["paginationComplete"], true);
        assert_eq!(同步["threads"][0]["comments"]["nodes"][0]["id"], "first");
        assert_eq!(同步["threads"][0]["comments"]["nodes"][1]["id"], "second");
        let 调用 = std::fs::read_to_string(临时目录.0.join("calls")).unwrap();
        assert_eq!(调用.lines().filter(|行| *行 == "view").count(), 1);
        assert_eq!(
            调用
                .lines()
                .filter(|行| *行 == "graphql:false:true")
                .count(),
            4
        );
        assert_eq!(
            调用.lines().filter(|行| *行 == "graphql:true:true").count(),
            1
        );
        let 续页异常 = 临时目录.0.join("bad-next");
        std::fs::write(&续页异常, "").unwrap();
        assert_eq!(
            服务
                .执行("/kody sync --repo example/repo --pr 108", &上下文())
                .await
                .unwrap_err(),
            Kody执行错误::输出无效("GitHub GraphQL 分页状态")
        );
        std::fs::remove_file(续页异常).unwrap();
        for 场景 in ["aba-thread", "aba-reply", "末页后切换"] {
            let 标记 = 临时目录.0.join(场景);
            std::fs::write(&标记, "").unwrap();
            for 查询 in [
                "/kody sync --repo example/repo --pr 108",
                "/kody findings --repo example/repo --pr 108 --new",
            ] {
                assert_eq!(
                    服务.执行(查询, &上下文()).await.unwrap_err(),
                    Kody执行错误::拉取请求状态已变化
                );
                if 场景 == "末页后切换" {
                    std::fs::remove_file(临时目录.0.join("new-head")).unwrap();
                }
            }
            std::fs::remove_file(标记).unwrap();
        }
        std::fs::remove_file(分页标记).unwrap();
        let 首次 = 服务.执行(命令, &上下文()).await.unwrap();
        let 创建时间 = 服务.意见快照.lock().unwrap()[0].创建时间;
        {
            let mut 缓存 = 服务.意见快照.lock().unwrap();
            缓存[0].有效截止 = Instant::now() + Duration::from_secs(5 * 60);
        }
        let 并发上下文 = 上下文();
        let (并发一, 并发二) = tokio::join!(
            Box::pin(服务.执行(命令, &并发上下文)),
            Box::pin(服务.执行(命令, &并发上下文))
        );
        assert_eq!(并发一.unwrap()["snapshot"], 首次["snapshot"]);
        assert_eq!(并发二.unwrap()["snapshot"], 首次["snapshot"]);
        assert_eq!(服务.意见快照.lock().unwrap().len(), 1);
        assert_eq!(
            服务
                .执行(&format!("{命令} --page 1"), &上下文())
                .await
                .unwrap()["snapshot"],
            首次["snapshot"]
        );
        assert_eq!(服务.意见快照.lock().unwrap()[0].创建时间, 创建时间);
        assert!(
            服务.意见快照.lock().unwrap()[0].有效截止
                > Instant::now() + Duration::from_secs(9 * 60)
        );
        {
            let mut 缓存 = 服务.意见快照.lock().unwrap();
            缓存[0].创建时间 = Instant::now() - 意见快照绝对寿命 + Duration::from_secs(5 * 60);
            let 原项 = 缓存[0].clone();
            for 序号 in 1..意见快照数量上限 {
                let mut 其他项 = 原项.clone();
                其他项.范围指纹 = format!("other-{序号}");
                其他项.结果 = Arc::new((*原项.结果).clone());
                缓存.push(其他项);
            }
        }
        let 更新上下文 = 上下文();
        let (更新一, 更新二) = tokio::join!(
            Box::pin(服务.执行(命令, &更新上下文)),
            Box::pin(服务.执行(命令, &更新上下文))
        );
        let 更新快照 = 更新一.unwrap();
        assert_eq!(更新二.unwrap()["snapshot"], 更新快照["snapshot"]);
        assert_ne!(更新快照["snapshot"], 首次["snapshot"]);
        {
            let 缓存 = 服务.意见快照.lock().unwrap();
            assert_eq!(缓存.len(), 意见快照数量上限 + 1);
            assert!(Arc::ptr_eq(&缓存[0].结果, &缓存.last().unwrap().结果));
        }
        let 新第二页 = 服务
            .执行(更新快照["nextPage"].as_str().unwrap(), &上下文())
            .await
            .unwrap();
        assert_eq!(新第二页["snapshot"], 更新快照["snapshot"]);
        assert!(
            新第二页["nextPage"]
                .as_str()
                .unwrap()
                .ends_with(更新快照["snapshot"].as_str().unwrap())
        );
        assert_eq!(
            服务
                .执行(新第二页["nextPage"].as_str().unwrap(), &上下文())
                .await
                .unwrap()["snapshot"],
            更新快照["snapshot"]
        );
        let mut 隔离上下文 = 上下文();
        隔离上下文.范围指纹 = "other-1".into();
        assert!(
            服务
                .执行(更新快照["nextPage"].as_str().unwrap(), &隔离上下文)
                .await
                .is_err()
        );
        std::fs::write(临时目录.0.join("意见正文已变化"), "").unwrap();
        assert!(
            服务
                .执行(命令, &上下文())
                .await
                .unwrap_err()
                .to_string()
                .contains("容量已满")
        );
        std::fs::remove_file(临时目录.0.join("意见正文已变化")).unwrap();
        {
            let mut 缓存 = 服务.意见快照.lock().unwrap();
            缓存.retain(|项| 项.范围指纹.is_empty());
            assert_eq!(缓存.len(), 2);
            assert!(Arc::ptr_eq(&缓存[0].结果, &缓存[1].结果));
            for 项 in 缓存.iter_mut() {
                项.字节 = 意见快照字节上限 / 2;
            }
        }
        let 独立快照 = 服务.执行(命令, &隔离上下文).await.unwrap();
        assert_ne!(独立快照["snapshot"], 更新快照["snapshot"]);
        for 快照 in [&首次, &更新快照] {
            assert!(
                服务
                    .执行(快照["nextPage"].as_str().unwrap(), &上下文())
                    .await
                    .is_ok()
            );
        }
        {
            let mut 缓存 = 服务.意见快照.lock().unwrap();
            缓存.retain(|项| 项.范围指纹.is_empty());
            for 项 in 缓存.iter_mut() {
                项.字节 = 意见快照字节上限;
            }
        }
        assert!(
            服务
                .执行(命令, &隔离上下文)
                .await
                .unwrap_err()
                .to_string()
                .contains("容量已满")
        );
        assert!(
            服务
                .执行(首次["nextPage"].as_str().unwrap(), &上下文())
                .await
                .is_ok()
        );
        {
            let mut 缓存 = 服务.意见快照.lock().unwrap();
            缓存[0].创建时间 = Instant::now() - 意见快照绝对寿命;
        }
        assert!(
            服务
                .执行(首次["nextPage"].as_str().unwrap(), &上下文())
                .await
                .is_err()
        );
        assert!(
            服务
                .执行(更新快照["nextPage"].as_str().unwrap(), &上下文())
                .await
                .is_ok()
        );
        {
            let mut 缓存 = 服务.意见快照.lock().unwrap();
            缓存.clear();
        }
        let 首次 = 服务.执行(命令, &上下文()).await.unwrap();
        {
            let mut 缓存 = 服务.意见快照.lock().unwrap();
            缓存[0].创建时间 = 创建时间;
        }
        assert_eq!(首次["count"], 45);
        assert_eq!(首次["findings"].as_array().unwrap().len(), 20);
        assert_eq!(首次["deliveryStatus"], "unknown");
        assert!(
            首次["findings"]
                .as_array()
                .unwrap()
                .iter()
                .all(|项| 项["new"].is_null())
        );
        let 展示 = 显示意见(&首次);
        assert!(展示.contains("https://example.com/19"));
        assert!(!展示.contains("https://example.com/20"));
        let 下一页 = 首次["nextPage"].as_str().unwrap();
        assert!(下一页.contains("--new --page 2 --offset 20 --snapshot "));
        let 第二页 = 服务.执行(下一页, &上下文()).await.unwrap();
        let 兼容旧命令 = 下一页.replace(" --offset 20", "");
        assert_eq!(
            服务.执行(&兼容旧命令, &上下文()).await.unwrap()["findings"],
            第二页["findings"]
        );
        assert!(显示意见(&第二页).contains("https://example.com/20"));
        assert!(!显示意见(&第二页).contains("https://example.com/19"));
        assert_eq!(第二页["count"], 45);
        assert_eq!(第二页["page"], 2);
        assert_eq!(第二页["findings"].as_array().unwrap().len(), 20);
        assert_eq!(第二页["findings"][0]["body"], "issue");
        assert_eq!(第二页["findings"][0]["id"], "root-comment:comment20");
        assert_eq!(第二页["repository"], 首次["repository"]);
        assert_eq!(第二页["pullRequest"], 首次["pullRequest"]);
        assert_eq!(第二页["headSha"], 首次["headSha"]);
        assert_eq!(第二页["snapshot"], 首次["snapshot"]);
        assert_eq!(第二页["deliveryStatus"], 首次["deliveryStatus"]);
        assert_eq!(第二页["paginationComplete"], 首次["paginationComplete"]);
        let 第三页 = 服务
            .执行(第二页["nextPage"].as_str().unwrap(), &上下文())
            .await
            .unwrap();
        assert_eq!(第三页["count"], 45);
        assert_eq!(第三页["page"], 3);
        assert_eq!(第三页["findings"].as_array().unwrap().len(), 5);
        assert_eq!(第三页["findings"][0]["id"], "root-comment:comment40");
        assert!(显示意见(&第三页).contains("https://example.com/44"));
        assert!(第三页["nextPage"].is_null());
        let 筛选首次 = 服务
            .执行(
                "/kody findings --repo example/repo --pr 108 --new --severity unknown",
                &上下文(),
            )
            .await
            .unwrap();
        let 筛选续页 = 筛选首次["nextPage"].as_str().unwrap();
        assert!(筛选续页.contains("--new --severity unknown --page 2"));
        assert!(
            显示意见(&服务.执行(筛选续页, &上下文()).await.unwrap())
                .contains("https://example.com/20")
        );
        assert!(
            服务
                .执行(&筛选续页.replace(" --new", ""), &上下文())
                .await
                .unwrap_err()
                .to_string()
                .contains("不匹配")
        );
        let 越界 = 下一页.replace("--page 2", "--page 4");
        assert!(服务.执行(&越界, &上下文()).await.is_err());
        assert!(
            服务
                .执行(&下一页.replace("--offset 20", "--offset 21"), &上下文())
                .await
                .is_err()
        );
        // No delivery receipt is provided after the first query.
        let 再次 = 服务.执行(命令, &上下文()).await.unwrap();
        assert_eq!(再次["snapshot"], 首次["snapshot"]);
        assert_eq!(再次["findings"], 首次["findings"]);
        assert_eq!(再次["count"], 45);
        assert_eq!(再次["deliveryStatus"], "unknown");
        std::fs::write(临时目录.0.join("意见正文已变化"), "").unwrap();
        std::fs::write(临时目录.0.join("意见查询不可用"), "").unwrap();
        let 旧页 = 服务.执行(下一页, &上下文()).await.unwrap();
        assert_eq!(旧页["findings"][0]["body"], "issue");
        std::fs::remove_file(临时目录.0.join("意见查询不可用")).unwrap();
        assert_eq!(
            服务.执行(命令, &上下文()).await.unwrap()["findings"][0]["body"],
            "changed"
        );
        let mut 其他上下文 = 上下文();
        其他上下文.工作树 = 临时目录.0.join("other");
        assert!(服务.执行(下一页, &其他上下文).await.is_err());
        其他上下文 = 上下文();
        其他上下文.配置指纹 = "other".into();
        assert!(服务.执行(下一页, &其他上下文).await.is_err());
        其他上下文 = 上下文();
        其他上下文.范围指纹 = "other".into();
        assert!(服务.执行(下一页, &其他上下文).await.is_err());
        assert!(
            服务
                .执行(&下一页.replace("--pr 108", "--pr 109"), &上下文())
                .await
                .is_err()
        );
        assert!(
            Kody服务::使用程序(程序.clone(), 程序.clone(), 程序.clone())
                .执行(下一页, &上下文())
                .await
                .is_err()
        );
        {
            let mut 缓存 = 服务.意见快照.lock().unwrap();
            let 项 = 缓存[0].clone();
            while 缓存.len() < 意见快照数量上限 {
                let mut 其他项 = 项.clone();
                其他项.结果 = Arc::new((*项.结果).clone());
                缓存.push(其他项);
            }
        }
        assert!(
            服务
                .执行(命令, &其他上下文)
                .await
                .unwrap_err()
                .to_string()
                .contains("容量已满")
        );
        assert_eq!(
            服务.执行(下一页, &上下文()).await.unwrap()["findings"][0]["body"],
            "issue"
        );
        {
            let mut 缓存 = 服务.意见快照.lock().unwrap();
            缓存.truncate(1);
            缓存[0].字节 = 意见快照字节上限;
        }
        assert!(
            服务
                .执行(命令, &其他上下文)
                .await
                .unwrap_err()
                .to_string()
                .contains("容量已满")
        );
        {
            let mut 缓存 = 服务.意见快照.lock().unwrap();
            let 项 = 缓存
                .iter_mut()
                .find(|项| Some(项.标识.as_str()) == 首次["snapshot"].as_str())
                .unwrap();
            项.有效截止 = Instant::now();
        }
        assert!(
            服务
                .执行(下一页, &上下文())
                .await
                .unwrap_err()
                .to_string()
                .contains("已过期")
        );
    }

    #[test]
    fn 审查流程成功时区分跳过和未知阶段() {
        for 阶段 in [json!([]), json!([{"stageName":"AgentReviewStage"}])] {
            let 运行 =
                json!({"automationExecution":{"status":"success"},"codeReviewTimeline":阶段});
            let 状态 = 审查运行状态(&运行);
            let 历史 = vec![json!({"status":状态,"reviewedCommitSha":"head"})];
            assert!(可复用覆盖(&历史, "head").is_err());
            assert!(可复用覆盖(&历史, "new-head").unwrap().is_none());
        }
        let 跳过 = json!({"automationExecution":{"status":"success"},"codeReviewTimeline":[{"stageName":"AgentReviewStage","status":"skipped"}]});
        assert_eq!(审查运行状态(&跳过), "skipped");
        let 历史 = vec![json!({"status":审查运行状态(&跳过),"reviewedCommitSha":"head"})];
        assert!(可复用覆盖(&历史, "head").unwrap().is_none());
        assert_eq!(状态历史覆盖(&历史, "head", false).0, "unknown");
        let 混合 = json!({"automationExecution":{"status":"success"},"codeReviewTimeline":[{"stageName":"AgentReviewStage","status":"skipped"},{"stageName":"AgentReviewStage"}]});
        assert_eq!(审查运行状态(&混合), "unknown");
        let 完成 = json!({"automationExecution":{"status":"success"},"codeReviewTimeline":[{"stageName":"AgentReviewStage","status":"success"}]});
        assert_eq!(审查运行状态(&完成), "success");
        let 运行中 = json!({"automationExecution":{"status":"in_progress"}});
        assert_eq!(审查运行状态(&运行中), "in_progress");
        for 运行 in [
            json!({}),
            json!({"automationExecution":{"status":"skipped"}}),
            json!({"automationExecution":{"status":"future_status"}}),
        ] {
            let 历史 = vec![json!({"status":审查运行状态(&运行),"reviewedCommitSha":null})];
            assert!(可复用覆盖(&历史, "head").is_err());
        }
        let 暂停运行记录 = json!({"automationExecution":{"status":"skipped","errorMessage":"PR is paused due to multiple pushes in a short time window."}});
        assert_eq!(审查运行状态(&暂停运行记录), "paused_retryable");
        let 历史 = vec![json!({"status":审查运行状态(&暂停运行记录),"reviewedCommitSha":null})];
        assert!(可复用覆盖(&历史, "head").unwrap().is_none());
        let 已完成 = json!({"status":"success","reviewedCommitSha":"head"});
        let 状态未知记录 = json!({"status":"unknown","reviewedCommitSha":null});
        assert!(
            可复用覆盖(&[已完成.clone(), 状态未知记录.clone()], "head")
                .unwrap()
                .is_some()
        );
        assert!(可复用覆盖(&[状态未知记录, 已完成], "head").is_err());
        let 失败 = json!({"status":"failed","reviewedCommitSha":"head"});
        let 旧成功 = json!({"status":"success","reviewedCommitSha":"head"});
        assert!(可复用覆盖(&[失败, 旧成功], "head").unwrap().is_none());
    }

    #[test]
    fn 已完整读取的历史允许判断新提交未审查() {
        let 历史 =
            vec![json!({"status":"success","reviewedCommitSha":"older"}); 审查历史初始上限];
        assert!(可复用覆盖(&历史, "head").unwrap().is_none());
        let mut 含当前提交记录的历史 = 历史.clone();
        含当前提交记录的历史[0] = json!({"status":"success","reviewedCommitSha":"head"});
        assert!(可复用覆盖(&含当前提交记录的历史, "head").unwrap().is_some());
        含当前提交记录的历史[0] = json!({"status":"failed","reviewedCommitSha":"head"});
        assert!(可复用覆盖(&含当前提交记录的历史, "head").unwrap().is_none());
    }

    #[test]
    fn 识别常见远端并拒绝其他主机() {
        for 远端 in [
            "https://github.com/OrekiDawson/Twinny.git",
            "git@github.com:OrekiDawson/Twinny.git",
            "ssh://git@github.com/OrekiDawson/Twinny",
        ] {
            assert_eq!(解析远端仓库(远端).unwrap().全名(), "OrekiDawson/Twinny");
        }
        assert!(解析远端仓库("https://example.com/OrekiDawson/Twinny.git").is_none());
    }

    #[test]
    fn 只把成功且绑定当前提交的记录视为覆盖() {
        let 历史 = vec![
            json!({"status":"success","reviewedCommitSha":"old","url":"old"}),
            json!({"status":"in_progress","reviewedCommitSha":null}),
            json!({"status":"success","reviewedCommitSha":"current","url":"current"}),
        ];
        assert_eq!(
            可复用覆盖(&历史, "current")
                .unwrap()
                .and_then(|值| 值["url"].as_str().map(str::to_owned))
                .as_deref(),
            Some("current")
        );
        assert_eq!(
            活动审查(&历史)
                .and_then(|值| 值["status"].as_str().map(str::to_owned))
                .as_deref(),
            Some("in_progress")
        );
    }

    #[test]
    fn 命令显示由核心生成且不暴露外部评论正文() {
        let 命令::Kody(意见命令) = 解析斜杠命令("/kody findings --unresolved").unwrap();
        let 结果 = 添加显示文本(
            json!({
                "findings":[{
                    "severity":"high",
                    "status":"unresolved",
                    "path":"src/example.ts",
                    "line":42,
                    "url":"https://github.com/example/review",
                    "body":"外部评论正文不得进入展示"
                }],
                "count":1,
                "headSha":"0123456789abcdef0123456789abcdef01234567"
            }),
            &意见命令,
        );
        let 显示 = 结果["display"].as_str().unwrap();
        assert!(显示.contains("Kody 意见：1"));
        assert!(显示.contains(
            "开始同步时观察到的 PR HEAD：0123456789abcdef0123456789abcdef01234567；不代表每条意见所属提交或审查覆盖，同步期间远端提交可能已变化。"
        ));
        assert!(显示.contains("[high/unresolved] src/example.ts:42"));
        assert!(!显示.contains("外部评论正文不得进入展示"));
    }

    #[test]
    fn 意见展示明确说明投递状态未知() {
        let 显示 = 显示意见(&json!({
            "findings": [{"severity":"high", "status":"unresolved"}],
            "count": 1,
            "deliveryStatus": "unknown"
        }));
        assert!(显示.contains("投递状态未知"));
        assert!(显示.contains("--new"));
    }

    #[test]
    fn 帮助和工作台状态由核心统一渲染() {
        let 命令::Kody(帮助命令) = 解析斜杠命令("/kody help").unwrap();
        let 帮助结果 = 添加显示文本(
            json!({"command":命令协议值(&命令::Kody(帮助命令.clone()))}),
            &帮助命令,
        );
        let 帮助显示 = 帮助结果["display"].as_str().unwrap();
        assert!(帮助显示.contains("Rust Core"));
        assert!(帮助显示.contains("`/kody status`"));

        let 命令::Kody(状态命令) = 解析斜杠命令("/kody status").unwrap();
        let 状态结果 = 添加显示文本(
            json!({
                "repository":"OrekiDawson/Twinny",
                "branch":"main",
                "localHeadSha":"abc",
                "pullRequest":{"number":108,"headSha":"abc","state":"OPEN","url":"https://github.com/example/pr"},
                "coverage":"current",
                "capabilities":{"kodusCli":{"version":"0.4.22"},"review":{"incremental":true,"full":false}}
            }),
            &状态命令,
        );
        let 状态显示 = 状态结果["display"].as_str().unwrap();
        assert!(状态显示.contains("Kody 状态：unknown"));
        assert!(状态显示.contains("PR：#108 OPEN"));
        assert!(状态显示.contains("Kodus：可用 0.4.22"));
    }

    #[test]
    fn 状态覆盖区分旧提交失败和未知() {
        let 旧提交 = vec![json!({"status":"success","reviewedCommitSha":"old"})];
        assert_eq!(覆盖状态("head", &旧提交, None, None), "stale");
        let 当前失败 = vec![json!({"status":"partial_error","reviewedCommitSha":"head"})];
        assert_eq!(覆盖状态("head", &当前失败, None, None), "failed");
        assert_eq!(覆盖状态("head", &[], None, None), "unknown");
    }

    #[test]
    fn 协调繁忙的审查展示明确提示重试且不声称已有审查() {
        let 显示 = 显示审查(&json!({
            "status": "coordination_busy",
            "coverage": "unknown",
            "submitted": false,
        }));
        assert!(显示.contains("审查触发预留未解除，请核验远端审查状态"));
        assert!(显示.contains("已发送：否"));
        assert!(!显示.contains("已有审查"));
    }

    #[test]
    fn 审查触发预留跨调用原子占位并在失败时释放() {
        let 仓库 = 仓库身份::解析("OrekiDawson/Twinny").unwrap();
        let 编号 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64;
        let 根 = std::env::temp_dir().join(format!("Kody服务-锁测试-{编号}"));
        let 锁 = 获取审查触发锁于根(&仓库, 编号, &根).unwrap();
        assert!(锁.is_some());
        assert!(获取审查触发锁于根(&仓库, 编号, &根).unwrap().is_none());
        drop(锁);
        assert!(获取审查触发锁于根(&仓库, 编号, &根).unwrap().is_some());
        let _ = std::fs::remove_dir_all(根);
    }

    #[test]
    fn 占有者运行期间占位目录丢失也不能并发重新获取() {
        let 仓库 = 仓库身份::解析("OrekiDawson/Twinny").unwrap();
        let 编号 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64;
        let 根 = std::env::temp_dir().join(format!("Kody服务-并发锁测试-{编号}"));
        let 锁 = 获取审查触发锁于根(&仓库, 编号, &根).unwrap().unwrap();
        std::fs::remove_dir(&锁.路径).unwrap();
        std::thread::scope(|范围| {
            let 线程: Vec<_> = (0..8)
                .map(|_| 范围.spawn(|| 获取审查触发锁于根(&仓库, 编号, &根).unwrap().is_none()))
                .collect();
            for 线程句柄 in 线程 {
                assert!(线程句柄.join().unwrap());
            }
        });
        drop(锁);
        let 新锁 = 获取审查触发锁于根(&仓库, 编号, &根).unwrap();
        assert!(新锁.is_some());
        drop(新锁);
        std::fs::remove_dir_all(根).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn 拥有者释放后句柄副本不能延长锁的生命周期() {
        let 仓库 = 仓库身份::解析("OrekiDawson/Twinny").unwrap();
        let 编号 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let 根 = std::env::temp_dir().join(format!("Kody服务-锁副本测试-{编号}"));
        let 锁 = 获取审查触发锁于根(&仓库, 108, &根).unwrap().unwrap();
        let 副本 = 锁._拥有锁.try_clone().unwrap();
        assert!(获取审查触发锁于根(&仓库, 108, &根).unwrap().is_none());
        drop(锁);
        let 新锁 = 获取审查触发锁于根(&仓库, 108, &根).unwrap();
        assert!(新锁.is_some(), "锁句柄副本使释放后的锁仍被占用");
        drop(新锁);
        drop(副本);
        std::fs::remove_dir_all(根).unwrap();
    }

    #[test]
    fn 不同审查共享锁槽时保守拒绝并可在释放后继续() {
        let 仓库 = 仓库身份::解析("OrekiDawson/Twinny").unwrap();
        let mut 已见 = std::collections::HashMap::new();
        let (第一编号, 第二编号) = (1..=257_u64)
            .find_map(|编号| {
                let 标识 = 十六进制摘要(format!("{}\0{编号}", 仓库.全名()).as_bytes());
                已见
                    .insert(标识[..2].to_owned(), 编号)
                    .map(|先前编号| (先前编号, 编号))
            })
            .unwrap();
        let 唯一编号 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let 根 = std::env::temp_dir().join(format!("Kody服务-锁槽测试-{唯一编号}"));
        let 第一锁 = 获取审查触发锁于根(&仓库, 第一编号, &根).unwrap().unwrap();
        assert!(获取审查触发锁于根(&仓库, 第二编号, &根).unwrap().is_none());
        drop(第一锁);
        let 第二锁 = 获取审查触发锁于根(&仓库, 第二编号, &根).unwrap();
        assert!(第二锁.is_some());
        drop(第二锁);
        assert_eq!(std::fs::read_dir(&根).unwrap().count(), 1);
        std::fs::remove_dir_all(根).unwrap();
    }

    #[test]
    fn 已启动写入结果未知时保留预留() {
        let 仓库 = 仓库身份::解析("OrekiDawson/Twinny").unwrap();
        let 编号 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64;
        let 根 = std::env::temp_dir().join(format!("Kody服务-未知结果测试-{编号}"));
        let mut 锁 = 获取审查触发锁于根(&仓库, 108, &根).unwrap().unwrap();
        for 错误 in [
            Kody执行错误::命令超时("gh"),
            Kody执行错误::命令结果未知("gh"),
        ] {
            assert!(错误.写入结果未知());
        }
        assert!(!Kody执行错误::程序缺失("gh").写入结果未知());
        锁.保留 = Kody执行错误::命令结果未知("gh").写入结果未知();
        drop(锁);
        assert!(获取审查触发锁于根(&仓库, 108, &根).unwrap().is_none());
        let _ = std::fs::remove_dir_all(根);
    }

    #[cfg(unix)]
    #[test]
    fn 陈旧的未知结果预留不能仅因时间流逝而回收() {
        let 仓库 = 仓库身份::解析("OrekiDawson/Twinny").unwrap();
        let 根 = std::env::temp_dir().join(format!(
            "Kody服务-陈旧预留-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut 锁 = 获取审查触发锁于根(&仓库, 108, &根).unwrap().unwrap();
        let 占位 = std::fs::File::open(&锁.路径).unwrap();
        占位
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
        锁.保留 = true;
        drop(锁);
        assert!(获取审查触发锁于根(&仓库, 108, &根).unwrap().is_none());
        std::fs::remove_dir_all(根).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn 无效占位仍保守拒绝且不删除占位() {
        let 仓库 = 仓库身份::解析("OrekiDawson/Twinny").unwrap();
        let 编号 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64;
        let 根 = std::env::temp_dir().join(format!("Kody服务-元数据测试-{编号}"));
        std::fs::create_dir_all(&根).unwrap();
        let 标识 = 十六进制摘要(format!("{}\0{编号}", 仓库.全名()).as_bytes());
        let 占位 = 根.join(标识);
        std::os::unix::fs::symlink(根.join("不存在的目标"), &占位).unwrap();
        assert!(获取审查触发锁于根(&仓库, 编号, &根).unwrap().is_none());
        assert!(std::fs::symlink_metadata(&占位).is_ok());
        std::fs::remove_dir_all(根).unwrap();
    }

    #[test]
    fn 不同仓库同号评审使用互不冲突的预留键() {
        let 临时目录时间戳 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let 编号 = 108;
        let 第一仓库 = 仓库身份::解析("team-tools/app").unwrap();
        let 第二仓库 = 仓库身份::解析("team/tools-app").unwrap();
        let 第一标识 = 十六进制摘要(format!("{}\0{编号}", 第一仓库.全名()).as_bytes());
        let 第二标识 = 十六进制摘要(format!("{}\0{编号}", 第二仓库.全名()).as_bytes());
        assert_ne!(&第一标识[..2], &第二标识[..2]);
        let 根 = std::env::temp_dir().join(format!("Kody服务-仓库隔离测试-{临时目录时间戳}"));
        let 第一锁 = 获取审查触发锁于根(&第一仓库, 编号, &根).unwrap();
        let 第二锁 = 获取审查触发锁于根(&第二仓库, 编号, &根).unwrap();
        assert!(第一锁.is_some());
        assert!(第二锁.is_some());
        drop(第一锁);
        drop(第二锁);
        let _ = std::fs::remove_dir_all(根);
    }

    #[tokio::test]
    async fn 外部命令输出在超过字节上限前停止读取() {
        let 输入 = [b'x'; 16];
        let 结果 = 读取上限(&输入[..], 8).await;
        assert!(结果.unwrap_err().to_string().contains("字节上限"));
    }

    #[test]
    fn 仅从完整HTTP头部读取状态码() {
        for 状态码 in [200, 201, 400, 401, 403, 404, 408, 410, 422, 429, 500, 502] {
            let 带回车 = format!("HTTP/2 {状态码}\r\ncontent-type: application/json\r\n\r\n{{}}");
            assert_eq!(解析HTTP状态码(带回车.as_bytes()), Some(状态码));
            let 仅换行 = format!("HTTP/1.1 {状态码} Status\n\n");
            assert_eq!(解析HTTP状态码(仅换行.as_bytes()), Some(状态码));
            let 二点零 = format!("HTTP/2.0 {状态码} Status\r\n\r\n");
            assert_eq!(解析HTTP状态码(二点零.as_bytes()), Some(状态码));
        }
        for 输出 in [
            b"".as_slice(),
            b"HTTP/2 403\r\ncontent-type: application/json\r\n",
            b"HTTP/2 999 Invalid\r\n\r\n",
            b"HTTP/2 4030 Invalid\r\n\r\n",
            b"gh: HTTP 403 Forbidden\n\n",
        ] {
            assert_eq!(解析HTTP状态码(输出), None);
        }
    }

    struct 评论替身夹具 {
        目录: PathBuf,
        预留目录: PathBuf,
        程序: PathBuf,
        仓库名: String,
    }

    impl 评论替身夹具 {
        fn 服务(&self) -> Kody服务 {
            let mut 服务 =
                Kody服务::使用程序(self.程序.clone(), self.程序.clone(), self.程序.clone());
            服务.测试触发锁根 = Some(self.目录.join("kody-review-locks"));
            服务
        }
    }

    impl Drop for 评论替身夹具 {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.目录);
        }
    }

    fn 准备评论替身夹具(前缀: &str) -> 评论替身夹具 {
        let 编号 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let 目录 = std::env::temp_dir().join(format!("{前缀}-{}-{编号}", std::process::id()));
        std::fs::create_dir(&目录).unwrap();
        let 仓库名 = format!("fixture-{}-{编号}/repo", std::process::id());
        let 仓库 = 仓库身份::解析(&仓库名).unwrap();
        let 标识 = 十六进制摘要(format!("{}\0108", 仓库.全名()).as_bytes());
        let 预留目录 = 目录.join("kody-review-locks").join(标识);
        let 源码 = 目录.join("评论写入替身.rs");
        let 程序 = 目录.join(if cfg!(windows) {
            "fixture.exe"
        } else {
            "fixture"
        });
        std::fs::write(
            &源码,
            r####"
use std::env;
use std::io::Write;
use std::path::Path;

fn main() {
    let 参数: Vec<String> = env::args().collect();
    if 参数.get(1).map(String::as_str) == Some("--version") {
        println!("fixture 1.0");
        return;
    }
    if 参数.get(1).map(String::as_str) == Some("auth") && 参数.get(2).map(String::as_str) == Some("status") {
        return;
    }
    if 参数.get(1).map(String::as_str) == Some("config") {
        println!("{{}}");
        return;
    }
    if 参数.get(1).map(String::as_str) == Some("pr") && 参数.get(2).map(String::as_str) == Some("reviews") {
        println!(r#"{{"runs":[],"truncated":false}}"#);
        return;
    }
    if 参数.get(1).map(String::as_str) == Some("pr") && 参数.get(2).map(String::as_str) == Some("view") {
        let 提交 = if Path::new("新提交").exists() { "next-head" } else { "head" };
        println!(r#"{{"number":108,"headRefOid":"{提交}","baseRefOid":"base","headRepository":{{"nameWithOwner":"example/source"}},"url":"https://github.com/example/repo/pull/108","isDraft":false,"state":"OPEN"}}"#);
        return;
    }
    if 参数.get(1).map(String::as_str) == Some("-C") {
        match 参数.get(3).map(String::as_str) {
            Some("branch") => println!("main"),
            Some("rev-parse") => println!("head"),
            Some("diff") => println!("src/file.rs"),
            _ => std::process::exit(1),
        }
        return;
    }
    if 参数.get(1).map(String::as_str) == Some("api") {
        assert_eq!(参数.get(2).map(String::as_str), Some("--hostname"));
        assert_eq!(参数.get(3).map(String::as_str), Some("github.com"));
        if 参数.get(4).map(String::as_str) == Some("--paginate") {
            assert_eq!(参数.get(5).map(String::as_str), Some("--slurp"));
            assert!(参数[6].ends_with("/issues/comments/1/reactions?per_page=100"));
            print!("{}", std::fs::read_to_string("评论反应.json").unwrap_or_else(|_| "[[]]".into()));
            return;
        }
        assert_eq!(参数.get(4).map(String::as_str), Some("--include"));
        assert_eq!(参数.get(5).map(String::as_str), Some("-X"));
        assert_eq!(参数.get(6).map(String::as_str), Some("POST"));
        assert!(参数.get(7).is_some_and(|值| 值.starts_with("repos/") && 值.ends_with("/issues/108/comments")));
        assert_eq!(参数.get(8).map(String::as_str), Some("-f"));
        assert_eq!(参数.get(9).map(String::as_str), Some("body=@kody start-review"));
        let mut 日志 = std::fs::OpenOptions::new().create(true).append(true).open("post.log").unwrap();
        writeln!(日志, "post").unwrap();
        if Path::new("模拟评论写入延迟").exists() {
            std::thread::sleep(std::time::Duration::from_secs(10));
        }
        if Path::new("reject-403").exists() {
            print!("HTTP/2 403\r\ncontent-type: application/json\r\n\r\n{{\"message\":\"Resource not accessible by integration\"}}\n");
            std::process::exit(1);
        }
        if Path::new("fail-500").exists() {
            print!("HTTP/2 500\r\n\r\n{{\"message\":\"Internal Server Error\"}}\n");
            std::process::exit(1);
        }
        if Path::new("fail-empty").exists() {
            std::process::exit(1);
        }
        if Path::new("评论列表200").exists() {
            print!("HTTP/2 200\r\ncontent-type: application/json\r\n\r\n[]\n");
            return;
        }
        print!("HTTP/2 201\r\ncontent-type: application/json\r\n\r\n{{\"id\":1}}\n");
        return;
    }
    std::process::exit(1);
}
"####,
        )
        .unwrap();
        let 编译 = std::process::Command::new("rustc")
            .arg("--crate-name")
            .arg("kody_comment_fixture")
            .arg(&源码)
            .arg("-o")
            .arg(&程序)
            .output()
            .unwrap();
        assert!(
            编译.status.success(),
            "{}",
            String::from_utf8_lossy(&编译.stderr)
        );
        评论替身夹具 {
            目录,
            预留目录,
            程序,
            仓库名,
        }
    }

    #[tokio::test]
    async fn 评论写入启动前过期不会启动进程() {
        let 夹具 = 准备评论替身夹具("Kody评论启动前过期");
        let 服务 = 夹具.服务();
        let 端点 = format!("repos/{}/issues/108/comments", 夹具.仓库名);
        let 参数 = [
            "api",
            "--hostname",
            "github.com",
            "--include",
            "-X",
            "POST",
            &端点,
            "-f",
            "body=@kody start-review",
        ];
        let 结果 = 服务
            .运行评论写入(&夹具.程序, &参数, Some(&夹具.目录), Instant::now())
            .await;
        assert_eq!(结果, Err(Kody执行错误::请求过期("审查评论")));
        assert!(!夹具.目录.join("post.log").exists());
    }

    #[tokio::test]
    async fn 审查写入预算耗尽时不创建触发预留() {
        let 夹具 = 准备评论替身夹具("Kody过期不预留");
        let 服务 = 夹具.服务();
        let 上下文 = Kody运行上下文 {
            工作树: 夹具.目录.clone(),
            配置指纹: String::new(),
            范围指纹: String::new(),
            调用者: Kody调用者::宿主,
            截止时间: Instant::now() + Duration::from_secs(120),
            审查写入启动截止时间: Some(Instant::now()),
        };
        let 命令 = format!("/kody review --repo {} --pr 108", 夹具.仓库名);
        assert_eq!(
            服务.执行(&命令, &上下文).await,
            Err(Kody执行错误::请求过期("审查评论"))
        );
        assert!(!夹具.预留目录.exists());
        assert!(!夹具.目录.join("post.log").exists());
    }

    #[tokio::test]
    async fn 审查写入启动期限到达后不发送评论() {
        let 夹具 = 准备评论替身夹具("Kody评论启动期限");
        let 服务 = 夹具.服务();
        let 定位 = 定位结果 {
            仓库: 仓库身份::解析(&夹具.仓库名).unwrap(),
            分支: String::new(),
            本地头提交: "head".into(),
            拉取请求: 拉取请求快照 {
                编号: 108,
                头提交: "head".into(),
                基础提交: "base".into(),
                来源仓库: None,
                来源链接: format!("https://github.com/{}/pull/108", 夹具.仓库名),
                草稿: false,
                状态: "OPEN".into(),
            },
        };
        let 上下文 = Kody运行上下文 {
            工作树: 夹具.目录.clone(),
            配置指纹: String::new(),
            范围指纹: String::new(),
            调用者: Kody调用者::宿主,
            截止时间: Instant::now() + Duration::from_secs(120),
            审查写入启动截止时间: Some(Instant::now()),
        };
        assert_eq!(
            服务.触发审查(&定位, &上下文).await,
            Err(Kody执行错误::请求过期("审查评论"))
        );
        assert!(!夹具.目录.join("post.log").exists());
    }

    #[tokio::test]
    async fn 评论写入启动后调用期限到达时结果未知() {
        let 夹具 = 准备评论替身夹具("Kody评论调用期限");
        let 服务 = 夹具.服务();
        std::fs::write(夹具.目录.join("模拟评论写入延迟"), "").unwrap();
        let 定位 = 定位结果 {
            仓库: 仓库身份::解析(&夹具.仓库名).unwrap(),
            分支: String::new(),
            本地头提交: "head".into(),
            拉取请求: 拉取请求快照 {
                编号: 108,
                头提交: "head".into(),
                基础提交: "base".into(),
                来源仓库: None,
                来源链接: format!("https://github.com/{}/pull/108", 夹具.仓库名),
                草稿: false,
                状态: "OPEN".into(),
            },
        };
        let 上下文 = Kody运行上下文 {
            工作树: 夹具.目录.clone(),
            配置指纹: String::new(),
            范围指纹: String::new(),
            调用者: Kody调用者::宿主,
            审查写入启动截止时间: None,
            截止时间: Instant::now() + Duration::from_secs(10),
        };
        let mut 写入 = Box::pin(服务.触发审查(&定位, &上下文));
        let 启动期限 = Instant::now() + Duration::from_secs(5);
        while !夹具.目录.join("post.log").exists() {
            assert!(Instant::now() < 启动期限, "评论写入未启动");
            tokio::select! {
                结果 = &mut 写入 => panic!("评论写入提前结束：{结果:?}"),
                _ = tokio::time::sleep(Duration::from_millis(10)) => {}
            }
        }
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(11)).await;
        let 结果 = tokio::time::timeout(Duration::from_millis(100), 写入.as_mut()).await;
        tokio::time::resume();
        assert_eq!(结果, Ok(Err(Kody执行错误::命令结果未知("外部命令"))));
    }

    #[tokio::test]
    async fn 评论写入超过调用期限时保留未知结果() {
        let 夹具 = 准备评论替身夹具("Kody评论截止时间");
        let 服务 = 夹具.服务().使用后台评论回执();
        let 上下文 = Kody运行上下文 {
            工作树: 夹具.目录.clone(),
            配置指纹: String::new(),
            范围指纹: String::new(),
            调用者: Kody调用者::宿主,
            审查写入启动截止时间: None,
            截止时间: Instant::now() + Duration::from_secs(60),
        };
        let 命令 = format!("/kody review --repo {} --pr 108", 夹具.仓库名);
        std::fs::write(夹具.目录.join("模拟评论写入延迟"), "").unwrap();
        let mut 执行 = Box::pin(服务.执行(&命令, &上下文));
        let 等待写入启动 = tokio::time::timeout(Duration::from_secs(45), async {
            while !夹具.目录.join("post.log").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        tokio::select! {
            提前结束 = &mut 执行 => panic!("评论写入提前结束：{提前结束:?}"),
            启动 = 等待写入启动 => 启动.expect("评论写入未启动"),
        }
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(61)).await;
        let 结果 = 执行.await;
        tokio::time::resume();
        let 结果 = 结果.unwrap_err();
        assert_eq!(结果, Kody执行错误::命令结果未知("外部命令"));
        assert!(结果.写入结果未知());
        assert!(夹具.预留目录.exists());
        assert_eq!(
            服务.等待评论回执交接(Duration::ZERO).await,
            评论关停结果 {
                提交结果未知: true,
                ..评论关停结果::default()
            }
        );
        服务.确认未知评论已交付();
        assert_eq!(
            服务.等待评论回执交接(Duration::ZERO).await,
            评论关停结果::default()
        );
        let 重试服务 = 夹具.服务();
        let 重试上下文 = Kody运行上下文 {
            截止时间: tokio::time::Instant::now().into_std() + Duration::from_secs(60),
            ..上下文
        };
        let 重试 = 重试服务.执行(&命令, &重试上下文).await.unwrap();
        assert_eq!(重试["status"], "coordination_busy");
        assert_eq!(重试["submitted"], false);
        assert_eq!(
            std::fs::read_to_string(夹具.目录.join("post.log")).unwrap(),
            "post\n"
        );
    }

    #[tokio::test]
    async fn 评论被明确拒绝后释放预留并可立即重试() {
        let 夹具 = 准备评论替身夹具("Kody明确拒绝重试");
        let 服务 = 夹具.服务();
        let 上下文 = Kody运行上下文 {
            工作树: 夹具.目录.clone(),
            配置指纹: String::new(),
            范围指纹: String::new(),
            调用者: Kody调用者::宿主,
            审查写入启动截止时间: None,
            截止时间: Instant::now() + Duration::from_secs(60),
        };
        let 命令 = format!("/kody review --repo {} --pr 108", 夹具.仓库名);
        std::fs::write(夹具.目录.join("reject-403"), "").unwrap();
        let 首次 = 服务.执行(&命令, &上下文).await.unwrap_err();
        assert_eq!(首次, Kody执行错误::命令失败("外部命令", "HTTP 403".into()));
        assert!(!夹具.预留目录.exists());
        std::fs::remove_file(夹具.目录.join("reject-403")).unwrap();
        let 重试 = 服务.执行(&命令, &上下文).await.unwrap();
        assert_eq!(重试["status"], "accepted");
        assert_eq!(重试["submitted"], true);
        let 日志 = std::fs::read_to_string(夹具.目录.join("post.log")).unwrap();
        assert_eq!(日志.lines().count(), 2);
    }

    #[tokio::test]
    async fn 评论写入结果未知时保留预留阻止重复写入() {
        for 场景 in ["fail-500", "fail-empty", "评论列表200"] {
            let 夹具 = 准备评论替身夹具(&format!("Kody未知结果-{场景}"));
            let 首次服务 = 夹具.服务();
            let 重试服务 = 夹具.服务();
            let 上下文 = Kody运行上下文 {
                工作树: 夹具.目录.clone(),
                配置指纹: String::new(),
                范围指纹: String::new(),
                调用者: Kody调用者::宿主,
                审查写入启动截止时间: None,
                截止时间: Instant::now() + Duration::from_secs(60),
            };
            let 命令 = format!("/kody review --repo {} --pr 108", 夹具.仓库名);
            std::fs::write(夹具.目录.join(场景), "").unwrap();
            let 首次 = 首次服务.执行(&命令, &上下文).await.unwrap_err();
            assert_eq!(首次, Kody执行错误::命令结果未知("外部命令"));
            assert!(夹具.预留目录.exists());
            std::fs::remove_file(夹具.目录.join(场景)).unwrap();
            let 重试 = 重试服务.执行(&命令, &上下文).await.unwrap();
            assert_eq!(重试["status"], "coordination_busy");
            assert_eq!(重试["submitted"], false);
            let 日志 = std::fs::read_to_string(夹具.目录.join("post.log")).unwrap();
            assert_eq!(日志.lines().count(), 1);
        }
    }

    #[tokio::test]
    async fn 原评论结案后新提交可重新触发审查() {
        let 夹具 = 准备评论替身夹具("Kody原评论结案");
        let 服务 = 夹具.服务();
        let 上下文 = Kody运行上下文 {
            工作树: 夹具.目录.clone(),
            配置指纹: String::new(),
            范围指纹: String::new(),
            调用者: Kody调用者::宿主,
            审查写入启动截止时间: None,
            截止时间: Instant::now() + Duration::from_secs(60),
        };
        let 命令 = format!("/kody review --repo {} --pr 108", 夹具.仓库名);
        let 首次 = 服务.执行(&命令, &上下文).await.unwrap();
        assert_eq!(首次["commentId"], 1);
        assert_eq!(首次["commentReceiptSaved"], true);
        let 记录 = 夹具.目录.join("评论反应.json");
        let 正式账号 = json!({"id":148880201,"login":"kody-ai[bot]","type":"Bot"});
        let 终态 = json!({"content":"hooray","user":正式账号});
        std::fs::write(&记录, json!([[终态]]).to_string()).unwrap();
        assert_eq!(
            服务.执行(&命令, &上下文).await.unwrap()["status"],
            "coordination_busy"
        );
        std::fs::write(夹具.目录.join("新提交"), "").unwrap();
        for 反应 in [
            json!({"content":"hooray","user":{"id":1,"login":"kody-ai[bot]","type":"Bot"}}),
            json!({"content":"rocket","user":正式账号}),
        ] {
            std::fs::write(&记录, json!([[反应]]).to_string()).unwrap();
            assert_eq!(
                服务.执行(&命令, &上下文).await.unwrap()["status"],
                "coordination_busy"
            );
        }
        std::fs::write(&记录, json!([[], [终态]]).to_string()).unwrap();
        let 重新触发响应 = 服务.执行(&命令, &上下文).await.unwrap();
        assert_eq!(重新触发响应["headSha"], "next-head");
        assert_eq!(重新触发响应["coverage"], "unknown");
        assert_eq!(
            std::fs::read_to_string(夹具.目录.join("post.log"))
                .unwrap()
                .lines()
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn 后台回执模式返回已受理且正常退出可读取回执() {
        let 夹具 = 准备评论替身夹具("Kody后台评论回执");
        let 服务 = 夹具.服务().使用后台评论回执();
        let 上下文 = Kody运行上下文 {
            工作树: 夹具.目录.clone(),
            配置指纹: String::new(),
            范围指纹: String::new(),
            调用者: Kody调用者::宿主,
            审查写入启动截止时间: None,
            截止时间: Instant::now() + Duration::from_secs(60),
        };
        let 命令 = format!("/kody review --repo {} --pr 108", 夹具.仓库名);
        let 已提交 = 服务.执行(&命令, &上下文).await.unwrap();
        assert_eq!(已提交["status"], "accepted");
        assert_eq!(已提交["commentId"], 1);
        assert!(已提交["commentReceiptSaved"].is_null());
        assert_eq!(
            服务.等待评论回执交接(Duration::from_secs(4)).await,
            评论关停结果::default()
        );
        let 仓库 = 仓库身份::解析(&夹具.仓库名).unwrap();
        let 回执 = tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                if let Some(锁) = 服务.取得触发锁(&仓库, 108).unwrap() {
                    break 锁.读取评论回执().unwrap();
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(回执, ("github.com".into(), "head".into(), 1));
    }

    #[tokio::test]
    async fn 评论关停跳过复核容量并拒绝新的写入() {
        let 服务 = Kody服务::default().使用后台评论回执();
        let _复核容量 = 服务.回执交接名额.try_acquire().unwrap();
        assert_eq!(
            服务.等待评论回执交接(Duration::ZERO).await,
            评论关停结果::default()
        );
        assert!(服务.登记评论写入().is_err());
    }

    #[tokio::test]
    async fn 评论关停区分在途写入超时和实际落盘失败() {
        let 夹具 = 准备评论替身夹具("Kody评论回执写盘失败");
        let 服务 = 夹具.服务().使用后台评论回执();
        let 仓库 = 仓库身份::解析(&夹具.仓库名).unwrap();
        let mut 触发锁 = 服务.取得触发锁(&仓库, 108).unwrap().unwrap();
        触发锁.保留 = true;
        std::fs::create_dir(夹具.预留目录.join(评论回执名)).unwrap();
        let 写入登记 = 服务.登记评论写入().unwrap();
        assert_eq!(
            服务.等待评论回执交接(Duration::ZERO).await,
            评论关停结果 {
                等待超时: true,
                ..评论关停结果::default()
            }
        );
        let 回执交接许可 = 服务.回执交接名额.clone().try_acquire_owned().unwrap();
        let 后台 = 服务.派发评论回执(
            触发锁,
            回执交接许可,
            写入登记,
            ("github.com".into(), "head".into(), 1),
        );
        assert_eq!(
            服务.等待评论回执交接(Duration::from_secs(4)).await,
            评论关停结果 {
                落盘失败: true,
                ..评论关停结果::default()
            }
        );
        assert!(!后台.await.unwrap());
        assert!(夹具.预留目录.is_dir());
    }
}
