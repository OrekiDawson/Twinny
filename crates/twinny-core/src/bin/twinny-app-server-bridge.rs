#![forbid(unsafe_code)]

//! 双向 JSONL：输入 `send` 包含原始 `message`，`close` 结束并回收进程；
//! 输出 `upstream` 按上游读取顺序保留完整消息，`stderr`、`exit` 和 `error`
//! 报告进程状态，`cleanup` 独立报告进程树回收状态，不表示写屏障或租约安全。
//! 写入 stdin 不表示请求已执行或已确认；客户端须处理未知结果。
//! `goal/run` 持租约启动目标，`goal/stop` 停止本地跟踪；`goal/event` 交付派生事件。
//! 初始化由客户端负责；恢复流程、真实审批和生产调用链尚未验收。
//! 客户端须持续消费输出，超限或断开时会话失败并回收，不丢弃消息后继续运行。

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use twinny_core::Kody服务::{
    Kody执行错误, Kody服务, Kody调用者, Kody运行上下文, 已授权审查命令
};
use twinny_core::codex::app_server::{AppServerEvent, AppServerProcess};
use twinny_core::codex::connection::Codex连接;
use twinny_core::codex::goal_controller::{
    恢复请求错误, 目标准备参数, 目标启动参数, 目标控制事件, 目标控制器, 目标操作, 目标更新来源,
};
use twinny_core::codex::goal_diagnostic::{短轮次诊断, 网络证据};
use twinny_core::codex::goal_resume::{
    恢复参数, 恢复结果, 恢复错误 as 编排错误, 目标协调服务, 真实恢复环境, 真实跟踪守卫,
};
use twinny_core::codex::goal_resume_lock::目标租约;
use twinny_core::codex::goal_unknown_store::{self, GuardError, RunningGuard};
use twinny_core::codex::tool_call_integrity::多会话配对协调器;
use twinny_core::codex::重试状态::上游重试状态;
use twinny_core::codex::重试配置::{
    Codex重试配置, 会话已明确覆盖重试默认值, 新会话重试配置凭证,
};
use twinny_core::codex::重试默认值::{配置域重试默认值, 重试默认值存储};
use twinny_core::command_router::{命令协议值, 解析斜杠命令};
use twinny_core::process::{CleanupReport, TreeCleanup};

const 行上限: usize = 8 * 1024 * 1024;
const 队列上限: usize = 8;
const 输出条数上限: usize = 128;
const 输出字节上限: usize = 16 * 1024 * 1024;
const 在途命令字节上限: usize = 16 * 1024 * 1024;

struct 在途命令预算 {
    字节: usize,
    上限: usize,
    预留: HashMap<String, usize>,
}

impl Default for 在途命令预算 {
    fn default() -> Self {
        Self {
            字节: 0,
            上限: 在途命令字节上限,
            预留: HashMap::new(),
        }
    }
}

impl 在途命令预算 {
    fn 预留(&mut self, 编号: &str, 大小: usize) -> bool {
        let Some(总计) = self.字节.checked_add(大小).filter(|值| *值 <= self.上限) else {
            return false;
        };
        if self.预留.contains_key(编号) {
            return false;
        }
        self.预留.insert(编号.to_owned(), 大小);
        self.字节 = 总计;
        true
    }

    fn 释放(&mut self, 编号: &str) {
        if let Some(大小) = self.预留.remove(编号) {
            self.字节 -= 大小;
        }
    }
}
const 写入超时: Duration = Duration::from_secs(10);
// 仅在运行循环观察到 stdout 停滞时使用；其他失败保留通用非零退出码。
const 输出停滞退出码: i32 = 2;
const 清理等待上限: Duration = Duration::from_secs(25);
const 原始请求上限: usize = 32;
const 最大安全票据: u64 = 9_007_199_254_740_991;

fn 新票据(值: &Value, 最大已用: u64) -> Option<u64> {
    值.as_u64().filter(|n| *n > 最大已用 && *n <= 最大安全票据)
}

fn 输出停滞原因(
    通知: Result<(), oneshot::error::RecvError>, 已确认: &mut bool
) -> String {
    match 通知 {
        Ok(()) => {
            *已确认 = true;
            "output write stalled".to_owned()
        }
        Err(_) => "output watchdog unavailable".to_owned(),
    }
}
const 每会话_KODY请求上限: usize = 4;

struct Kody待派发请求 {
    编号: String,
    命令: 已授权审查命令,
    上下文: Kody运行上下文,
}

// 槽位存在即有一条请求运行中，值中只保留尚未派发的工作。
#[derive(Default)]
struct Kody会话排队(HashMap<String, VecDeque<Kody待派发请求>>);

impl Kody会话排队 {
    fn 已满(&self, 会话: &str) -> bool {
        self.0
            .get(会话)
            .is_some_and(|队列| 队列.len() + 1 >= 每会话_KODY请求上限)
    }

    fn 提交(&mut self, 会话: &str, 请求: Kody待派发请求) -> Option<Kody待派发请求> {
        if let Some(队列) = self.0.get_mut(会话) {
            debug_assert!(队列.len() + 1 < 每会话_KODY请求上限);
            队列.push_back(请求);
            None
        } else {
            self.0.insert(会话.to_owned(), VecDeque::new());
            Some(请求)
        }
    }

    fn 完成(
        &mut self, 会话: &str, 关停已到达: &AtomicBool
    ) -> Option<Kody待派发请求> {
        if 关停已到达.load(Ordering::Acquire) {
            return None;
        }
        let 下一项 = self.0.get_mut(会话)?.pop_front();
        if 下一项.is_none() {
            self.0.remove(会话);
        }
        下一项
    }

    fn 取消等待(&mut self) -> impl Iterator<Item = Kody待派发请求> + '_ {
        self.0.drain().flat_map(|(_, 队列)| 队列)
    }
}

type Kody响应 = (String, Option<String>, Value, bool);

fn 关停审查队列(
    队列: &mut Kody会话排队,
    在途编号: &mut HashSet<String>,
    预算: &mut 在途命令预算,
    输出队列: &mpsc::Sender<待输出行>,
    字节: &AtomicUsize,
) -> Result<(), &'static str> {
    for 请求 in 队列.取消等待() {
        在途编号.remove(&请求.编号);
        预算.释放(&请求.编号);
        输出(
            输出队列,
            字节,
            kody拒绝帧(
                &请求.编号,
                "COMMAND_UNAVAILABLE",
                "桥接已关停，排队命令未执行",
            ),
        )?;
    }
    Ok(())
}

fn kody拒绝帧(编号: &str, 代码: &str, 原因: &str) -> Value {
    json!({
        "type":"command/executeResponse",
        "requestId":编号,
        "error":{"code":代码,"outcomeUnknown":false,"message":原因},
    })
}

fn 派发_kody请求(
    服务: &Arc<Kody服务>,
    发送: &mpsc::Sender<Kody响应>,
    会话: Option<String>,
    请求: Kody待派发请求,
) {
    let 服务 = Arc::clone(服务);
    let 发送 = 发送.clone();
    tokio::spawn(async move {
        let Kody待派发请求 {
            编号, 命令, 上下文
        } = 请求;
        let 剩余 = 上下文.截止时间.saturating_duration_since(Instant::now());
        let mut 评论提交结果未知 = false;
        let 帧 = if 剩余.is_zero() {
            kody拒绝帧(&编号, "COMMAND_EXPIRED", "Kody 命令已在派发前过期")
        } else if 会话.is_some() && 剩余 < Duration::from_millis(1_000) {
            kody拒绝帧(&编号, "COMMAND_EXPIRED", "Kody 命令剩余时间不足，未派发")
        } else {
            let mut 帧 = json!({"type":"command/executeResponse","requestId":编号});
            match 服务.执行已授权(命令, &上下文).await {
                Ok(结果) => 帧["result"] = 结果,
                Err(错误) => {
                    评论提交结果未知 = matches!(错误, Kody执行错误::命令结果未知(_));
                    帧["error"] = kody错误协议值(&错误);
                }
            }
            帧
        };
        let _ = 发送.send((编号, 会话, 帧, 评论提交结果未知)).await;
    });
}

fn kody错误协议值(错误: &Kody执行错误) -> Value {
    match 错误 {
        Kody执行错误::命令无效(_) => json!({
            "code":"COMMAND_INVALID_ARGUMENT",
            "outcomeUnknown":false,
            "message":错误.to_string(),
        }),
        Kody执行错误::未选择拉取请求(候选) => json!({
            "code":"PR_NOT_UNIQUE",
            "outcomeUnknown":false,
            "message":错误.to_string(),
            "candidates":候选,
        }),
        Kody执行错误::程序缺失(_) => json!({
            "code":"COMMAND_CAPABILITY_UNAVAILABLE",
            "outcomeUnknown":false,
            "message":错误.to_string(),
        }),
        Kody执行错误::权限拒绝 => json!({
            "code":"COMMAND_PERMISSION_DENIED",
            "outcomeUnknown":false,
            "message":错误.to_string(),
        }),
        Kody执行错误::请求过期(_) => json!({
            "code":"COMMAND_TIMEOUT",
            "outcomeUnknown":false,
            "message":错误.to_string(),
        }),
        Kody执行错误::拉取请求状态已变化 => json!({
            "code":"PR_STATE_CHANGED",
            "outcomeUnknown":false,
            "message":错误.to_string(),
        }),
        Kody执行错误::协调状态不可用 => json!({
            "code":"COMMAND_FAILED",
            "outcomeUnknown":false,
            "message":错误.to_string(),
        }),
        Kody执行错误::工作树无效 => json!({
            "code":"COMMAND_INVALID_REQUEST",
            "outcomeUnknown":false,
            "message":错误.to_string(),
        }),
        Kody执行错误::命令失败(_, _)
        | Kody执行错误::输出无效(_)
        | Kody执行错误::GitHub仓库无效
        | Kody执行错误::尚未支持(_) => json!({
            "code":"COMMAND_FAILED",
            "outcomeUnknown":false,
            "message":错误.to_string(),
        }),
        Kody执行错误::命令超时(_) => json!({
            "code":"COMMAND_OUTCOME_UNKNOWN",
            "outcomeUnknown":true,
            "message":错误.to_string(),
        }),
        Kody执行错误::命令结果未知(_) => json!({
            "code":"COMMAND_OUTCOME_UNKNOWN",
            "outcomeUnknown":true,
            "message":错误.to_string(),
        }),
    }
}

#[derive(Default)]
struct 输出状态 {
    已结束: bool,
    已确认停滞: bool,
    审查服务: Option<Arc<Kody服务>>,
}

struct 配置 {
    codex: PathBuf,
    cwd: PathBuf,
    home: Option<PathBuf>,
    审查关停已到达: Arc<AtomicBool>,
    hook: Option<String>,
    #[cfg(test)]
    测试闸门: Option<Arc<测试闸门>>,
}

fn 解析主目录(
    值: Option<&std::ffi::OsStr>,
    工作目录: &std::path::Path,
    用户目录: Option<PathBuf>,
) -> Option<PathBuf> {
    match 值.and_then(|值| 值.to_str()).filter(|值| !值.is_empty()) {
        Some(值) => {
            let 路径 = 工作目录.join(值);
            if !路径.is_dir() {
                return None;
            }
            路径.canonicalize().ok()
        }
        None => 用户目录.map(|路径| 路径.join(".codex")),
    }
}

fn codex主目录(配置: &配置) -> Option<PathBuf> {
    let 环境 = std::env::var_os("CODEX_HOME");
    解析主目录(
        配置
            .home
            .as_deref()
            .map(std::path::Path::as_os_str)
            .or(环境.as_deref()),
        &配置.cwd,
        dirs::home_dir(),
    )
}

struct 原始检查 {
    消息: Value,
    结果: Pin<Box<dyn Future<Output = 请求检查结果> + Send>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum 原始检查结果 {
    可派发,
    目标结果未知,
    检查未完成,
    工具配对隔离,
}

enum 请求检查结果 {
    封存(原始检查结果),
    重试配置(Result<(Value, Option<待核对重试配置>), String>),
    已取消,
}

struct 待核对重试配置 {
    配置域: PathBuf,
    工作目录: PathBuf,
    凭证: 新会话重试配置凭证,
}

struct 待交付重试冲突 {
    请求编号: Value,
    票据: Option<u64>,
    已隔离会话: Option<String>,
}

impl 待交付重试冲突 {
    fn 响应(self, 清理已确认: bool) -> Value {
        let mut 帧 = json!({
            "type":"upstream",
            "message":{
                "id":self.请求编号,
                "error":{
                    "code":-32000,
                    "message":"新会话的重试配置已变化或无法确认，请重新创建会话",
                    "data":{
                        "code":"CODEX_RETRY_SETTINGS_CHANGED",
                        "threadId":self.已隔离会话,
                        "cleanupConfirmed":清理已确认
                    }
                }
            }
        });
        if let Some(票据) = self.票据 {
            帧["ticket"] = json!(票据);
        }
        帧
    }
}

fn 交付退出前的重试冲突(
    清理任务: &mut tokio::task::JoinSet<bool>,
    待交付: &mut HashMap<tokio::task::Id, 待交付重试冲突>,
    输出队列: &mpsc::Sender<待输出行>,
    字节: &AtomicUsize,
) -> Result<(), &'static str> {
    while let Some(结果) = 清理任务.try_join_next_with_id() {
        if let Ok((任务, 清理已确认)) = 结果
            && let Some(冲突) = 待交付.remove(&任务)
        {
            输出(输出队列, 字节, 冲突.响应(清理已确认))?;
        }
    }
    for (_, 冲突) in 待交付.drain() {
        输出(输出队列, 字节, 冲突.响应(false))?;
    }
    Ok(())
}

async fn 准备新会话重试配置(
    连接: Codex连接,
    配置域: Option<PathBuf>,
    桥接目录: PathBuf,
    名额: Arc<tokio::sync::Semaphore>,
    可预留重试清理: bool,
    mut 请求: Value,
) -> Result<(Value, Option<待核对重试配置>), String> {
    let Some(配置域) = 配置域 else {
        return Ok((请求, None));
    };
    let 许可 = 名额
        .clone()
        .try_acquire_owned()
        .map_err(|_| "配置检查仍在运行，请稍后重试")?;
    let 读取 = tokio::task::spawn_blocking(move || {
        let _许可 = 许可;
        let 根 = match 配置域.canonicalize() {
            Ok(根) => 根,
            Err(错误) if 错误.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(错误) => return Err(错误.to_string()),
        };
        let 默认值 = 重试默认值存储::打开(&根)
            .and_then(|存储| 存储.读取())
            .map_err(|错误| 错误.to_string())?;
        Ok::<_, String>(Some((根, 默认值)))
    });
    let 读取结果 = tokio::time::timeout(写入超时, 读取)
        .await
        .map_err(|_| "读取重试默认值超时")?
        .map_err(|_| "无法读取重试默认值")??;
    let Some((配置域, 默认值)) = 读取结果 else {
        return Ok((请求, None));
    };
    if 默认值 == 配置域重试默认值::default() {
        return Ok((请求, None));
    }
    let 参数 = match 请求.get_mut("params") {
        Some(值) if !值.is_null() && !值.is_object() => return Ok((请求, None)),
        _ => {
            if 请求["params"].is_null() {
                请求["params"] = json!({});
            }
            请求["params"].as_object_mut().expect("已验证会话参数")
        }
    };
    if !可预留重试清理 {
        if 会话已明确覆盖重试默认值(参数, 默认值) {
            return Ok((请求, None));
        }
        return Err("新会话清理请求过多，请稍后重试".into());
    }
    let 工作目录 = match 参数.get("cwd").and_then(Value::as_str) {
        Some(目录) => 桥接目录.join(目录),
        None => 桥接目录,
    };
    let 服务 = Codex重试配置::从规范目录创建(&连接, 配置域.clone(), &工作目录);
    let 凭证 = 服务
        .应用新会话默认值(参数, 默认值, 名额)
        .await
        .map_err(|错误| 错误.to_string())?;
    Ok((
        请求,
        凭证.map(|凭证| 待核对重试配置 {
            配置域,
            工作目录,
            凭证,
        }),
    ))
}

async fn 有界封存检查<F>(
    名额: Arc<tokio::sync::Semaphore>,
    超时: Duration,
    检查: F,
) -> 原始检查结果
where
    F: FnOnce() -> 原始检查结果 + Send + 'static,
{
    let Ok(许可) = 名额.try_acquire_owned() else {
        return 原始检查结果::检查未完成;
    };
    let (发送, 接收) = oneshot::channel();
    let 任务 = std::thread::Builder::new().spawn(move || {
        let 结果 = 检查();
        drop(许可);
        let _ = 发送.send(结果);
    });
    if 任务.is_err() {
        return 原始检查结果::检查未完成;
    }
    match tokio::time::timeout(超时, 接收).await {
        Ok(Ok(结果)) => 结果,
        _ => 原始检查结果::检查未完成,
    }
}

#[cfg(test)]
struct 测试闸门 {
    引用: Mutex<Option<租约检查引用>>,
    原始检查目录: Option<PathBuf>,
    发送观察: Option<mpsc::UnboundedSender<Value>>,
}

fn 解析参数() -> Result<配置, String> {
    let mut 参数 = std::env::args_os().skip(1);
    let (mut codex, mut cwd, mut home, mut hook) = (None, None, None, None);
    while let Some(键) = 参数.next() {
        let 值 = 参数.next().ok_or("missing option value")?;
        match 键.to_str() {
            Some("--codex") if codex.is_none() => codex = Some(PathBuf::from(值)),
            Some("--cwd") if cwd.is_none() => cwd = Some(PathBuf::from(值)),
            Some("--codex-home") if home.is_none() => home = Some(PathBuf::from(值)),
            Some("--bash-hook") if hook.is_none() => {
                hook = Some(值.into_string().map_err(|_| "invalid hook encoding")?)
            }
            _ => return Err("unknown or duplicate option".into()),
        }
    }
    Ok(配置 {
        codex: codex.ok_or("missing --codex")?,
        cwd: cwd.ok_or("missing --cwd")?,
        home,
        审查关停已到达: Arc::new(AtomicBool::new(false)),
        hook,
        #[cfg(test)]
        测试闸门: None,
    })
}

// 单独的阻塞线程允许调用方关闭管道或停止读取时，异步运行时仍能回收子进程。
fn 审查关停请求(帧: &Value) -> bool {
    let Some(对象) = 帧.as_object() else {
        return false;
    };
    match 帧.get("type").and_then(Value::as_str) {
        Some("close") => 对象.len() == 1,
        Some("command/drain") => {
            对象.len() == 1
                || (对象.len() == 2
                    && 帧
                        .get("requestId")
                        .and_then(Value::as_str)
                        .is_some_and(|编号| !编号.is_empty() && 编号.len() <= 1024))
        }
        _ => false,
    }
}

fn 输入线程(发送: mpsc::Sender<Result<Value, &'static str>>, 审查关停: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let mut 输入 = BufReader::new(io::stdin().lock());
        loop {
            let mut 行 = Vec::new();
            let 读取 = (&mut 输入)
                .take((行上限 + 1) as u64)
                .read_until(b'\n', &mut 行);
            let 消息 = match 读取 {
                Ok(0) => break,
                Ok(_) if 行.len() > 行上限 => Err("input line too large"),
                Ok(_) if 行.last() != Some(&b'\n') => Err("incomplete input line"),
                Ok(_) => serde_json::from_slice(&行).map_err(|_| "invalid input JSON"),
                Err(_) => Err("input read failed"),
            };
            let 失败 = 消息.is_err();
            if 消息.as_ref().is_ok_and(审查关停请求) {
                // 在进入输入队列前发布，防止完成事件先派发下一条。
                审查关停.store(true, Ordering::Release);
            }
            if 发送.blocking_send(消息).is_err() || 失败 {
                break;
            }
        }
    });
}

struct 待输出行 {
    内容: Vec<u8>,
    刷新后确认: Option<Box<dyn FnOnce() + Send>>,
}

fn 写出一行(
    输出: &mut impl Write,
    进度: &Mutex<Option<Instant>>,
    行: 待输出行,
) -> io::Result<usize> {
    *进度.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    for 数据 in [&行.内容[..], &b"\n"[..]] {
        let mut 剩余 = 数据;
        while !剩余.is_empty() {
            match 输出.write(剩余) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    剩余 = &剩余[n..];
                    *进度.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    }
    输出.flush()?;
    *进度.lock().unwrap_or_else(|e| e.into_inner()) = None;
    if let Some(确认) = 行.刷新后确认 {
        确认();
    }
    Ok(行.内容.len())
}

fn 输出线程(
    mut 接收: mpsc::Receiver<待输出行>,
    完成: oneshot::Sender<Result<(), ()>>,
    字节: Arc<AtomicUsize>,
    进度: Arc<Mutex<Option<Instant>>>,
) {
    std::thread::spawn(move || {
        let mut 输出 = io::stdout().lock();
        let 结果 = (|| -> io::Result<()> {
            while let Some(行) = 接收.blocking_recv() {
                字节.fetch_sub(写出一行(&mut 输出, &进度, 行)?, Ordering::AcqRel);
            }
            Ok(())
        })();
        let _ = 完成.send(结果.map_err(|_| ()));
    });
}

fn 输出(
    发送: &mpsc::Sender<待输出行>,
    字节: &AtomicUsize,
    消息: Value,
) -> Result<(), &'static str> {
    排队输出(发送, 字节, 消息, None)
}

fn 排队输出(
    发送: &mpsc::Sender<待输出行>,
    字节: &AtomicUsize,
    消息: Value,
    刷新后确认: Option<Box<dyn FnOnce() + Send>>,
) -> Result<(), &'static str> {
    let 行 = serde_json::to_vec(&消息).map_err(|_| "output encoding failed")?;
    let 大小 = 行.len();
    let mut 当前 = 字节.load(Ordering::Acquire);
    loop {
        let 新值 = 当前
            .checked_add(大小)
            .filter(|n| *n <= 输出字节上限)
            .ok_or("output backlog too large")?;
        match 字节.compare_exchange_weak(当前, 新值, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => break,
            Err(值) => 当前 = 值,
        }
    }
    if 发送
        .try_send(待输出行 {
            内容: 行,
            刷新后确认,
        })
        .is_err()
    {
        字节.fetch_sub(大小, Ordering::AcqRel);
        return Err("output unavailable or backlog full");
    }
    Ok(())
}

fn 解析目标参数(消息: &Value) -> Result<目标启动参数, String> {
    let 对象 = 消息.as_object().ok_or("invalid goal command")?;
    if 对象.len() != 6 {
        return Err("invalid goal command".into());
    }
    let 字符串 = |键: &str| {
        对象
            .get(键)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| format!("invalid {键}"))
    };
    let 操作 = 字符串("operationId")?;
    let 线程 = 字符串("threadId")?;
    let 动作 = 对象
        .get("action")
        .and_then(Value::as_object)
        .ok_or("invalid action")?;
    let 动作 = match 动作.get("type").and_then(Value::as_str) {
        Some("get") if 动作.len() == 1 => 目标操作::获取,
        Some("prepare") if 动作.len() == 1 => 目标操作::准备,
        Some("recover") if 动作.len() == 1 => 目标操作::恢复跟踪,
        Some("set") if 动作.len() == 2 => 目标操作::设置 {
            objective: 动作
                .get("objective")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or("invalid objective")?
                .to_owned(),
        },
        _ => return Err("invalid action".into()),
    };
    let 超时 = |键: &str| {
        对象
            .get(键)
            .and_then(Value::as_u64)
            .filter(|n| *n > 0)
            .map(Duration::from_millis)
            .ok_or_else(|| format!("invalid {键}"))
    };
    Ok(目标启动参数 {
        操作,
        线程,
        动作,
        请求超时: 超时("requestTimeoutMs")?,
        完成超时: 对象
            .get("completionTimeoutMs")
            .and_then(Value::as_u64)
            .map(Duration::from_millis)
            .ok_or("invalid completionTimeoutMs")?,
    })
}

fn 解析目标运行参数(消息: &Value) -> Result<目标准备参数, String> {
    let 对象 = 消息.as_object().ok_or("invalid goal run command")?;
    if 对象.len() != 11 && 对象.len() != 12 {
        return Err("invalid goal run command".into());
    }
    let mut 基础 = 对象.clone();
    let 复用已加载 = match 基础.remove("reuseLoaded") {
        None => false,
        Some(Value::Bool(值)) => 值,
        _ => return Err("invalid reuseLoaded".into()),
    };
    for 键 in [
        "resumeParams",
        "settingsParams",
        "model",
        "modelProvider",
        "reasoningEffort",
    ] {
        基础.remove(键).ok_or("missing goal run parameter")?;
    }
    let 启动 = 解析目标参数(&Value::Object(基础))?;
    if !matches!(启动.动作, 目标操作::获取 | 目标操作::设置 { .. }) {
        return Err("invalid goal run action".into());
    }
    let 字符串 = |键: &str| {
        对象
            .get(键)
            .and_then(Value::as_str)
            .filter(|值| !值.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| format!("invalid {键}"))
    };
    let 强度 = match 对象.get("reasoningEffort") {
        Some(Value::Null) => None,
        Some(Value::String(值)) if !值.is_empty() => Some(值.clone()),
        _ => return Err("invalid reasoningEffort".into()),
    };
    Ok(目标准备参数 {
        启动,
        恢复参数: 对象["resumeParams"].clone(),
        设置参数: 对象["settingsParams"].clone(),
        模型: 字符串("model")?,
        供应商: 字符串("modelProvider")?,
        强度,
        复用已加载,
    })
}

fn 解析恢复参数(
    消息: &Value
) -> Result<(String, 恢复参数, Duration, Duration), String> {
    let 对象 = 消息.as_object().ok_or("invalid goal resume command")?;
    if 对象.len() != 9 {
        return Err("invalid goal resume command".into());
    }
    let 字符串 = |键: &str| {
        对象
            .get(键)
            .and_then(Value::as_str)
            .filter(|值| !值.is_empty() && 值.len() <= 1024)
            .map(str::to_owned)
            .ok_or_else(|| format!("invalid {键}"))
    };
    let 操作 = 字符串("operationId")?;
    let 线程 = 字符串("threadId")?;
    let 模型 = 字符串("model")?;
    let 供应商 = 字符串("modelProvider")?;
    let 强度 = match 对象.get("reasoningEffort") {
        Some(Value::Null) => None,
        Some(Value::String(值)) if !值.is_empty() => Some(值.clone()),
        _ => return Err("invalid reasoningEffort".into()),
    };
    let mut 会话参数 = 对象
        .get("resumeParams")
        .and_then(Value::as_object)
        .cloned()
        .ok_or("invalid resumeParams")?;
    for (键, 预期) in [
        ("threadId", &线程),
        ("model", &模型),
        ("modelProvider", &供应商),
    ] {
        if let Some(值) = 会话参数.remove(键)
            && 值.as_str() != Some(预期.as_str())
        {
            return Err("invalid resumeParams".into());
        }
    }
    let 请求超时 = 对象
        .get("requestTimeoutMs")
        .and_then(Value::as_u64)
        .filter(|值| *值 > 0)
        .map(Duration::from_millis)
        .ok_or("invalid requestTimeoutMs")?;
    let 完成超时 = 对象
        .get("completionTimeoutMs")
        .and_then(Value::as_u64)
        .map(Duration::from_millis)
        .ok_or("invalid completionTimeoutMs")?;
    Ok((
        操作,
        恢复参数 {
            线程,
            模型,
            供应商,
            强度,
            会话参数,
        },
        请求超时,
        完成超时,
    ))
}

fn 转换目标事件(
    事件: 目标控制事件, 用时: Option<Duration>
) -> (String, String, bool, Value) {
    match 事件 {
        目标控制事件::轮次开始 {
            操作, 线程, 轮次
        } => (
            线程,
            操作,
            false,
            json!({"type":"turnStarted","turnId":轮次}),
        ),
        目标控制事件::短轮次诊断 { 操作, 线程, .. } => (
            线程,
            操作,
            false,
            json!({"type":"shortTurnDiagnostic", "code":"GOAL_SHORT_TURN_DIAGNOSTIC"}),
        ),
        目标控制事件::目标变化 {
            操作,
            线程,
            目标,
            已清除,
            来源,
            轮次,
        } => (
            线程,
            操作,
            false,
            json!({"type":"changed","goal":目标,"cleared":已清除,"source":match 来源 { 目标更新来源::通知 => "notification", 目标更新来源::快照 => "snapshot" },"turnId":轮次}),
        ),
        目标控制事件::消息 {
            操作,
            线程,
            标识,
            内容,
            阶段,
        } => (
            线程,
            操作,
            false,
            json!({"type":"message","itemId":标识,"text":内容,"phase":阶段}),
        ),
        目标控制事件::结果 {
            操作,
            线程,
            状态,
            轮次,
            轮次状态,
            目标,
            文本,
        } => {
            let (结果状态, 错误) = match (状态.as_str(), 轮次状态.as_deref()) {
                ("complete", _) => ("completed", None),
                ("cleared", _) => ("interrupted", Some("Goal cleared".to_owned())),
                ("paused", Some("interrupted")) => ("interrupted", Some("Goal paused".to_owned())),
                ("paused", Some("completed")) => ("completed", None),
                ("paused", Some("failed")) => (
                    "failed",
                    Some("Turn failed while Goal was paused".to_owned()),
                ),
                ("paused", _) => (
                    "failed",
                    Some("Paused Goal turn status is unknown".to_owned()),
                ),
                ("blocked" | "usageLimited" | "budgetLimited", _) => {
                    ("failed", Some(format!("Goal ended with status {状态}")))
                }
                _ => {
                    return (
                        线程,
                        操作,
                        true,
                        json!({"type":"failure","message":"Unknown Goal terminal status"}),
                    );
                }
            };
            let mut 结果 = json!({"threadId":线程,"text":文本,"status":结果状态});
            if let Some(轮次) = &轮次 {
                结果["turnId"] = json!(轮次);
            }
            if let Some(错误) = 错误 {
                结果["error"] = json!(错误);
            }
            if let Some(用时) = 用时 {
                结果["durationMs"] = json!(u64::try_from(用时.as_millis()).unwrap_or(u64::MAX));
            }
            (
                线程,
                操作,
                true,
                json!({"type":"result","result":结果,"goalStatus":状态,"turnStatus":轮次状态,"goal":目标}),
            )
        }
        目标控制事件::失败 {
            操作,
            线程,
            代码,
            原因,
            结果未知,
        } => (
            线程,
            操作,
            true,
            json!({"type":"failure","code":代码.as_str(),"message":原因,"outcomeUnknown":结果未知,"action":if 结果未知 {"holdQueue"} else {"retainTask"}}),
        ),
        目标控制事件::可重试错误 {
            操作, 线程, 参数
        } => (
            线程,
            操作,
            false,
            json!({"type":"retryableError","params":参数,"retryStatus":上游重试状态(&参数, true)}),
        ),
        目标控制事件::上游错误 {
            操作, 线程, 参数
        } => {
            let 消息 = 参数
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| 参数.pointer("/error/message").and_then(Value::as_str))
                .or_else(|| 参数.get("additionalDetails").and_then(Value::as_str))
                .or_else(|| 参数.get("additional_details").and_then(Value::as_str))
                .unwrap_or("Codex app-server reported an error");
            (
                线程,
                操作,
                true,
                json!({"type":"upstreamError","code":"CODEX_THREAD_GOAL_FAILED","message":消息,"params":参数,"retryStatus":上游重试状态(&参数, false),"outcomeUnknown":true,"action":"holdQueue"}),
            )
        }
        目标控制事件::上游 { .. }
        | 目标控制事件::服务端请求 { .. }
        | 目标控制事件::恢复配置 { .. }
        | 目标控制事件::轮次响应 { .. }
        | 目标控制事件::协调响应 { .. } => {
            unreachable!("上游事件单独转发")
        }
    }
}

struct 跟踪 {
    操作: String,
    代次: u64,
    开始: Instant,
    诊断: 短轮次诊断,
}

struct 目标准备任务 {
    操作: String,
    代次: u64,
    字节: usize,
    句柄: tokio::task::JoinHandle<()>,
    暂停就绪: Option<tokio::sync::watch::Sender<bool>>,
}

struct 运行租约 {
    守卫: Arc<RunningGuard>,
    监督: tokio::task::JoinHandle<()>,
    已终态: bool,
    准备完成: bool,
    待交付: Option<Value>,
}

struct 恢复跟踪 {
    服务: 目标协调服务,
    结果: Option<恢复结果<Arc<目标租约>, 真实跟踪守卫>>,
    已终态: bool,
}

struct 租约检查引用 {
    守卫: Option<Arc<RunningGuard>>,
    已释放: Arc<tokio::sync::Notify>,
}

enum 获取协调错误 {
    运行租约(GuardError),
    协调服务,
    工具配对已隔离,
}

async fn 获取运行协调(
    根: PathBuf,
    线程: String,
    已释放: Arc<tokio::sync::Notify>,
) -> Result<(Arc<RunningGuard>, 目标协调服务), 获取协调错误> {
    let 获取根 = 根.clone();
    let 获取线程 = 线程.clone();
    let 守卫 = tokio::task::spawn_blocking(move || {
        if 多会话配对协调器::检查持久化隔离(&获取根, &获取线程) {
            return Err(获取协调错误::工具配对已隔离);
        }
        RunningGuard::acquire(&获取根, &获取线程).map_err(获取协调错误::运行租约)
    })
    .await
    .map_err(|_| 获取协调错误::协调服务)??;
    持有运行协调(根, 线程, 守卫, 已释放).await
}

async fn 持有运行协调(
    根: PathBuf,
    线程: String,
    守卫: RunningGuard,
    已释放: Arc<tokio::sync::Notify>,
) -> Result<(Arc<RunningGuard>, 目标协调服务), 获取协调错误> {
    tokio::task::spawn_blocking(move || {
        let 守卫 = Arc::new(守卫);
        let 服务 = 目标协调服务::持守卫获取(根, 线程, 守卫.clone(), 已释放)
            .map_err(|_| 获取协调错误::协调服务)?;
        Ok((守卫, 服务))
    })
    .await
    .map_err(|_| 获取协调错误::协调服务)?
}

async fn 核对未知恢复(
    控制: 目标控制器,
    根: PathBuf,
    线程: String,
    超时: Duration,
    已释放: Arc<tokio::sync::Notify>,
) -> Result<(Value, Arc<RunningGuard>, 目标协调服务), &'static str> {
    let 协调根 = 根.clone();
    let 协调线程 = 线程.clone();
    let 守卫 = tokio::task::spawn_blocking(move || {
        RunningGuard::acquire_existing_for_reconciliation(&协调根, &协调线程)
    })
    .await
    .map_err(|_| "ownership task failed")?
    .map_err(|错误| match 错误 {
        GuardError::OutcomeUnknown => "previous outcome is still unknown",
        GuardError::Lease(_) => "running lease unavailable",
        GuardError::Store(_) => "unknown marker unavailable",
        GuardError::Unavailable => "running lease cannot be reconciled",
    })?;
    let (核对, 守卫) = 控制
        .核对恢复状态(&根, 线程.clone(), 守卫, 超时)
        .await
        .map_err(|错误| match 错误 {
            恢复请求错误::租约失权 => "running lease lost during reconciliation",
            恢复请求错误::结果未知 => "official state remains unknown",
            恢复请求错误::快照无效 => "official thread or Goal snapshot is invalid",
            恢复请求错误::目标缺失 => "official Goal is missing",
            恢复请求错误::已关闭 => "controller closed during reconciliation",
            _ => "reconciliation request unavailable",
        })?;
    let (守卫, 服务) = 持有运行协调(根, 线程, 守卫, 已释放)
        .await
        .map_err(|_| "recovery coordination cannot acquire the reconciled ownership")?;
    Ok((核对, 守卫, 服务))
}

impl Drop for 租约检查引用 {
    fn drop(&mut self) {
        drop(self.守卫.take());
        self.已释放.notify_one();
    }
}

async fn 尝试结算租约(
    租约: &mut HashMap<String, 运行租约>,
    线程: &str,
) -> Result<Option<Value>, &'static str> {
    let Some(项) = 租约.get(线程) else {
        return Ok(None);
    };
    if !项.已终态 || !项.准备完成 {
        return Ok(None);
    }
    let 检查守卫 = 项.守卫.clone();
    tokio::task::spawn_blocking(move || 检查守卫.check())
        .await
        .map_err(|_| "Goal running lease check failed")?
        .map_err(|_| "Goal running lease lost")?;
    let 项 = 租约.get(线程).expect("lease must exist");
    if Arc::strong_count(&项.守卫) != 1 {
        return Ok(None);
    }
    let 项 = 租约.remove(线程).expect("lease must exist");
    项.监督.abort();
    let 守卫 =
        Arc::try_unwrap(项.守卫).map_err(|_| "Goal lease settlement lost exclusive ownership")?;
    tokio::task::spawn_blocking(move || 守卫.resolve())
        .await
        .map_err(|_| "Goal lease settlement failed")?
        .map_err(|_| "Goal lease settlement failed")?;
    Ok(项.待交付)
}

async fn 交付已结算租约(
    租约: &mut HashMap<String, 运行租约>,
    线程: &str,
    活动: &mut HashMap<String, 跟踪>,
    隔离: &mut 原始隔离,
    发送: &mpsc::Sender<待输出行>,
    字节: &AtomicUsize,
) -> Result<(), &'static str> {
    if let Some(项) = 租约.get_mut(线程)
        && let Some(帧) = &项.待交付
        && !活动.get(线程).is_some_and(|跟踪| {
            帧["operationId"] == 跟踪.操作
                && 帧["generation"]
                    .as_str()
                    .and_then(|值| 值.parse::<u64>().ok())
                    == Some(跟踪.代次)
        })
    {
        项.待交付 = None;
        项.已终态 = false;
    }
    match 尝试结算租约(租约, 线程).await {
        Ok(Some(帧)) => {
            活动.remove(线程);
            输出(发送, 字节, 帧)?;
        }
        Ok(None) => {}
        Err(_) => {
            隔离.标记未知(Some(线程.to_owned()));
            if let Some(项) = 租约.remove(线程) {
                项.监督.abort();
            }
            if let Some(跟踪) = 活动.remove(线程) {
                输出(
                    发送,
                    字节,
                    json!({"type":"goal/event","operationId":跟踪.操作,"threadId":线程,"generation":跟踪.代次.to_string(),"event":{"type":"upstreamError","code":"CODEX_THREAD_GOAL_OUTCOME_UNKNOWN","outcomeUnknown":true,"action":"holdQueue","message":"Goal lease settlement failed; outcome unknown"}}),
                )?;
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct 原始隔离 {
    待确认: Vec<(Value, Option<String>, bool)>,
    不确定: HashSet<String>,
    重试配置失效: HashSet<String>,
    只读中: HashSet<String>,
    全局不确定: bool,
    创建预留: bool,
}

impl 原始隔离 {
    fn 可跟踪(&self, 线程: &str) -> bool {
        !self.创建预留
            && !self.全局不确定
            && !self.不确定.contains(线程)
            && !self.重试配置失效.contains(线程)
            && !self.只读中.contains(线程)
            && !self
                .待确认
                .iter()
                .any(|(_, 目标, _)| 目标.as_deref().is_none_or(|目标| 目标 == 线程))
    }

    fn 结束(&mut self, 编号: &Value) -> Option<(Option<String>, bool)> {
        self.待确认
            .iter()
            .position(|(id, _, _)| id == 编号)
            .map(|位置| {
                let (_, 线程, 只读) = self.待确认.swap_remove(位置);
                (线程, 只读)
            })
    }

    fn 取消(&mut self, 编号: &Value) {
        if let Some((线程, false)) = self.结束(编号) {
            self.标记未知(线程);
        }
    }

    fn 标记未知(&mut self, 线程: Option<String>) {
        if let Some(线程) = 线程 {
            self.不确定.insert(线程);
        } else {
            self.全局不确定 = true;
        }
    }
}

struct 创建预留 {
    操作: String,
    截止: tokio::time::Instant,
}

fn 恢复错误(错误: 恢复请求错误) -> Value {
    let 代码 = match 错误 {
        恢复请求错误::租约失权 => "GOAL_RECOVERY_LEASE_LOST",
        恢复请求错误::目标缺失 => "CODEX_THREAD_GOAL_MISSING",
        恢复请求错误::不支持 => "GOAL_RECOVERY_UNSUPPORTED",
        恢复请求错误::拒绝 => "CODEX_THREAD_GOAL_FAILED",
        恢复请求错误::结果未知 => "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN",
        恢复请求错误::快照无效 => "GOAL_RECOVERY_INVALID_SNAPSHOT",
        恢复请求错误::不可用 => "GOAL_RECOVERY_UNAVAILABLE",
        恢复请求错误::已关闭 => "GOAL_RECOVERY_CLOSED",
    };
    json!({"code":代码,"message":错误.to_string()})
}

// 只导出稳定分类；操作系统错误可能包含敏感路径或凭据。
fn 清理帧(报告: Option<&CleanupReport>) -> Value {
    let 失败 = 报告.is_some_and(|报告| {
        报告.root_wait_error.is_some() || matches!(报告.tree, TreeCleanup::Failed { .. })
    });
    if 失败 {
        json!({"type":"cleanup","status":"failed","code":"PROCESS_CLEANUP_FAILED"})
    } else {
        json!({"type":"cleanup","status":"unknown","code":"PROCESS_CLEANUP_UNKNOWN"})
    }
}

fn 关闭成功(协议成功: bool, 报告: Option<&CleanupReport>) -> bool {
    协议成功
        && 报告.is_some_and(|报告| {
            报告.root_status.is_some()
                && 报告.root_wait_error.is_none()
                && !matches!(报告.tree, TreeCleanup::Failed { .. })
        })
}

async fn 运行(
    配置: 配置,
    mut 输入: mpsc::Receiver<Result<Value, &'static str>>,
    输出队列: &mpsc::Sender<待输出行>,
    字节: &AtomicUsize,
    输出结束: &mut oneshot::Receiver<Result<(), ()>>,
    输出停滞: &mut oneshot::Receiver<()>,
    输出状态: &mut 输出状态,
) -> Result<bool, String> {
    let 进程 = AppServerProcess::启动并配置_bash_钩子(
        &配置.codex,
        &配置.cwd,
        配置.home.as_deref(),
        配置.hook.as_deref(),
    )
    .await
    .map_err(|e| e.to_string())?;
    // 从初始化起由控制器消费全部有序项；空位只推进水位，不转发。
    let (连接, 上游) = Codex连接::启动带空位(进程);
    let (控制, mut 事件流) = 目标控制器::启动(连接.clone(), 上游);
    let mut 初始化请求: Option<Value> = None;
    let mut 初始化成功 = false;
    let mut 已初始化 = false;
    let mut 活动 = HashMap::<String, 跟踪>::new();
    let mut 停止中 = HashSet::<String>::new();
    let (停止发送, mut 停止接收) =
        mpsc::channel::<(String, String, Option<u64>, Result<bool, String>)>(64);
    let mut 准备任务 = HashMap::<String, 目标准备任务>::new();
    let mut 运行租约表 = HashMap::<String, 运行租约>::new();
    let mut 恢复跟踪表 = HashMap::<String, 恢复跟踪>::new();
    let mut 运行协调表 = HashMap::<String, 目标协调服务>::new();
    let (恢复完成发送, mut 恢复完成接收) = mpsc::channel::<(
        String,
        String,
        u64,
        Result<恢复结果<Arc<目标租约>, 真实跟踪守卫>, 编排错误>,
    )>(8);
    let 租约引用已释放 = Arc::new(tokio::sync::Notify::new());
    let (失权发送, mut 失权接收) = mpsc::channel::<(String, String, u64)>(64);
    let mut 准备字节 = 0_usize;
    let (准备发送, mut 准备接收) = mpsc::channel::<(String, String, u64, Result<u64, String>)>(8);
    let mut 已用目标操作 = HashSet::<String>::new();
    let mut 上游已结束 = false;
    let mut 关闭任务 = None;
    let mut 退出成功 = None;
    let mut 事件已结束 = false;
    let (恢复发送, mut 恢复接收) = mpsc::channel::<(String, Value)>(64);
    let mut 恢复请求编号 = HashSet::<String>::new();
    let 独立读取额度 = Arc::new(tokio::sync::Semaphore::new(8));
    let kody服务 = Arc::new(Kody服务::default().使用后台评论回执());
    输出状态.审查服务 = Some(kody服务.clone());
    let (kody发送, mut kody接收) = mpsc::channel::<Kody响应>(8);
    let mut kody预算 = 在途命令预算::default();
    let mut kody请求编号 = HashSet::<String>::new();
    let mut kody接受请求 = true;
    let mut kody会话队列 = Kody会话排队::default();
    let mut 命令预算 = 在途命令预算::default();
    #[cfg(test)]
    if 配置.测试闸门.is_some()
        && let Ok(值) = std::env::var("TWINNY_TEST_COMMAND_BUDGET")
    {
        命令预算.上限 = 值.parse().expect("test command budget");
    }
    let mut 暂停守卫表 = HashMap::<String, (目标协调服务, Arc<RunningGuard>)>::new();
    let (协调失败发送, mut 协调失败接收) = mpsc::channel::<()>(64);
    let mut 轮次帧 = HashMap::<String, Value>::new();
    let mut 待输出恢复响应 = VecDeque::<(String, Value)>::new();
    // Tickets distinguish successive uses of the same client ID.
    let mut 原始请求 = HashMap::<u64, (Value, u64)>::new();
    let mut 原始隔离 = 原始隔离::default();
    let mut 待核对新会话 = Vec::<(Value, 待核对重试配置)>::new();
    let mut 重试清理任务 = tokio::task::JoinSet::<bool>::new();
    let mut 待交付清理 = HashMap::<tokio::task::Id, 待交付重试冲突>::new();
    let mut 配对协调 = codex主目录(&配置)
        .map(多会话配对协调器::新建带持久化目录)
        .unwrap_or_else(多会话配对协调器::新建);
    let mut 创建 = None::<创建预留>;
    let mut 最大票据 = 0_u64;
    let mut 取消待交付 = HashSet::<u64>::new();
    let mut 待处理输入 = None;
    let mut 待重放输入 = None;
    let mut 已检查结果 = None;
    let mut 检查中: Option<原始检查> = None;
    let 检查名额 = Arc::new(tokio::sync::Semaphore::new(1));
    let 重试配置名额 = Arc::new(tokio::sync::Semaphore::new(1));
    let 结果 = '运行: loop {
        let kody已关停 = !kody接受请求
            || 关闭任务.is_some()
            || 退出成功.is_some()
            || 事件已结束
            || 上游已结束;
        if kody已关停
            && let Err(e) = 关停审查队列(
                &mut kody会话队列,
                &mut kody请求编号,
                &mut kody预算,
                输出队列,
                字节,
            )
        {
            break '运行 Err(e.into());
        }
        if 创建.is_some() && 原始隔离.待确认.is_empty() {
            let 预留 = 创建.take().expect("creation reservation");
            let 原因 = if 原始隔离.全局不确定 || !原始隔离.不确定.is_empty() {
                "raw request outcome is unknown"
            } else if tokio::time::Instant::now() >= 预留.截止 {
                "thread creation reservation timed out"
            } else if 关闭任务.is_some() || 退出成功.is_some() || 事件已结束 || 上游已结束
            {
                "connection is closing"
            } else {
                // Creation remains disabled until exclusive ownership is established.
                "thread creation is unavailable"
            };
            原始隔离.创建预留 = false;
            if let Err(e) = 输出(
                输出队列,
                字节,
                json!({"type":"goal/rejected","operationId":预留.操作,"message":原因}),
            ) {
                break Err(e.into());
            }
            continue;
        }
        // 控制器在完成请求前已将水位内事件加入同一队列。先消费队列，
        // 不能把入队当作调用侧已处理；输入仍需公平调度以便回复审批。
        if 事件流.is_empty()
            && 待输出恢复响应
                .front()
                .is_none_or(|(_, 值)| 值["type"] != "goal/turnResponse" || 事件已结束)
            && let Some((编号, 值)) = 待输出恢复响应.pop_front()
        {
            恢复请求编号.remove(&编号);
            命令预算.释放(&编号);
            if 值["type"] == "goal/readResponse"
                && let Some(线程) = 值["threadId"].as_str()
            {
                原始隔离.只读中.remove(线程);
            }
            if 值["type"] == "goal/turnResponse" {
                轮次帧.remove(&编号);
            }
            if 值["type"] == "goal/turnResponse"
                && 值["error"]["code"] == "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"
                && let Some(线程) = 值["threadId"].as_str()
            {
                原始隔离.标记未知(Some(线程.to_owned()));
            }
            if 值["command"] == "goal/recoveryLeaseLost"
                && 值["result"]["tracked"] == true
                && let (Some(线程), Some(操作)) =
                    (值["threadId"].as_str(), 值["operationId"].as_str())
                && 活动.get(线程).is_some_and(|项| 项.操作 == 操作)
            {
                活动.remove(线程);
            }
            if let Err(e) = 输出(输出队列, 字节, 值) {
                break Err(e.into());
            }
            if 事件已结束 && 恢复请求编号.is_empty() {
                break match 退出成功 {
                    Some(true) => Ok(()),
                    Some(false) => Err("upstream exited unsuccessfully".into()),
                    None if 关闭任务.is_some() => Ok(()),
                    None => Err("controller stopped; outcome unknown".into()),
                };
            }
            continue;
        }
        let 等待检查 = 检查中.is_some();
        tokio::select! {
            Some(返回) = 重试清理任务.join_next_with_id(), if !重试清理任务.is_empty() => {
                let (任务, 清理已确认) = match 返回 {
                    Ok(结果) => 结果,
                    Err(错误) => (错误.id(), false),
                };
                if let Some(响应) = 待交付清理.remove(&任务)
                    && let Err(e) = 输出(输出队列, 字节, 响应.响应(清理已确认))
                { break Err(e.into()); }
            },
            结果 = async { 检查中.as_mut().expect("check pending").结果.as_mut().await }, if 检查中.is_some() => {
                let 检查 = 检查中.take().expect("check pending");
                已检查结果 = Some(结果);
                待重放输入 = Some(Some(Ok(检查.消息)));
            },
            _ = 租约引用已释放.notified() => {
                let 线程: Vec<_> = 运行租约表.keys().cloned().collect();
                for 线程 in 线程 {
                    if let Err(e) = 交付已结算租约(&mut 运行租约表, &线程, &mut 活动, &mut 原始隔离, 输出队列, 字节).await { break '运行 Err(e.into()); }
                }
            },
            _ = async { tokio::time::sleep_until(创建.as_ref().expect("reservation").截止).await }, if 创建.is_some() => {
                let 预留 = 创建.take().expect("creation reservation");
                原始隔离.创建预留 = false;
                if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":预留.操作,"message":"thread creation reservation timed out"})) { break Err(e.into()); }
            },
            _ = &mut *输出结束 => { 输出状态.已结束 = true; break Err("output closed".to_owned()); },
            Some(()) = 协调失败接收.recv() => break Err("Goal coordination response could not be delivered; outcome unknown".into()),
            通知 = &mut *输出停滞 => break Err(输出停滞原因(通知, &mut 输出状态.已确认停滞)),
            事件 = 事件流.recv(), if !事件已结束 => match 事件 {
                Some(目标控制事件::上游 { 事件: AppServerEvent::Response(响应), .. }) => {
                    let 待核对 = 待核对新会话.iter().position(|(编号, _)| 响应.get("id") == Some(编号))
                        .map(|位置| 待核对新会话.swap_remove(位置));
                    let 票据 = 响应.get("id").and_then(|请求编号| 原始请求.iter().find(|(_, (原编号, _))| 原编号 == 请求编号).map(|(票据, _)| *票据));
                    if let Some(票据) = &票据 { 原始请求.remove(票据); }
                    if 票据.is_some_and(|ticket| 取消待交付.remove(&ticket)) {
                        if let Some(请求编号) = 响应.get("id") { 原始隔离.结束(请求编号); }
                        continue;
                    }
                    if 初始化请求.as_ref().is_some_and(|id| 响应.get("id") == Some(id)) {
                        初始化成功 = 响应.get("result").is_some() && 响应.get("error").is_none();
                        初始化请求 = None;
                    }
                    if let Some((编号, 待核对)) = 待核对
                        && 响应.get("error").is_none()
                    {
                        let 服务 = Codex重试配置::从规范目录创建(&连接, 待核对.配置域, &待核对.工作目录);
                        let 一致 = tokio::time::timeout(写入超时, 服务.核对新会话配置(待核对.凭证, 重试配置名额.clone())).await;
                        if !matches!(一致, Ok(Ok(true))) {
                            let 新会话 = 响应.pointer("/result/thread/id").and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned);
                            if let Some(新会话) = &新会话 { 原始隔离.重试配置失效.insert(新会话.clone()); }
                            // 上游响应已完成，单独保留客户端的响应编号。只有失效会话需要继续隔离。
                            原始隔离.结束(&编号);
                            let 已隔离会话 = 新会话.clone();
                            let 清理连接 = 连接.clone();
                            let 任务 = 重试清理任务.spawn(async move {
                                if let Some(新会话) = &新会话 {
                                    let 清理 = tokio::time::timeout(写入超时, 清理连接.请求("thread/unsubscribe", json!({"threadId":新会话}))).await;
                                    matches!(清理, Ok(Ok(结果)) if matches!(结果.get("status").and_then(Value::as_str), Some("unsubscribed" | "notLoaded")))
                                } else { false }
                            });
                            待交付清理.insert(任务.id(), 待交付重试冲突 { 请求编号: 编号, 票据, 已隔离会话 });
                            continue;
                        }
                    }
                    if let Some(请求编号) = 响应.get("id") { 原始隔离.结束(请求编号); }
                    let mut 帧 = json!({"type":"upstream","message":响应});
                    if let Some(票据) = 票据 { 帧["ticket"] = json!(票据); }
                    if let Err(e) = 输出(输出队列, 字节, 帧) { break Err(e.into()); }
                },
                Some(目标控制事件::上游 { 事件: AppServerEvent::ServerRequest(v), .. })
                | Some(目标控制事件::服务端请求 { 请求: v, .. }) => {
                    配对协调.记录服务端请求(&v);
                    if let Err(e) = 输出(输出队列, 字节, json!({"type":"upstream","message":v})) { break Err(e.into()); }
                },
                Some(目标控制事件::上游 { 事件: AppServerEvent::Notification(v) | AppServerEvent::Message(v), .. }) => {
                    if v["method"] == "thread/started"
                        && v.pointer("/params/thread/id").and_then(Value::as_str).is_some_and(|线程| 原始隔离.重试配置失效.contains(线程)) {
                        continue;
                    }
                    if v.get("id").is_some() && v.get("method").is_some() {
                        配对协调.记录服务端请求(&v);
                    } else {
                        配对协调.记录通知(&v);
                    }
                    if v["method"] == "turn/completed"
                        && let (Some(线程), Some(轮次), Some(状态)) = (
                            v.pointer("/params/threadId").and_then(Value::as_str),
                            v.pointer("/params/turn/id").and_then(Value::as_str),
                            v.pointer("/params/turn/status").and_then(Value::as_str),
                        )
                        && let Some(项) = 活动.get_mut(线程) {
                        项.诊断.结束轮次(轮次, 状态);
                    }
                    if let Err(e) = 输出(输出队列, 字节, json!({"type":"upstream","message":v})) { break Err(e.into()); }
                },
                Some(目标控制事件::上游 { 事件: AppServerEvent::Stderr(s), .. }) => {
                    if let Err(e) = 输出(输出队列, 字节, json!({"type":"stderr","message":s})) { break Err(e.into()); }
                },
                Some(目标控制事件::上游 { 事件: AppServerEvent::StderrClosed, .. }) => {},
                Some(目标控制事件::上游 { 事件: AppServerEvent::StdoutClosed, .. }) => {
                    配对协调.记录传输中断();
                },
                Some(目标控制事件::上游 { 事件: AppServerEvent::Exited(status), .. }) => {
                    配对协调.记录传输中断();
                    if let Err(输出错误) = 交付退出前的重试冲突(&mut 重试清理任务, &mut 待交付清理, 输出队列, 字节) {
                        break Err(输出错误.into());
                    }
                    if let Err(e) = 输出(输出队列, 字节, json!({"type":"exit","code":status.code()})) { break Err(e.into()); }
                    退出成功 = Some(status.success());
                },
                Some(目标控制事件::协调响应 { 帧 }) => {
                    if let Some(编号) = 帧["requestId"].as_str() { 恢复请求编号.remove(编号); 命令预算.释放(编号); }
                    if matches!(帧["type"].as_str(), Some("goal/pauseResponse" | "goal/updateResponse" | "goal/clearResponse")) && 帧["error"]["outcomeUnknown"] == true
                        && let Some(线程) = 帧["threadId"].as_str() {
                        原始隔离.标记未知(Some(线程.to_owned()));
                        if let Some(项) = 运行租约表.get_mut(线程) { 项.待交付 = None; 项.已终态 = false; }
                        活动.remove(线程);
                    }
                    if let Some(编号) = 帧["requestId"].as_str() { 暂停守卫表.remove(编号); 租约引用已释放.notify_one(); }
                    if let Err(e) = 输出(输出队列, 字节, 帧) { break Err(e.into()); }
                },
                Some(目标控制事件::轮次响应 { 编号, 结果 }) => {
                    let Some(mut 帧) = 轮次帧.remove(&编号) else { break Err("unknown turn response".into()); };
                    恢复请求编号.remove(&编号);
                    命令预算.释放(&编号);
                    match 结果 {
                        Ok(值) => 帧["result"] = 值,
                        Err(错误) => {
                            if 错误 == 恢复请求错误::结果未知 && let Some(线程) = 帧["threadId"].as_str() {
                                原始隔离.标记未知(Some(线程.to_owned()));
                            }
                            帧["error"] = 恢复错误(错误);
                        }
                    }
                    if let Err(e) = 输出(输出队列, 字节, 帧) { break Err(e.into()); }
                },
                Some(目标控制事件::恢复配置 { 操作, 线程, 配置 }) => {
                    if let Some(项) = 活动.get_mut(&线程).filter(|项| 项.操作 == 操作) {
                        项.诊断.记录恢复响应(&线程, &json!({"thread":{"id":线程}, "model":配置["confirmedModel"], "modelProvider":配置["confirmedProvider"]}));
                        项.诊断.记录网络(网络证据::收到上游响应);
                    }
                },
                Some(事件) => {
                    let 官方终态 = matches!(&事件, 目标控制事件::结果 { .. });
                    match &事件 {
                        目标控制事件::目标变化 { 线程, 操作, 来源: 目标更新来源::快照, .. } => {
                            if let Some(项) = 活动.get_mut(线程).filter(|项| &项.操作 == 操作) {
                                项.诊断.记录网络(网络证据::收到上游响应);
                            }
                        }
                        目标控制事件::短轮次诊断 { 线程, 操作, 最近轮次 } => {
                            if let Some(项) = 活动.get_mut(线程).filter(|项| &项.操作 == 操作) {
                                项.诊断.记录轮次(最近轮次);
                            }
                        }
                        目标控制事件::轮次开始 { 线程, 操作, 轮次 } => {
                            if let Some(项) = 活动.get_mut(线程).filter(|项| &项.操作 == 操作) {
                                项.诊断.开始轮次(轮次);
                            }
                        }
                        目标控制事件::可重试错误 { 线程, 操作, 参数 } => {
                            if let Some(项) = 活动.get_mut(线程).filter(|项| &项.操作 == 操作) {
                                项.诊断.记录上游可重试错误(参数);
                            }
                        }
                        _ => {}
                    }
                    let 用时 = match &事件 {
                        目标控制事件::结果 { 线程, 操作, .. } => 活动.get(线程).filter(|项| &项.操作 == 操作).map(|项| 项.开始.elapsed()),
                        _ => None,
                    };
                    let (线程, 操作, 已结束, mut 内容) = 转换目标事件(事件, 用时);
                    let Some(跟踪) = 活动.get(&线程).filter(|项| 项.操作 == 操作) else { continue; };
                    let 代次 = 跟踪.代次;
                    if 内容["outcomeUnknown"] == true {
                        原始隔离.标记未知(Some(线程.clone()));
                    }
                    if 内容["type"] == "shortTurnDiagnostic" {
                        内容["diagnostic"] = 跟踪.诊断.报告();
                    }
                    if 内容["type"] == "result" && 配对协调.内存是否已隔离(&线程) {
                        if 内容["result"]["status"] == "completed" {
                            内容["result"]["status"] = json!("failed");
                            内容["result"]["error"] =
                                json!("Tool call integrity isolated for thread; session blocked");
                        }
                        if let Some(报告) = 配对协调.脱敏诊断报告内存(&线程) {
                            内容["result"]["toolCallIntegrity"] = 报告;
                        }
                    }
                    if 官方终态 {
                        运行协调表.remove(&线程);
                        if let Some(就绪) = 准备任务.get(&线程).and_then(|项| 项.暂停就绪.as_ref()) { let _ = 就绪.send(false); }
                        let Some(项) = 运行租约表.get_mut(&线程) else { break Err("Goal terminal without running lease".into()); };
                        项.已终态 = true;
                        项.待交付 = Some(json!({"type":"goal/event","operationId":操作,"threadId":线程,"generation":代次.to_string(),"event":内容}));
                        #[cfg(test)]
                        if 线程 == "t" && 配置.测试闸门.is_some()
                            && let Err(e) = 输出(输出队列, 字节, json!({"type":"test/pending"})) { break Err(e.into()); }
                        if let Some(项) = 恢复跟踪表.get_mut(&线程) { 项.已终态 = true; }
                        if 恢复跟踪表.get(&线程).is_some_and(|项| 项.结果.is_some()) {
                            let 项 = 恢复跟踪表.remove(&线程).expect("recovery exists");
                            if let Some(结果) = 项.结果 { 结果.跟踪.确认终结(); }
                        }
                        if let Err(e) = 交付已结算租约(&mut 运行租约表, &线程, &mut 活动, &mut 原始隔离, 输出队列, 字节).await { break Err(e.into()); }
                        continue;
                    }
                    if 已结束 && 活动.get(&线程).is_some_and(|项| 项.操作 == 操作) { 活动.remove(&线程); }
                    if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/event","operationId":操作,"threadId":线程,"generation":代次.to_string(),"event":内容})) { break Err(e.into()); }
                },
                None => {
                    if let Err(输出错误) = 交付退出前的重试冲突(&mut 重试清理任务, &mut 待交付清理, 输出队列, 字节) {
                        break Err(输出错误.into());
                    }
                    上游已结束 = true;
                    事件已结束 = true;
                    if !恢复请求编号.is_empty() { continue; }
                    break match 退出成功 {
                        Some(true) => Ok(()),
                        Some(false) => Err("upstream exited unsuccessfully".into()),
                        None if 关闭任务.is_some() => Ok(()),
                        None => Err("controller stopped; outcome unknown".into()),
                    };
                },
            },
            Some((编号, 值)) = 恢复接收.recv() => {
                待输出恢复响应.push_back((编号, 值));
            },
            Some((编号, 会话, 帧, 评论提交结果未知)) = kody接收.recv() => {
                kody请求编号.remove(&编号);
                kody预算.释放(&编号);
                let 刷新后确认 = 评论提交结果未知.then(|| {
                    let 服务 = kody服务.clone();
                    Box::new(move || 服务.确认未知评论已交付()) as Box<dyn FnOnce() + Send>
                });
                if let Err(e) = 排队输出(输出队列, 字节, 帧, 刷新后确认) { break Err(e.into()); }
                if let Some(会话) = 会话
                    && let Some(下一项) = kody会话队列.完成(&会话, &配置.审查关停已到达)
                {
                    派发_kody请求(&kody服务, &kody发送, Some(会话), 下一项);
                }
            },
            Some((线程, 操作, 代次)) = 失权接收.recv() => {
                if 活动.get(&线程).is_some_and(|项| 项.操作 == 操作 && 项.代次 == 代次) {
                    运行协调表.remove(&线程);
                    恢复跟踪表.remove(&线程);
                    if let Some(项) = 运行租约表.get_mut(&线程) { 项.待交付 = None; 项.已终态 = false; }
                    原始隔离.标记未知(Some(线程.clone()));
                    活动.remove(&线程);
                    if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/event","operationId":操作,"threadId":线程,"generation":代次.to_string(),"event":{"type":"upstreamError","code":"CODEX_THREAD_GOAL_OUTCOME_UNKNOWN","outcomeUnknown":true,"action":"holdQueue","message":"Goal running lease lost; outcome unknown"}})) { break Err(e.into()); }
                }
            },
            Some((线程, 操作, 代次, 结果)) = 恢复完成接收.recv() => {
                if let Some(项) = 准备任务.remove(&线程) { 准备字节 -= 项.字节; }
                match 结果 {
                    Ok(结果) => {
                        if let Some(项) = 运行租约表.get_mut(&线程) { 项.准备完成 = true; }
                        if 恢复跟踪表.get(&线程).is_some_and(|项| 项.已终态) {
                            恢复跟踪表.remove(&线程);
                            let 恢复结果 { 跟踪, 运行锁, 目标: _ } = 结果;
                            跟踪.确认终结();
                            drop(运行锁);
                        } else if let Some(项) = 恢复跟踪表.get_mut(&线程) {
                            项.结果 = Some(结果);
                        }
                        if let Err(e) = 交付已结算租约(&mut 运行租约表, &线程, &mut 活动, &mut 原始隔离, 输出队列, 字节).await { break Err(e.into()); }
                    },
                    Err(错误) => {
                        if let Some(项) = 运行租约表.get_mut(&线程) { 项.待交付 = None; 项.已终态 = false; }
                        恢复跟踪表.remove(&线程);
                        原始隔离.标记未知(Some(线程.clone()));
                        if 活动.get(&线程).is_some_and(|项| 项.操作 == 操作 && 项.代次 == 代次) {
                            活动.remove(&线程);
                            let 代码 = if matches!(错误, 编排错误::请求(恢复请求错误::目标缺失)) { "CODEX_THREAD_GOAL_MISSING" } else { "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" };
                            if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/event","operationId":操作,"threadId":线程,"generation":代次.to_string(),"event":{"type":"upstreamError","code":代码,"outcomeUnknown":true,"action":"holdQueue","message":"Goal recovery failed; outcome unknown"}})) { break Err(e.into()); }
                        }
                    }
                }
            },
            Some((线程, 操作, 代次, 结果)) = 停止接收.recv() => {
                停止中.remove(&线程);
                let 已跟踪 = match 结果 { Ok(值) => 值, Err(错误) => break Err(错误) };
                if 活动.get(&线程).is_some_and(|项| 项.操作 == 操作 && Some(项.代次) == 代次) {
                    运行协调表.remove(&线程);
                    恢复跟踪表.remove(&线程);
                    活动.remove(&线程);
                }
                if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/stopped","operationId":操作,"threadId":线程,"tracked":已跟踪 || 代次.is_some()})) { break Err(e.into()); }
            },
            Some((线程, 操作, 代次, 结果)) = 准备接收.recv() => {
                if 准备任务.get(&线程).is_some_and(|项| 项.操作 == 操作 && 项.代次 == 代次) {
                    if let Some(项) = 准备任务.remove(&线程) {
                        准备字节 -= 项.字节;
                        if let Some(就绪) = 项.暂停就绪 {
                            let 可暂停 = 结果.is_ok() && !运行租约表.get(&线程).is_some_and(|项| 项.已终态);
                            let _ = 就绪.send(可暂停);
                        }
                    }
                    if 结果.is_ok() {
                        if let Some(项) = 运行租约表.get_mut(&线程) { 项.准备完成 = true; }
                        if let Err(e) = 交付已结算租约(&mut 运行租约表, &线程, &mut 活动, &mut 原始隔离, 输出队列, 字节).await { break Err(e.into()); }
                    }
                    if 结果.is_err() {
                        运行协调表.remove(&线程);
                        if let Some(项) = 运行租约表.get_mut(&线程) { 项.待交付 = None; 项.已终态 = false; }
                        原始隔离.标记未知(Some(线程.clone()));
                        if 活动.get(&线程).is_some_and(|项| 项.操作 == 操作 && 项.代次 == 代次) {
                            活动.remove(&线程);
                            if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/event","operationId":操作,"threadId":线程,"generation":代次.to_string(),"event":{"type":"upstreamError","code":"CODEX_THREAD_GOAL_OUTCOME_UNKNOWN","message":"Goal preparation failed; outcome is unknown"}})) { break Err(e.into()); }
                        }
                    }
                }
            },
            消息 = async { if 等待检查 { 输入.recv().await } else { match 待重放输入.take().or_else(|| 待处理输入.take()) { Some(消息) => 消息, None => 输入.recv().await } } }, if (!等待检查 || 待处理输入.is_none()) && 关闭任务.is_none() && 退出成功.is_none() => {
                if let Some(检查) = &检查中 {
                    if let Some(Ok(值)) = &消息
                        && 检查.消息["type"] == "sendCancelable"
                        && 值.as_object().is_some_and(|对象| 对象.len() == 2)
                        && 值["type"] == "cancelRequest"
                        && 值.get("ticket").and_then(|值| 新票据(值, 0)) == 检查.消息.get("ticket").and_then(|值| 新票据(值, 0))
                        && 值.get("ticket").and_then(|值| 新票据(值, 0)).is_some()
                    {
                        let 检查 = 检查中.take().expect("check pending");
                        已检查结果 = Some(请求检查结果::已取消);
                        待重放输入 = Some(Some(Ok(检查.消息)));
                    } else { 待处理输入 = Some(消息); }
                    continue;
                }
                match 消息 {
                None => { let 控制 = 控制.clone(); 关闭任务 = Some(tokio::spawn(async move { 控制.关闭().await })); },
                Some(Err(错误)) => break Err(错误.into()),
                Some(Ok(消息)) => match 消息.get("type").and_then(Value::as_str) {
                    #[cfg(test)]
                    Some("test/release") if 配置.测试闸门.is_some() => {
                        drop(配置.测试闸门.as_ref().unwrap().引用.lock().unwrap().take());
                    },
                    Some("close") if 消息.as_object().is_some_and(|o| o.len() == 1) => { let 控制 = 控制.clone(); 关闭任务 = Some(tokio::spawn(async move { 控制.关闭().await })); },
                    Some(种类 @ ("send" | "sendCancelable")) if 消息.as_object().is_some_and(|o| o.len() == if 种类 == "send" { 2 } else { 3 }) && 消息.get("message").is_some_and(Value::is_object) => {
                        let 检查 = 已检查结果.take();
                        let mut 原始 = 消息["message"].clone();
                        let mut 重试配置错误 = None;
                        let mut 新会话重试凭证 = None;
                        let mut 已检查封存 = None;
                        let mut 已取消 = false;
                        let 已检查 = 检查.is_some();
                        match 检查 {
                            Some(请求检查结果::封存(结果)) => 已检查封存 = Some(结果),
                            Some(请求检查结果::重试配置(Ok((请求, 凭证)))) => { 原始 = 请求; 新会话重试凭证 = 凭证; }
                            Some(请求检查结果::重试配置(Err(错误))) => 重试配置错误 = Some(错误),
                            Some(请求检查结果::已取消) => 已取消 = true,
                            None => {}
                        }
                        let 方法 = 原始.get("method").and_then(Value::as_str);
                        let 目标线程 = 原始.pointer("/params/threadId").and_then(Value::as_str).filter(|线程| !线程.is_empty()).map(str::to_owned);
                        if !已检查 && 方法.is_some() && let Some(线程) = 目标线程.clone() {
                            let home = 配置.home.clone().or_else(|| std::env::var_os("CODEX_HOME").map(PathBuf::from));
                            let cwd = 配置.cwd.clone();
                            let 名额 = 检查名额.clone();
                            #[cfg(test)]
                            let 测试目录 = 配置.测试闸门.as_ref().and_then(|闸门| 闸门.原始检查目录.clone());
                            检查中 = Some(原始检查 { 消息, 结果: Box::pin(async move { 请求检查结果::封存(有界封存检查(名额, 写入超时, move || {
                                #[cfg(test)]
                                if let Some(目录) = 测试目录 && 线程 == "t" && 目录.join("hold").exists() {
                                    let _ = std::fs::write(目录.join("entered"), b"");
                                    let 截止 = Instant::now() + Duration::from_secs(15);
                                    while 目录.join("hold").exists() && Instant::now() < 截止 {
                                        std::thread::sleep(Duration::from_millis(5));
                                    }
                                    let _ = std::fs::write(目录.join("exited"), b"");
                                }
                                let Some(根) = 解析主目录(home.as_deref().map(std::path::Path::as_os_str), &cwd, dirs::home_dir()) else {
                                    return 原始检查结果::目标结果未知;
                                };
                                match 多会话配对协调器::读取持久化隔离(&根, &线程) {
                                    Ok(true) => 原始检查结果::工具配对隔离,
                                    Ok(false) if matches!(goal_unknown_store::is_blocked(&根, &线程), Ok(false)) => {
                                        原始检查结果::可派发
                                    },
                                    _ => 原始检查结果::目标结果未知,
                                }
                            }).await) }) });
                            continue;
                        }
                        if !已检查 && 已初始化 && 方法 == Some("thread/start") && 原始.get("id").is_some() {
                            let 连接 = 连接.clone();
                            let 配置域 = codex主目录(&配置);
                            let 目录 = 配置.cwd.clone();
                            let 名额 = 重试配置名额.clone();
                            let 可预留重试清理 = 待核对新会话.len() + 重试清理任务.len() < 原始请求上限;
                            检查中 = Some(原始检查 { 消息, 结果: Box::pin(async move {
                                请求检查结果::重试配置(准备新会话重试配置(连接, 配置域, 目录, 名额, 可预留重试清理, 原始).await)
                            }) });
                            continue;
                        }
                        if 方法.is_some() && 原始.get("id").is_some_and(|编号|
                            原始隔离.待确认.iter().any(|(旧编号, _, _)| 旧编号 == 编号)
                            || 待交付清理.values().any(|响应| &响应.请求编号 == 编号)) {
                            break Err("client request id still pending delivery".into());
                        }
                        let 票据 = if 种类 == "sendCancelable" {
                            if 原始请求.len() >= 原始请求上限 { break Err("too many pending bridge requests".into()); }
                            let Some(票据) = 消息.get("ticket").and_then(|值| 新票据(值, 最大票据)) else { break Err("invalid or reused request ticket".into()); };
                            最大票据 = 票据;
                            Some(票据)
                        } else { None };
                        if 已取消 { continue; }
                        if 方法.is_some() && 目标线程.as_ref().is_some_and(|线程| 原始隔离.重试配置失效.contains(线程)) {
                            let Some(编号) = 原始.get("id") else { continue; };
                            let mut 帧 = json!({"type":"upstream","message":{"id":编号,"error":{"code":-32000,"message":"此新会话的重试配置未确认，请重新创建会话","data":{"code":"CODEX_RETRY_SETTINGS_CHANGED"}}}});
                            if let Some(票据) = 票据 { 帧["ticket"] = json!(票据); }
                            if let Err(e) = 输出(输出队列, 字节, 帧) { break Err(e.into()); }
                            continue;
                        }
                        if let Some(错误) = 重试配置错误 {
                            let 编号 = &原始["id"];
                            let mut 帧 = json!({"type":"upstream","message":{"id":编号,"error":{"code":-32000,"message":错误,"data":{"code":"CODEX_RETRY_SETTINGS_UNAVAILABLE"}}}});
                            if let Some(票据) = 票据 { 帧["ticket"] = json!(票据); }
                            if let Err(输出错误) = 输出(输出队列, 字节, 帧) { break Err(输出错误.into()); }
                            continue;
                        }
                        if 方法.is_some()
                            && let Some(线程) = 目标线程.as_deref()
                            && (已检查封存 == Some(原始检查结果::工具配对隔离) || 配对协调.内存是否已隔离(线程))
                        {
                            let Some(编号) = 原始.get("id") else {
                                let 阻断提示帧 = json!({"type":"stderr","message":"CODEX_THREAD_TOOL_CALL_ISOLATED: Tool call integrity isolated for thread; notification dropped"});
                                if let Err(e) = 输出(输出队列, 字节, 阻断提示帧) { break Err(e.into()); }
                                continue;
                            };
                            let mut 帧 = json!({"type":"upstream","message":{"id":编号,"error":{"code":-32000,"message":"Tool call integrity isolated for thread; session blocked","data":{"code":"CODEX_THREAD_TOOL_CALL_ISOLATED"}}}});
                            if let Some(票据) = 票据 { 帧["ticket"] = json!(票据); }
                            if let Err(e) = 输出(输出队列, 字节, 帧) { break Err(e.into()); }
                            continue;
                        }
                        let 目标持久封存 = if 方法.is_some() {
                            match 目标线程.as_deref() {
                                Some(_) => 已检查封存 != Some(原始检查结果::可派发),
                                None => matches!(方法, Some("thread/resume" | "turn/start")),
                            }
                        } else { false };
                        if 目标持久封存 {
                            if 已检查封存 == Some(原始检查结果::检查未完成) && 目标线程.is_some() && 原始.get("id").is_none() {
                                if let Err(e) = 输出(输出队列, 字节, json!({"type":"stderr","message":"Thread isolation check unavailable; notification dropped"})) { break Err(e.into()); }
                                continue;
                            }
                            let Some(编号) = 原始.get("id") else { break Err("raw request blocked: Goal outcome unknown or ownership unavailable".into()); };
                            let (错误码, 错误信息) = if 已检查封存 == Some(原始检查结果::检查未完成) {
                                ("CODEX_THREAD_ISOLATION_CHECK_UNAVAILABLE", "Thread isolation check unavailable")
                            } else {
                                ("CODEX_THREAD_GOAL_OUTCOME_UNKNOWN", "Goal outcome unknown or ownership unavailable")
                            };
                            let mut 帧 = json!({"type":"upstream","message":{"id":编号,"error":{"code":-32000,"message":错误信息,"data":{"code":错误码}}}});
                            if let Some(票据) = 票据 { 帧["ticket"] = json!(票据); }
                            if let Err(e) = 输出(输出队列, 字节, 帧) { break Err(e.into()); }
                            continue;
                        }
                        if 方法.is_some() && (原始隔离.创建预留 || (!活动.is_empty() && 目标线程.as_ref().is_none_or(|线程| 活动.contains_key(线程)))
                            || (!原始隔离.只读中.is_empty() && 目标线程.as_ref().is_none_or(|线程| 原始隔离.只读中.contains(线程)))
                            || (!停止中.is_empty() && 目标线程.as_ref().is_none_or(|线程| 停止中.contains(线程)))
                            || (!准备任务.is_empty() && 目标线程.as_ref().is_none_or(|线程| 准备任务.contains_key(线程)))
                            || 原始隔离.全局不确定 || 目标线程.as_ref().map_or(!原始隔离.不确定.is_empty(), |线程| 原始隔离.不确定.contains(线程))) {
                            let Some(编号) = 原始.get("id") else { break Err("untracked notification conflicts with active Goal".into()); };
                            let mut 帧 = json!({"type":"upstream","message":{"id":编号,"error":{"code":-32000,"message":"Thread is owned by an active Goal"}}});
                            if let Some(票据) = 票据 { 帧["ticket"] = json!(票据); }
                            if let Err(e) = 输出(输出队列, 字节, 帧) { break Err(e.into()); }
                            continue;
                        }
                        if 方法.is_some() && 原始.get("id").is_some() && 原始隔离.待确认.len() >= 128 { break Err("too many pending raw requests".into()); }
                        let 初始化编号 = if 方法 == Some("initialize") { 原始.get("id").cloned() } else { None };
                        let 完成初始化 = 方法 == Some("initialized") && 初始化成功;
                        let 写入任务 = tokio::time::timeout(写入超时, async {
                            #[cfg(test)]
                            if let Some(观察) = 配置.测试闸门.as_ref().and_then(|闸门| 闸门.发送观察.as_ref()) {
                                let _ = 观察.send(原始.clone());
                            }
                            if 票据.is_some() { 连接.发送原始可取消(原始.clone()).await.map(Some) }
                            else { 连接.发送原始(原始.clone()).await.map(|()| None) }
                        });
                        tokio::pin!(写入任务);
                        let mut 写入中已取消 = false;
                        let 写入 = loop {
                            tokio::select! {
                                _ = &mut *输出结束 => { 输出状态.已结束 = true; break '运行 Err("output closed".into()); },
                                通知 = &mut *输出停滞 => break '运行 Err(输出停滞原因(通知, &mut 输出状态.已确认停滞)),
                                结果 = &mut 写入任务 => break 结果,
                                后续 = 输入.recv(), if 票据.is_some() && 待处理输入.is_none() => {
                                    match 后续 {
                                        Some(Ok(值)) if 值.as_object().is_some_and(|对象| 对象.len() == 2)
                                            && 值.get("type").and_then(Value::as_str) == Some("cancelRequest")
                                            && 值.get("ticket").and_then(|值| 新票据(值, 0)) == 票据 => {
                                                写入中已取消 = true;
                                            },
                                        其他 => 待处理输入 = Some(其他),
                                    }
                                },
                            }
                        };
                        match 写入 {
                            Ok(Ok(令牌)) => {
                                if 方法.is_some() {
                                    if let Some(编号) = 原始.get("id") {
                                        let 只读 = 目标线程.is_none() && matches!(方法, Some("model/list" | "thread/list" | "thread/loaded/list"));
                                        原始隔离.待确认.push((编号.clone(), 目标线程.clone(), 只读));
                                        if !写入中已取消 && let Some(凭证) = 新会话重试凭证 {
                                            待核对新会话.push((编号.clone(), 凭证));
                                        }
                                    }
                                    else if 方法 != Some("initialized") { 原始隔离.标记未知(目标线程); }
                                }
                                if let (Some(票据), Some(令牌), Some(编号)) = (票据, 令牌, 原始.get("id")) {
                                    原始请求.insert(票据, (编号.clone(), 令牌));
                                    if 写入中已取消 {
                                        原始隔离.取消(编号);
                                        match tokio::time::timeout(写入超时, 连接.取消外部请求(令牌)).await {
                                            Ok(Ok(true)) => { 原始请求.remove(&票据); },
                                            Ok(Ok(false)) => { 取消待交付.insert(票据); },
                                            Ok(Err(e)) => break '运行 Err(e.to_string()),
                                            Err(_) => break '运行 Err("request cancellation timed out; outcome unknown".into()),
                                        }
                                    }
                                }
                                if 初始化编号.is_some() {
                                    初始化请求 = if 写入中已取消 { None } else { 初始化编号 };
                                    初始化成功 = false;
                                    已初始化 = false;
                                }
                                if 完成初始化 { 已初始化 = true; }
                            },
                            Ok(Err(错误)) => break Err(错误.to_string()),
                            Err(_) => break Err("upstream write timed out; outcome unknown".into()),
                        }
                    },
                    Some("cancelRequest") if 消息.as_object().is_some_and(|o| o.len() == 2) => {
                        let Some(票据) = 消息.get("ticket").and_then(|值| 新票据(值, 0)) else { break Err("invalid request ticket".into()); };
                        待交付清理.retain(|_, 响应| 响应.票据 != Some(票据));
                        if let Some((编号, 令牌)) = 原始请求.get(&票据).cloned() {
                            原始隔离.取消(&编号);
                            match tokio::time::timeout(写入超时, 连接.取消外部请求(令牌)).await {
                                Ok(Ok(已取消)) => {
                                    if 初始化请求.as_ref() == Some(&编号) {
                                        初始化请求 = None;
                                        初始化成功 = false;
                                        已初始化 = false;
                                    }
                                    if 已取消 { 原始请求.remove(&票据); 待核对新会话.retain(|(其它, _)| 其它 != &编号); }
                                    else { 取消待交付.insert(票据); }
                                },
                                Ok(Err(e)) => break Err(e.to_string()),
                                Err(_) => break Err("request cancellation timed out; outcome unknown".into()),
                            }
                        }
                    },
                    Some("command/parse") => {
                        let 编号 = 消息.get("requestId").and_then(Value::as_str).unwrap_or("");
                        let 输入 = 消息.get("input").and_then(Value::as_str).unwrap_or("");
                        let 有效 = 消息.as_object().is_some_and(|对象| 对象.len() == 3)
                            && !编号.is_empty()
                            && 编号.len() <= 1024
                            && !输入.is_empty()
                            && 输入.len() <= 64 * 1024;
                        let mut 帧 = json!({"type":"command/parseResponse","requestId":编号});
                        if 有效 {
                            match 解析斜杠命令(输入) {
                                Ok(命令) => 帧["result"] = json!({"command":命令协议值(&命令)}),
                                Err(错误) => 帧["error"] = json!({
                                    "code":"COMMAND_INVALID_ARGUMENT",
                                    "message":错误.to_string(),
                                }),
                            }
                        } else {
                            帧["error"] = json!({
                                "code":"COMMAND_INVALID_ARGUMENT",
                                "message":"invalid command parse request",
                            });
                        }
                        if let Err(e) = 输出(输出队列, 字节, 帧) { break Err(e.into()); }
                        continue;
                    },
                    Some("command/drain") => {
                        let 编号 = 消息.get("requestId").and_then(Value::as_str)
                            .filter(|值| !值.is_empty() && 值.len() <= 1024);
                        if !审查关停请求(&消息) {
                            break Err("invalid command drain request".into());
                        }
                        kody接受请求 = false;
                        if let Err(e) = 关停审查队列(
                            &mut kody会话队列, &mut kody请求编号, &mut kody预算, 输出队列, 字节,
                        ) { break Err(e.into()); }
                        if let Some(编号) = 编号
                            && let Err(e) = 输出(输出队列, 字节, json!({"type":"command/drainResponse","requestId":编号,"drained":true}))
                        { break Err(e.into()); }
                    },
                    Some("command/execute") => {
                        let 编号 = 消息.get("requestId").and_then(Value::as_str).unwrap_or("").to_owned();
                        if kody已关停 || 配置.审查关停已到达.load(Ordering::Acquire) {
                            let 帧 = kody拒绝帧(&编号, "COMMAND_UNAVAILABLE", "桥接已关停，命令未执行");
                            if let Err(e) = 输出(输出队列, 字节, 帧) { break Err(e.into()); }
                            continue;
                        }
                        let 输入 = 消息.get("input").and_then(Value::as_str).unwrap_or("");
                        let 工作树 = 消息.get("cwd").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 调用者 = 消息.get("actorProfile").and_then(Value::as_str).unwrap_or("");
                        let 截止毫秒 = 消息.get("deadlineEpochMs").and_then(Value::as_u64).unwrap_or(0);
                        let 当前毫秒 = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
                        let 写入字段 = 消息.get("reviewStartDeadlineEpochMs");
                        let 会话字段 = 消息.get("conversationKey");
                        let 会话 = 会话字段.and_then(Value::as_str).filter(|键| !键.is_empty() && 键.len() <= 1024);
                        let 写入启动毫秒 = 写入字段.and_then(Value::as_u64)
                            .unwrap_or_else(|| 当前毫秒.saturating_add(30_000));
                        let 大小 = serde_json::to_vec(&消息).map_or(usize::MAX, |值| 值.len());
                        let 有效 = 消息.as_object().is_some_and(|对象| 对象.len() == 6 + usize::from(写入字段.is_some()) + usize::from(会话字段.is_some()))
                            && 写入字段.is_none_or(|字段| 字段.as_u64().is_some())
                            && (会话字段.is_none() || 会话.is_some())
                            && 写入启动毫秒 <= 当前毫秒.saturating_add(30_000)
                            && !编号.is_empty() && 编号.len() <= 1024
                            && !输入.is_empty() && 输入.len() <= 64 * 1024
                            && !工作树.is_empty() && 工作树.len() <= 4096
                            && matches!(调用者, "host" | "guest")
                            && 截止毫秒 > 当前毫秒
                            && 截止毫秒 <= 当前毫秒.saturating_add(120_000)
                            && !kody请求编号.contains(&编号);
                        if !有效 {
                            let 帧 = kody拒绝帧(&编号, "COMMAND_INVALID_REQUEST", "invalid or duplicate command execution request");
                            if let Err(e) = 输出(输出队列, 字节, 帧) { break Err(e.into()); }
                            continue;
                        }
                        let 调用者 = if 调用者 == "host" { Kody调用者::宿主 } else { Kody调用者::访客 };
                        let 命令 = match 已授权审查命令::解析(输入, 调用者) {
                            Ok(命令) => 命令,
                            Err(错误) => {
                                let 帧 = json!({"type":"command/executeResponse","requestId":编号,"error":kody错误协议值(&错误)});
                                if let Err(e) = 输出(输出队列, 字节, 帧) { break Err(e.into()); }
                                continue;
                            }
                        };
                        // 帮助无需外部程序，也不占用会话的受保护队列。
                        let 会话 = if 命令.是帮助() { None } else { 会话 };
                        let 队列已满 = 会话.is_some_and(|键| kody会话队列.已满(键));
                        if 队列已满 || kody请求编号.len() >= 64 || !kody预算.预留(&编号, 大小) {
                            let 帧 = kody拒绝帧(&编号, "COMMAND_BUSY", "当前 Kody 命令队列已满，请稍后重试");
                            if let Err(e) = 输出(输出队列, 字节, 帧) { break Err(e.into()); }
                            continue;
                        }
                        if 配置.审查关停已到达.load(Ordering::Acquire) {
                            kody预算.释放(&编号);
                            let 帧 = kody拒绝帧(&编号, "COMMAND_UNAVAILABLE", "桥接已关停，命令未执行");
                            if let Err(e) = 输出(输出队列, 字节, 帧) { break Err(e.into()); }
                            continue;
                        }
                        kody请求编号.insert(编号.clone());
                        let 当前时刻 = Instant::now();
                        let 请求 = Kody待派发请求 {
                            编号,
                            命令,
                            上下文: Kody运行上下文 {
                                工作树: PathBuf::from(工作树),
                                配置指纹: "native-context-v1".into(),
                                范围指纹: "changed-files".into(),
                                调用者,
                                截止时间: 当前时刻 + Duration::from_millis(截止毫秒 - 当前毫秒),
                                审查写入启动截止时间: Some(当前时刻 + Duration::from_millis(写入启动毫秒.saturating_sub(当前毫秒))),
                            }
                        };
                        match 会话 {
                            Some(会话) => {
                                if let Some(请求) = kody会话队列.提交(会话, 请求) {
                                    派发_kody请求(&kody服务, &kody发送, Some(会话.to_owned()), 请求);
                                }
                            }
                            None => 派发_kody请求(&kody服务, &kody发送, None, 请求),
                        }
                        continue;
                    },
                    Some("goal/read") => {
                        let 编号 = 消息.get("requestId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 线程 = 消息.get("threadId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 超时 = 消息.get("requestTimeoutMs").and_then(Value::as_u64).filter(|值| *值 > 0 && *值 <= 600_000);
                        let 根 = codex主目录(&配置);
                        if 编号.is_empty() || 编号.len() > 1024 || 恢复请求编号.contains(&编号) { break Err("invalid or duplicate read requestId".into()); }
                        let 有效 = 消息.as_object().is_some_and(|值| 值.len() == 4)
                            && !线程.is_empty() && 线程.len() <= 1024 && 超时.is_some()
                            && 已初始化 && 原始隔离.可跟踪(&线程) && !活动.contains_key(&线程)
                            && !停止中.contains(&线程) && !准备任务.contains_key(&线程)
                            && 恢复请求编号.len() < 64 && 根.is_some();
                        if 有效 && 命令预算.预留(&编号, serde_json::to_vec(&消息).map_or(usize::MAX, |值| 值.len())) {
                            恢复请求编号.insert(编号.clone());
                            原始隔离.只读中.insert(线程.clone());
                            let 控制 = 控制.clone();
                            let 发送 = 恢复发送.clone();
                            let 额度 = 独立读取额度.clone();
                            tokio::spawn(async move {
                                let 根 = 根.expect("validated home");
                                let 截止 = tokio::time::Instant::now() + Duration::from_millis(超时.unwrap());
                                let 获取 = goal_unknown_store::acquire_bounded(根.clone(), 线程.clone(), 额度, Duration::from_millis(超时.unwrap())).await;
                                let 结果 = match 获取 {
                                    Ok(守卫) => {
                                        let 剩余 = 截止.saturating_duration_since(tokio::time::Instant::now());
                                        if 剩余.is_zero() {
                                            let 清理 = tokio::task::spawn_blocking(move || 守卫.resolve());
                                            let 已清理 = matches!(tokio::time::timeout(写入超时, 清理).await, Ok(Ok(Ok(()))));
                                            Err(恢复错误(if 已清理 { 恢复请求错误::不可用 } else { 恢复请求错误::结果未知 }))
                                        }
                                        else { tokio::time::timeout_at(截止, 控制.独立读取目标(&根, 线程.clone(), 守卫, 剩余)).await.unwrap_or(Err(恢复请求错误::结果未知)).map_err(恢复错误) }
                                    },
                                    Err(GuardError::OutcomeUnknown) => Err(json!({"code":"CODEX_THREAD_GOAL_OUTCOME_UNKNOWN","outcomeUnknown":true,"action":"holdQueue","message":"Previous Goal outcome is unknown"})),
                                    _ => Err(json!({"code":"GOAL_RECOVERY_UNAVAILABLE","outcomeUnknown":true,"action":"holdQueue","message":"Goal ownership unavailable or timed out"})),
                                };
                                let mut 帧 = json!({"type":"goal/readResponse","requestId":编号,"threadId":线程});
                                match 结果 { Ok(值) => 帧["result"] = 值, Err(错误) => 帧["error"] = 错误 }
                                let _ = 发送.send((编号, 帧)).await;
                            });
                        } else {
                            if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/readResponse","requestId":编号,"threadId":线程,"error":{"code":"GOAL_RECOVERY_UNAVAILABLE","message":"Goal read is unavailable"}})) { break Err(e.into()); }
                        }
                    },
                    Some("goal/create") => {
                        let 操作 = 消息.get("operationId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 超时 = 消息.get("requestTimeoutMs").and_then(Value::as_u64).filter(|值| *值 > 0 && *值 <= 600_000);
                        let 错误 = if 消息.as_object().is_none_or(|对象| 对象.len() != 3) || 操作.is_empty() || 操作.len() > 1024 || 超时.is_none() { Some("invalid thread creation command") }
                            else if !已初始化 { Some("connection is not initialized") }
                            else if 创建.is_some() || !活动.is_empty() || !准备任务.is_empty() || !恢复请求编号.is_empty() { Some("connection is already in use") }
                            else if 原始隔离.全局不确定 || !原始隔离.不确定.is_empty() { Some("connection outcome is unknown") }
                            else { None };
                        if let Some(错误) = 错误 {
                            if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":操作,"message":错误})) { break Err(e.into()); }
                            continue;
                        }
                        原始隔离.创建预留 = true;
                        创建 = Some(创建预留 { 操作: 操作.clone(), 截止: tokio::time::Instant::now() + Duration::from_millis(超时.unwrap()) });
                        if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/reserving","operationId":操作})) { break Err(e.into()); }
                    },
                    Some("goal/cancelCreate") => {
                        let 操作 = 消息.get("operationId").and_then(Value::as_str).unwrap_or("");
                        if 消息.as_object().is_none_or(|对象| 对象.len() != 2) || 创建.as_ref().is_none_or(|预留| 预留.操作 != 操作) {
                            if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":操作,"message":"creation reservation does not match"})) { break Err(e.into()); }
                            continue;
                        }
                        创建 = None;
                        原始隔离.创建预留 = false;
                        if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":操作,"message":"thread creation cancelled"})) { break Err(e.into()); }
                    },
                    Some("goal/resume") => {
                        let 操作 = 消息.get("operationId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 线程 = 消息.get("threadId").and_then(Value::as_str).unwrap_or("").to_owned();
                        // Enable only after the coordinated pause path and recovery races are verified.
                        let 恢复生产启用 = true;
                        if !恢复生产启用 {
                            if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"message":"Goal recovery is unavailable until coordination is verified"})) { break Err(e.into()); }
                            continue;
                        }
                        let 大小 = serde_json::to_vec(&消息).map_or(usize::MAX, |值| 值.len());
                        let 参数 = 解析恢复参数(&消息);
                        let 错误 = if !已初始化 { Some("connection is not initialized") }
                            else if !原始隔离.可跟踪(&线程) { Some("thread has a pending request or unknown outcome") }
                            else if 配对协调.内存是否已隔离(&线程) { Some("tool call integrity isolated for thread; session blocked") }
                            else if 已用目标操作.len() >= 4096 || 已用目标操作.contains(&操作) { Some("operation id is already used or session limit reached") }
                            else if 活动.contains_key(&线程) || 停止中.contains(&线程) || 准备任务.contains_key(&线程) || 活动.values().any(|项| 项.操作 == 操作) { Some("operation or thread is already tracked") }
                            else if 准备任务.len() >= 8 || 准备字节.checked_add(大小).is_none_or(|值| 值 > 16 * 1024 * 1024) { Some("goal preparation backlog is full") }
                            else { None };
                        if let Some(错误) = 错误.or_else(|| 参数.as_ref().err().map(String::as_str)) {
                            if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"message":错误})) { break Err(e.into()); }
                            continue;
                        }
                        let (_, 参数, 请求超时, 完成超时) = 参数.expect("validated recovery parameters");
                        let mut 诊断 = 短轮次诊断::default();
                        诊断.记录请求配置(&参数.模型, &参数.供应商);
                        let 根 = codex主目录(&配置);
                        let Some(根) = 根 else {
                            if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"message":"Codex home is required for Goal ownership"})) { break Err(e.into()); }
                            continue;
                        };
                        let (守卫, 服务) = match 获取运行协调(根.clone(), 线程.clone(), 租约引用已释放.clone()).await {
                            Ok(值) => 值,
                            Err(获取协调错误::运行租约(GuardError::OutcomeUnknown)) => {
                                match 核对未知恢复(
                                    控制.clone(),
                                    根.clone(),
                                    线程.clone(),
                                    请求超时,
                                    租约引用已释放.clone(),
                                ).await {
                                    Ok((_, 守卫, 服务)) => (守卫, 服务),
                                    Err(原因) => {
                                        if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"outcomeUnknown":true,"action":"holdQueue","message":format!("Goal reconciliation failed: {原因}")})) { break Err(e.into()); }
                                        continue;
                                    }
                                }
                            },
                            Err(获取协调错误::运行租约(_)) => {
                                if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"outcomeUnknown":false,"message":"Goal ownership is unavailable"})) { break Err(e.into()); }
                                continue;
                            },
                            Err(获取协调错误::工具配对已隔离) => {
                                if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"message":"tool call integrity isolated for thread; session blocked"})) { break Err(e.into()); }
                                continue;
                            },
                            Err(获取协调错误::协调服务) => {
                                if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"outcomeUnknown":true,"action":"holdQueue","message":"Goal recovery ownership unavailable; outcome unknown"})) { break Err(e.into()); }
                                continue;
                            }
                        };
                        let mut 环境 = 真实恢复环境::新建(根, 操作.clone(), 控制.clone(), 请求超时, 完成超时);
                        let (登记, 接收登记) = oneshot::channel();
                        环境.设置登记(登记);
                        let 接收结果 = 服务.恢复(环境, 参数);
                        let 发送 = 恢复完成发送.clone();
                        let 任务线程 = 线程.clone();
                        let 任务操作 = 操作.clone();
                        let (代次发送, 代次接收) = oneshot::channel::<u64>();
                        let 句柄 = tokio::spawn(async move {
                            let 结果 = 接收结果.await.unwrap_or(Err(编排错误::基础设施));
                            let 代次 = 代次接收.await.unwrap_or(0);
                            let _ = 发送.send((任务线程, 任务操作, 代次, 结果)).await;
                        });
                        let Ok(Ok((代次, 确认))) = tokio::time::timeout(写入超时, 接收登记).await else {
                            句柄.abort();
                            原始隔离.标记未知(Some(线程.clone()));
                            if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"outcomeUnknown":true,"action":"holdQueue","message":"goal recovery registration failed; outcome unknown"})) { break Err(e.into()); }
                            continue;
                        };
                        let mut 失权 = 守卫.subscribe_loss();
                        let 监督控制 = 控制.clone();
                        let 监督发送 = 失权发送.clone();
                        let 监督线程 = 线程.clone();
                        let 监督操作 = 操作.clone();
                        let 监督 = tokio::spawn(async move {
                            if !*失权.borrow() { let _ = 失权.changed().await; }
                            if *失权.borrow() {
                                let _ = 监督控制.恢复租约失权绑定(监督操作.clone(), 监督线程.clone(), 代次).await;
                                let _ = 监督发送.send((监督线程, 监督操作, 代次)).await;
                            }
                        });
                        运行租约表.insert(线程.clone(), 运行租约 { 守卫, 监督, 已终态: false, 准备完成: false, 待交付: None });
                        恢复跟踪表.insert(线程.clone(), 恢复跟踪 { 服务, 结果: None, 已终态: false });
                        已用目标操作.insert(操作.clone());
                        活动.insert(线程.clone(), 跟踪 { 操作: 操作.clone(), 代次, 开始: Instant::now(), 诊断 });
                        准备字节 += 大小;
                        准备任务.insert(线程.clone(), 目标准备任务 { 操作: 操作.clone(), 代次, 字节: 大小, 句柄, 暂停就绪: None });
                        let _ = 代次发送.send(代次);
                        if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/started","operationId":操作,"threadId":线程,"generation":代次.to_string()})) { break Err(e.into()); }
                        if 确认.send(()).is_err() { break Err("goal recovery registration acknowledgement failed".into()); }
                    },
                    Some("goal/run") => {
                        let 操作 = 消息.get("operationId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 线程 = 消息.get("threadId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 大小 = serde_json::to_vec(&消息).map_or(usize::MAX, |值| 值.len());
                        let 参数 = 解析目标运行参数(&消息);
                        let 错误 = if !已初始化 { Some("connection is not initialized") }
                            else if !原始隔离.可跟踪(&线程) { Some("thread has a pending request or unknown outcome") }
                            else if 配对协调.内存是否已隔离(&线程) { Some("tool call integrity isolated for thread; session blocked") }
                            else if 已用目标操作.len() >= 4096 || 已用目标操作.contains(&操作) { Some("operation id is already used or session limit reached") }
                            else if 活动.contains_key(&线程) || 停止中.contains(&线程) || 准备任务.contains_key(&线程) || 活动.values().any(|项| 项.操作 == 操作) { Some("operation or thread is already tracked") }
                            else if 准备任务.len() >= 8 || 准备字节.checked_add(大小).is_none_or(|值| 值 > 16 * 1024 * 1024) { Some("goal preparation backlog is full") }
                            else { None };
                        if let Some(错误) = 错误.or_else(|| 参数.as_ref().err().map(String::as_str)) {
                            if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"message":错误})) { break Err(e.into()); }
                            continue;
                        }
                        let 参数 = 参数.expect("validated goal parameters");
                        let 暂停超时 = 参数.启动.请求超时;
                        let 根 = codex主目录(&配置);
                        let Some(根) = 根 else {
                            if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"message":"Codex home is required for Goal ownership"})) { break Err(e.into()); }
                            continue;
                        };
                        let (守卫, 服务) = match 获取运行协调(根, 线程.clone(), 租约引用已释放.clone()).await {
                            Ok(值) => 值,
                            Err(获取协调错误::运行租约(错误)) => {
                                let 未知 = matches!(错误, GuardError::OutcomeUnknown);
                                if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"outcomeUnknown":未知,"message":if 未知 { "Previous Goal outcome is unknown" } else { "Goal ownership is unavailable" }})) { break Err(e.into()); }
                                continue;
                            },
                            Err(获取协调错误::工具配对已隔离) => {
                                if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"message":"tool call integrity isolated for thread; session blocked"})) { break Err(e.into()); }
                                continue;
                            },
                            Err(获取协调错误::协调服务) => {
                                原始隔离.标记未知(Some(线程.clone()));
                                if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"outcomeUnknown":true,"action":"holdQueue","message":"Goal coordination unavailable; outcome unknown"})) { break Err(e.into()); }
                                continue;
                            }
                        };
                        let 检查守卫 = 租约检查引用 { 守卫: Some(Arc::clone(&守卫)), 已释放: 租约引用已释放.clone() };
                        #[cfg(test)]
                        if 线程 == "t" && let Some(闸门) = &配置.测试闸门 {
                            *闸门.引用.lock().unwrap() = Some(租约检查引用 { 守卫: Some(Arc::clone(&守卫)), 已释放: 租约引用已释放.clone() });
                        }
                        let 检查: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || 检查守卫.守卫.as_ref().is_some_and(|守卫| 守卫.check().is_ok()));
                        let 请求模型 = 参数.模型.clone();
                        let 请求供应商 = 参数.供应商.clone();
                        let (登记, 接收登记) = oneshot::channel();
                        let 控制副本 = 控制.clone();
                        let 发送 = 准备发送.clone();
                        let 任务线程 = 线程.clone();
                        let 任务操作 = 操作.clone();
                        let (代次发送, 代次接收) = oneshot::channel::<u64>();
                        let 句柄 = tokio::spawn(async move {
                            let 结果 = 控制副本.持租约准备并派发已登记(参数, 登记, 检查).await;
                            let 代次 = 代次接收.await.unwrap_or(0);
                            let _ = 发送.send((任务线程, 任务操作, 代次, 结果)).await;
                        });
                        let 登记结果 = tokio::time::timeout(写入超时, 接收登记).await;
                        let Ok(Ok((代次, 确认))) = 登记结果 else {
                            句柄.abort();
                            原始隔离.标记未知(Some(线程.clone()));
                            if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"outcomeUnknown":true,"action":"holdQueue","message":"goal registration failed; outcome unknown"})) { break Err(e.into()); }
                            continue;
                        };
                        if 服务.绑定运行(控制.clone(), 操作.clone(), 代次, 暂停超时).await.is_err() {
                            句柄.abort();
                            原始隔离.标记未知(Some(线程.clone()));
                            if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"outcomeUnknown":true,"action":"holdQueue","message":"Goal coordination registration failed; outcome unknown"})) { break Err(e.into()); }
                            continue;
                        }
                        let mut 失权 = 守卫.subscribe_loss();
                        let 监督控制 = 控制.clone();
                        let 监督发送 = 失权发送.clone();
                        let 监督线程 = 线程.clone();
                        let 监督操作 = 操作.clone();
                        let 监督 = tokio::spawn(async move {
                            if !*失权.borrow() { let _ = 失权.changed().await; }
                            if *失权.borrow() {
                                let _ = 监督控制.恢复租约失权绑定(监督操作.clone(), 监督线程.clone(), 代次).await;
                                let _ = 监督发送.send((监督线程, 监督操作, 代次)).await;
                            }
                        });
                        运行租约表.insert(线程.clone(), 运行租约 { 守卫, 监督, 已终态: false, 准备完成: false, 待交付: None });
                        运行协调表.insert(线程.clone(), 服务);
                        已用目标操作.insert(操作.clone());
                        let mut 诊断 = 短轮次诊断::default();
                        诊断.记录请求配置(&请求模型, &请求供应商);
                        活动.insert(线程.clone(), 跟踪 { 操作: 操作.clone(), 代次, 开始: Instant::now(), 诊断 });
                        准备字节 += 大小;
                        let (暂停就绪, _) = tokio::sync::watch::channel(false);
                        准备任务.insert(线程.clone(), 目标准备任务 { 操作: 操作.clone(), 代次, 字节: 大小, 句柄, 暂停就绪: Some(暂停就绪) });
                        let _ = 代次发送.send(代次);
                        if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/started","operationId":操作,"threadId":线程,"generation":代次.to_string()})) { break Err(e.into()); }
                        if 确认.send(()).is_err() { break Err("goal registration acknowledgement failed".into()); }
                    },
                    Some("goal/start" | "goal/prepare") => {
                        let 操作 = 消息.get("operationId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 线程 = 消息.get("threadId").and_then(Value::as_str).unwrap_or("").to_owned();
                        if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"message":"legacy Goal commands are unavailable without running lease ownership; use goal/run"})) { break Err(e.into()); }
                    },
                    Some("goal/dispatch") => {
                        let 操作 = 消息["operationId"].as_str().unwrap_or("").to_owned();
                        let 线程 = 消息["threadId"].as_str().unwrap_or("").to_owned();
                        let 代次 = 消息["generation"].as_str().and_then(|值| 值.parse::<u64>().ok());
                        let 动作 = 消息["action"].as_object().and_then(|动作| match 动作.get("type").and_then(Value::as_str) {
                            Some("get") if 动作.len() == 1 => Some(目标操作::获取),
                            Some("set") if 动作.len() == 2 => 动作.get("objective").and_then(Value::as_str).filter(|值| !值.is_empty()).map(|objective| 目标操作::设置 { objective: objective.to_owned() }),
                            _ => None,
                        });
                        let 回应 = if 运行租约表.contains_key(&线程) {
                            Err("Goal dispatch is owned by the running operation".to_owned())
                        } else if 消息.as_object().is_none_or(|对象| 对象.len() != 5) || !活动.get(&线程).is_some_and(|项| 项.操作 == 操作 && Some(项.代次) == 代次) {
                            Err("operation or generation does not match".to_owned())
                        } else if let (Some(代次), Some(动作)) = (代次, 动作) {
                            tokio::select! {
                                通知 = &mut *输出停滞 => break '运行 Err(输出停滞原因(通知, &mut 输出状态.已确认停滞)),
                                值 = 控制.派发目标(操作.clone(), 线程.clone(), 代次, 动作) => 值,
                            }
                        } else { Err("invalid dispatch action".to_owned()) };
                        let 值 = match 回应 {
                            Ok(()) => json!({"type":"goal/dispatched","operationId":操作,"threadId":线程}),
                            Err(错误) => json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"message":错误}),
                        };
                        if let Err(e) = 输出(输出队列, 字节, 值) { break Err(e.into()); }
                    },
                    Some(种类 @ ("goal/pause" | "goal/update" | "goal/clear")) => {
                        let 字符串 = |键: &str| 消息.get(键).and_then(Value::as_str).unwrap_or("").to_owned();
                        let 操作 = 字符串("operationId");
                        let 线程 = 字符串("threadId");
                        let 编号 = 字符串("requestId");
                        let 代次文本 = 字符串("generation");
                        if 编号.is_empty() || 编号.len() > 1024 || 恢复请求编号.contains(&编号) { break Err("invalid goal command requestId".into()); }
                        let 代次 = 代次文本.parse::<u64>().ok().filter(|值| *值 > 0 && 值.to_string() == 代次文本);
                        let 服务 = 恢复跟踪表.get(&线程).filter(|项| !项.已终态).map(|项| 项.服务.clone())
                            .or_else(|| 运行协调表.get(&线程).cloned());
                        let 等待准备 = 准备任务.get(&线程).and_then(|项| 项.暂停就绪.as_ref()).map(|就绪| 就绪.subscribe());
                        let 等待初始响应 = 运行协调表.contains_key(&线程);
                        let 守卫 = 运行租约表.get(&线程).map(|项| 项.守卫.clone());
                        let 更新 = 种类 == "goal/update";
                        let 清除 = 种类 == "goal/clear";
                        let objective = 消息.get("objective").and_then(Value::as_str).filter(|值| !值.is_empty()).map(str::to_owned);
                        let 有效 = 消息.as_object().is_some_and(|值| 值.len() == if 更新 { 6 } else { 5 }) && (!更新 || objective.is_some()) && !操作.is_empty() && !线程.is_empty()
                            && 代次.is_some() && 恢复请求编号.len() < 64
                            && 活动.get(&线程).is_some_and(|项| 项.操作 == 操作 && Some(项.代次) == 代次);
                        let mut 帧 = json!({"type":if 更新 { "goal/updateResponse" } else if 清除 { "goal/clearResponse" } else { "goal/pauseResponse" },"requestId":编号,"operationId":操作,"threadId":线程,"generation":代次文本});
                        if let (true, Some(服务), Some(守卫)) = (有效, 服务, 守卫)
                            && 命令预算.预留(&编号, serde_json::to_vec(&消息).map_or(usize::MAX, |值| 值.len())) {
                            暂停守卫表.insert(编号.clone(), (服务.clone(), 守卫));
                            恢复请求编号.insert(编号);
                            let 控制 = 控制.clone();
                            let 失败发送 = 协调失败发送.clone();
                            tokio::spawn(async move {
                                let 就绪 = tokio::time::timeout(写入超时, async {
                                    let 准备完成 = match 等待准备 {
                                        Some(mut 等待) => 等待.changed().await.is_ok() && *等待.borrow_and_update(),
                                        None => true,
                                    };
                                    if !准备完成 { return false; }
                                    if !等待初始响应 { return true; }
                                    控制.等待运行暂停就绪(twinny_core::codex::goal_controller::目标身份 {
                                        操作: 操作.clone(), 线程: 线程.clone(), 代次: 代次.expect("validated generation"),
                                    }).await.is_ok()
                                }).await.unwrap_or(false);
                                if !就绪 {
                                    帧["error"] = json!({"code":"GOAL_RECOVERY_UNAVAILABLE","outcomeUnknown":false,"message":"Goal preparation ended before command"});
                                } else {
                                    let 结果 = if 更新 {
                                        服务.更新目标(objective.expect("validated objective")).await.map(|值| 值.map(Some))
                                    } else if 清除 {
                                        服务.清除().await.map(|值| 值.map(|()| None::<Value>))
                                    } else {
                                        服务.暂停().await
                                    };
                                    match 结果 {
                                        Ok(Ok(_)) if 清除 => 帧["result"] = json!({}),
                                        Ok(Ok(目标)) => 帧["result"] = json!({"goal":目标}),
                                        Ok(Err(编排错误::请求(恢复请求错误::不可用))) if 更新 || 清除 => 帧["error"] = json!({"code":"GOAL_RECOVERY_UNAVAILABLE","outcomeUnknown":false,"message":"Goal command was not dispatched"}),
                                        _ => 帧["error"] = json!({"code":"CODEX_THREAD_GOAL_OUTCOME_UNKNOWN","outcomeUnknown":true,"action":"holdQueue","message":"Goal command outcome is unknown"}),
                                    }
                                }
                                if 控制.输出协调响应(帧).await.is_err() { let _ = 失败发送.send(()).await; }
                            });
                        } else {
                            帧["error"] = json!({"code":"GOAL_RECOVERY_UNAVAILABLE","outcomeUnknown":false,"message":"Goal command is unavailable"});
                            if let Err(e) = 输出(输出队列, 字节, 帧) { break Err(e.into()); }
                        }
                    },
                    Some("goal/turnRequest") => {
                        let 字符串 = |键: &str| 消息.get(键).and_then(Value::as_str).unwrap_or("").to_owned();
                        let 操作 = 字符串("operationId");
                        let 线程 = 字符串("threadId");
                        let 编号 = 字符串("requestId");
                        let 代次文本 = 字符串("generation");
                        let 轮次 = 字符串("turnId");
                        let 方法 = 字符串("method");
                        if 编号.is_empty() || 编号.len() > 1024 { break Err("invalid turn requestId".into()); }
                        if 恢复请求编号.contains(&编号) { break Err("duplicate requestId".into()); }
                        let 代次 = 代次文本.parse::<u64>().ok().filter(|值| *值 > 0 && 值.to_string() == 代次文本);
                        let 参数 = &消息["params"];
                        let 有效参数 = match 方法.as_str() {
                            "turn/steer" => 参数.as_object().is_some_and(|值| 值.len() == 3)
                                && 参数["threadId"] == 线程 && 参数["expectedTurnId"] == 轮次 && 参数["input"].is_array(),
                            "turn/interrupt" => 参数.as_object().is_some_and(|值| 值.len() == 2)
                                && 参数["threadId"] == 线程 && 参数["turnId"] == 轮次,
                            _ => false,
                        };
                        let 超时 = 消息.get("requestTimeoutMs").and_then(Value::as_u64).filter(|值| *值 > 0);
                        let 截止 = 超时.and_then(|值| tokio::time::Instant::now().checked_add(Duration::from_millis(值)));
                        let 有效 = 消息.as_object().is_some_and(|值| 值.len() == 9)
                            && !操作.is_empty() && !线程.is_empty() && !轮次.is_empty()
                            && 代次.is_some() && 截止.is_some() && 有效参数
                            && 恢复请求编号.len() < 64
                            && (方法 == "turn/interrupt" || !配对协调.内存是否已隔离(&线程))
                            && 活动.get(&线程).is_some_and(|项| 项.操作 == 操作 && Some(项.代次) == 代次);
                        let mut 帧 = json!({"type":"goal/turnResponse","requestId":编号,"operationId":操作,"threadId":线程,"generation":代次文本,"turnId":轮次,"command":方法});
                        if !有效 || !命令预算.预留(&编号, serde_json::to_vec(&消息).map_or(usize::MAX, |值| 值.len())) {
                            帧["error"] = json!({"code":"GOAL_RECOVERY_UNAVAILABLE","message":"Invalid or unavailable turn request"});
                            if let Err(e) = 输出(输出队列, 字节, 帧) { break Err(e.into()); }
                        } else {
                            恢复请求编号.insert(编号.clone());
                            轮次帧.insert(编号.clone(), 帧.clone());
                            let 控制 = 控制.clone();
                            let 发送 = 恢复发送.clone();
                            let 参数 = 参数.clone();
                            let 等待初始响应 = 运行协调表.contains_key(&线程);
                            let 截止 = 截止.expect("validated deadline");
                            tokio::spawn(async move {
                                let 身份 = || twinny_core::codex::goal_controller::目标身份 {
                                    操作: 操作.clone(), 线程: 线程.clone(), 代次: 代次.unwrap(),
                                };
                                if 等待初始响应 && !matches!(tokio::time::timeout_at(截止, 控制.等待运行暂停就绪(身份())).await, Ok(Ok(()))) {
                                    帧["error"] = 恢复错误(恢复请求错误::不可用);
                                    let _ = 发送.send((编号, 帧)).await;
                                    return;
                                }
                                let 剩余 = 截止.saturating_duration_since(tokio::time::Instant::now());
                                if 剩余.is_zero() {
                                    帧["error"] = 恢复错误(恢复请求错误::不可用);
                                    let _ = 发送.send((编号, 帧)).await;
                                    return;
                                }
                                if 控制.轮次请求有序(编号.clone(), 身份(), 轮次, 方法, 参数, 剩余).await.is_err() {
                                    帧["error"] = 恢复错误(恢复请求错误::结果未知);
                                    let _ = 发送.send((编号, 帧)).await;
                                }
                            });
                        }
                    },
                    Some(种类 @ ("goal/prepareRequest" | "goal/recoveryRequest" | "goal/recoveryBegin" | "goal/recoveryReady" | "goal/recoveryLeaseLost")) => {
                        let 操作 = 消息.get("operationId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 线程 = 消息.get("threadId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 编号 = 消息.get("requestId").and_then(Value::as_str).unwrap_or("").to_owned();
                        if 编号.is_empty() || 编号.len() > 1024 { break Err("invalid recovery requestId".into()); }
                        if 恢复请求编号.contains(&编号) { break Err("duplicate recovery requestId".into()); }
                        let 代次 = 消息.get("generation").and_then(Value::as_str).and_then(|值| 值.parse::<u64>().ok());
                        let 长度正确 = 消息.as_object().is_some_and(|对象| 对象.len() == if 种类 == "goal/prepareRequest" { 8 } else if 种类 == "goal/recoveryRequest" { 7 } else { 4 });
                        let 请求有效 = !matches!(种类, "goal/prepareRequest" | "goal/recoveryRequest") || (消息.get("method").and_then(Value::as_str).is_some_and(|方法| !方法.is_empty()) && 消息.get("params").is_some_and(Value::is_object) && 消息.get("requestTimeoutMs").and_then(Value::as_u64).is_some_and(|超时| 超时 > 0));
                        let 错误 = if 种类 != "goal/prepareRequest" { Some("recovery is unavailable until migration ownership is established") }
                            else if 运行租约表.contains_key(&线程) { Some("Goal preparation is owned by the running operation") }
                            else if 操作.is_empty() || 线程.is_empty() || !长度正确 || !请求有效 { Some("invalid recovery command") }
                            else if !活动.get(&线程).is_some_and(|项| 项.操作 == 操作) { Some("operation is not tracked for this thread") }
                            else if 种类 == "goal/prepareRequest" && !活动.get(&线程).is_some_and(|项| Some(项.代次) == 代次) { Some("generation does not match") }
                            else if 恢复请求编号.len() >= 64 { Some("too many recovery commands") } else { None };
                        let 错误 = 错误.or_else(|| (!命令预算.预留(&编号, serde_json::to_vec(&消息).map_or(usize::MAX, |值| 值.len()))).then_some("recovery command byte budget exhausted"));
                        if let Some(错误) = 错误 {
                            let 值 = json!({"type":if 种类 == "goal/prepareRequest" {"goal/preparationResponse"} else {"goal/recoveryResponse"},"requestId":编号,"operationId":操作,"threadId":线程,"command":种类,"error":{"code":"GOAL_RECOVERY_UNAVAILABLE","message":错误}});
                            if let Err(e) = 输出(输出队列, 字节, 值) { break Err(e.into()); }
                        } else {
                            恢复请求编号.insert(编号.clone());
                            let 控制 = 控制.clone();
                            let 发送 = 恢复发送.clone();
                            let 种类 = 种类.to_owned();
                            tokio::spawn(async move {
                                let 结果: Result<Value, Value> = match 种类.as_str() {
                                    "goal/prepareRequest" => {
                                        let (屏障, 确认) = tokio::sync::oneshot::channel();
                                        let 结果 = 控制.准备请求(twinny_core::codex::goal_controller::目标身份 { 操作: 操作.clone(), 线程: 线程.clone(), 代次: 代次.unwrap() }, 消息["method"].as_str().unwrap().to_owned(), 消息["params"].clone(), Duration::from_millis(消息["requestTimeoutMs"].as_u64().unwrap()), 屏障).await;
                                        let 屏障结果 = 确认.await;
                                        match 结果 {
                                            Ok(值) => 屏障结果.map(|()| 值).map_err(|_| 恢复错误(恢复请求错误::已关闭)),
                                            Err(错误) => Err(恢复错误(错误)),
                                        }
                                    },
                                    "goal/recoveryRequest" => 控制.恢复请求(线程.clone(), 消息["method"].as_str().unwrap().to_owned(), 消息["params"].clone(), Duration::from_millis(消息["requestTimeoutMs"].as_u64().unwrap())).await.map_err(恢复错误),
                                    "goal/recoveryBegin" => 控制.开始恢复激活周期(线程.clone()).await.map(|()| json!({})).map_err(|_| json!({"code":"GOAL_RECOVERY_UNAVAILABLE","message":"Recovery activation is unavailable"})),
                                    "goal/recoveryReady" => 控制.恢复就绪(线程.clone()).await.map(|()| json!({})).map_err(|_| json!({"code":"GOAL_RECOVERY_UNAVAILABLE","message":"Recovery is not ready"})),
                                    "goal/recoveryLeaseLost" => 控制.恢复租约失权(线程.clone()).await.map(|已跟踪| json!({"tracked":已跟踪})).map_err(|_| json!({"code":"GOAL_RECOVERY_CLOSED","message":"Recovery controller is closed"})),
                                    _ => unreachable!(),
                                };
                                let mut 值 = json!({"type":if 种类 == "goal/prepareRequest" {"goal/preparationResponse"} else {"goal/recoveryResponse"},"requestId":编号,"operationId":操作,"threadId":线程,"command":种类});
                                match 结果 { Ok(结果) => 值["result"] = 结果, Err(错误) => 值["error"] = 错误 }
                                let _ = 发送.send((编号, 值)).await;
                            });
                        }
                    },
                    Some("goal/stop") => {
                        let 操作 = 消息.get("operationId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 线程 = 消息.get("threadId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 值 = if 操作.is_empty() || 线程.is_empty() || 消息.as_object().is_none_or(|o| o.len() != 3) {
                            json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"message":"invalid stop command"})
                        } else if 停止中.contains(&线程) {
                            json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"message":"stop is already pending"})
                        } else if 活动.get(&线程).is_some_and(|当前| 当前.操作 != 操作)
                            || 准备任务.get(&线程).is_some_and(|当前| 当前.操作 != 操作) {
                            json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"message":"operation does not match thread"})
                        } else {
                            if !运行租约表.get(&线程).is_some_and(|项| 项.已终态) && let Some(项) = 准备任务.remove(&线程) {
                                准备字节 -= 项.字节;
                                项.句柄.abort();
                                原始隔离.标记未知(Some(线程.clone()));
                            }
                            if let Some(项) = 活动.get(&线程) {
                                let 代次 = 项.代次;
                                原始隔离.标记未知(Some(线程.clone()));
                                停止中.insert(线程.clone());
                                let 控制 = 控制.clone();
                                let 发送 = 停止发送.clone();
                                tokio::spawn(async move {
                                    let 结果 = 控制.结束跟踪(线程.clone()).await;
                                    let _ = 发送.send((线程, 操作, Some(代次), 结果)).await;
                                });
                                continue;
                            }
                            json!({"type":"goal/stopped","operationId":操作,"threadId":线程,"tracked":false})
                        };
                        if let Err(e) = 输出(输出队列, 字节, 值) { break Err(e.into()); }
                    },
                    _ => break Err("invalid bridge command".into()),
                },
            }},

        }
    };
    kody服务.停止接收评论写入();
    for (_, 项) in 准备任务.drain() {
        项.句柄.abort();
    }
    // 先保留原操作错误；清理报告是独立事实，不能改写 Goal 或 Exited。
    let 原错误输出 = if let Err(错误) = &结果 {
        输出(输出队列, 字节, json!({"type":"error","message":错误}))
    } else {
        Ok(())
    };
    if let Some(任务) = 关闭任务 {
        let _ = tokio::time::timeout(清理等待上限, 任务).await;
    } else if !上游已结束 {
        let _ = tokio::time::timeout(清理等待上限, 控制.关闭()).await;
    }
    let 报告 = tokio::time::timeout(清理等待上限, 控制.清理报告())
        .await
        .ok()
        .and_then(Result::ok);
    let 回执交接 = kody服务.等待评论回执交接(清理等待上限).await;
    原错误输出.map_err(str::to_owned)?;
    let 回执诊断 = [
        (
            回执交接.等待超时,
            "KODY_RECEIPT_PENDING: Kody 评论写入或回执落盘尚未完成，补审预留已保留",
        ),
        (
            回执交接.落盘失败,
            "KODY_RECEIPT_WRITE_FAILED: Kody 本地评论回执写入失败，补审预留已保留",
        ),
    ];
    for (_, 诊断) in 回执诊断.iter().filter(|(需报告, _)| *需报告) {
        输出(输出队列, 字节, json!({"type":"stderr","message":诊断})).map_err(str::to_owned)?;
    }
    输出(输出队列, 字节, 清理帧(报告.as_ref())).map_err(str::to_owned)?;
    Ok(关闭成功(结果.is_ok(), 报告.as_ref()) && !回执诊断.iter().any(|(需报告, _)| *需报告))
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut args = std::env::args_os().skip(1);
    let first_arg = args.next();
    if first_arg.as_deref() == Some(std::ffi::OsStr::new("--attachment-session")) {
        let (Some(工作区), 配置域, None) = (args.next(), args.next(), args.next()) else {
            std::process::exit(1);
        };
        if twinny_core::workspace_file::授权附件会话(
            std::path::Path::new(&工作区),
            配置域.as_deref().map(std::path::Path::new),
            io::stdin().lock(),
            io::stdout().lock(),
        )
        .is_err()
        {
            std::process::exit(1);
        }
        return;
    }
    let (输入发送, 输入) = mpsc::channel(队列上限);
    let 解析结果 = 解析参数();
    if let Ok(配置) = &解析结果 {
        输入线程(输入发送, Arc::clone(&配置.审查关停已到达));
    }
    let (输出发送, 输出接收) = mpsc::channel(输出条数上限);
    let 字节 = Arc::new(AtomicUsize::new(0));
    let (完成发送, mut 完成) = oneshot::channel();
    let 进度 = Arc::new(Mutex::new(None::<Instant>));
    输出线程(输出接收, 完成发送, Arc::clone(&字节), Arc::clone(&进度));
    let (停滞发送, mut 停滞接收) = oneshot::channel();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let 停滞 = 进度
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some_and(|开始| 开始.elapsed() >= 写入超时);
            if 停滞 {
                let _ = 停滞发送.send(());
                break;
            }
        }
    });
    let mut 输出状态 = 输出状态::default();
    let 结果 = match 解析结果 {
        Ok(配置) => {
            运行(
                配置,
                输入,
                &输出发送,
                &字节,
                &mut 完成,
                &mut 停滞接收,
                &mut 输出状态,
            )
            .await
        }
        Err(e) => Err(e),
    };
    let 失败 = !matches!(结果, Ok(true));
    if let Err(e) = 结果 {
        let _ = 输出(&输出发送, &字节, json!({"type":"error","message":e}));
    }
    drop(输出发送);
    // 若客户端不再读取，不能无限等待输出线程。
    let 输出成功 =
        !输出状态.已结束 && matches!(tokio::time::timeout(写入超时, 完成).await, Ok(Ok(Ok(()))));
    let 存在未交付的未知评论 = 输出状态
        .审查服务
        .as_ref()
        .is_some_and(|服务| 服务.存在未交付的未知评论());
    if 存在未交付的未知评论 {
        // 标准错误也可能与已停滞的输出共用管道。
        let (通知, 完成) = oneshot::channel();
        let _ = std::thread::Builder::new().spawn(move || {
            let _ = writeln!(
                io::stderr().lock(),
                "KODY_COMMENT_OUTCOME_UNKNOWN: GitHub 评论提交结果未知，补审预留已保留"
            );
            let _ = 通知.send(());
        });
        let _ = tokio::time::timeout(Duration::from_millis(200), 完成).await;
    }
    if 输出状态.已确认停滞 {
        std::process::exit(输出停滞退出码);
    }
    if 失败 || !输出成功 || 存在未交付的未知评论 {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 未知评论仅在输出刷新成功后确认() {
        struct 刷新失败;
        impl Write for 刷新失败 {
            fn write(&mut self, 字节: &[u8]) -> io::Result<usize> {
                Ok(字节.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }
        let 确认次数 = Arc::new(AtomicUsize::new(0));
        let 待确认行 = || {
            let 次数 = 确认次数.clone();
            待输出行 {
                内容: b"{}".to_vec(),
                刷新后确认: Some(Box::new(move || {
                    次数.fetch_add(1, Ordering::AcqRel);
                })),
            }
        };
        let 进度 = Mutex::new(None);
        assert!(写出一行(&mut 刷新失败, &进度, 待确认行()).is_err());
        assert_eq!(确认次数.load(Ordering::Acquire), 0);
        let mut 缓冲 = Vec::new();
        assert_eq!(写出一行(&mut 缓冲, &进度, 待确认行()).unwrap(), 2);
        assert_eq!(缓冲, b"{}\n");
        assert_eq!(确认次数.load(Ordering::Acquire), 1);
    }

    fn 测试审查请求(编号: &str, 截止时间: Instant) -> Kody待派发请求 {
        Kody待派发请求 {
            编号: 编号.into(),
            命令: 已授权审查命令::解析("/kody help", Kody调用者::宿主).unwrap(),
            上下文: Kody运行上下文 {
                工作树: ".".into(),
                配置指纹: String::new(),
                范围指纹: String::new(),
                调用者: Kody调用者::宿主,
                截止时间,
                审查写入启动截止时间: None,
            },
        }
    }

    #[test]
    fn 会话命令先进先出且关停只移除等待项() {
        let 关停 = AtomicBool::new(false);
        let mut 队列 = Kody会话排队::default();
        let 请求 = |编号| 测试审查请求(编号, Instant::now() + Duration::from_secs(10));
        assert_eq!(队列.提交("甲", 请求("1")).unwrap().编号, "1");
        for 编号 in ["2", "3", "4"] {
            assert!(!队列.已满("甲"));
            assert!(队列.提交("甲", 请求(编号)).is_none());
        }
        assert!(队列.已满("甲"));
        assert_eq!(队列.提交("乙", 请求("5")).unwrap().编号, "5");
        assert_eq!(队列.完成("甲", &关停).unwrap().编号, "2");
        assert_eq!(队列.完成("甲", &关停).unwrap().编号, "3");
        assert!(审查关停请求(
            &json!({"type":"command/drain","requestId":"drain"})
        ));
        assert!(!审查关停请求(
            &json!({"type":"command/drain","requestId":""})
        ));
        关停.store(true, Ordering::Release);
        // 正在执行的命令完成后，仍把下一项留给关停处理。
        assert!(队列.完成("甲", &关停).is_none());
        assert_eq!(
            队列.取消等待().map(|请求| 请求.编号).collect::<Vec<_>>(),
            ["4"]
        );
        assert!(队列.完成("乙", &关停).is_none());
        assert!(队列.完成("甲", &关停).is_none());
    }

    #[tokio::test]
    async fn 排队命令派发时沿用原有期限() {
        let 服务 = Arc::new(Kody服务::default());
        let (发送, mut 接收) = mpsc::channel(2);
        let 现在 = Instant::now();
        for (编号, 截止, 原因) in [
            ("过期", 现在, "Kody 命令已在派发前过期"),
            (
                "不足",
                现在 + Duration::from_millis(500),
                "Kody 命令剩余时间不足，未派发",
            ),
        ] {
            派发_kody请求(&服务, &发送, Some("甲".into()), 测试审查请求(编号, 截止));
            let (_, _, 帧, 评论提交结果未知) =
                tokio::time::timeout(Duration::from_secs(2), 接收.recv())
                    .await
                    .unwrap()
                    .unwrap();
            assert!(!评论提交结果未知);
            assert_eq!(帧["error"]["code"], "COMMAND_EXPIRED");
            assert_eq!(帧["error"]["message"], 原因);
        }
    }

    #[tokio::test]
    async fn 退出前保留已确认的重试清理结果() {
        let mut 清理任务 = tokio::task::JoinSet::new();
        let 已完成 = 清理任务.spawn(async { true });
        let 未完成 = 清理任务.spawn(std::future::pending::<bool>());
        tokio::time::timeout(Duration::from_secs(2), async {
            while !已完成.is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let mut 待交付 = HashMap::from([
            (
                已完成.id(),
                待交付重试冲突 {
                    请求编号: json!(5),
                    票据: Some(1),
                    已隔离会话: Some("closed".into()),
                },
            ),
            (
                未完成.id(),
                待交付重试冲突 {
                    请求编号: json!(6),
                    票据: Some(2),
                    已隔离会话: Some("pending".into()),
                },
            ),
        ]);
        let (发送, mut 接收) = mpsc::channel(2);
        交付退出前的重试冲突(&mut 清理任务, &mut 待交付, &发送, &AtomicUsize::new(0)).unwrap();
        let 已确认: Value = serde_json::from_slice(&接收.try_recv().unwrap().内容).unwrap();
        let 未确认: Value = serde_json::from_slice(&接收.try_recv().unwrap().内容).unwrap();
        assert_eq!(已确认["ticket"], 1);
        assert_eq!(已确认["message"]["error"]["data"]["cleanupConfirmed"], true);
        assert_eq!(未确认["ticket"], 2);
        assert_eq!(
            未确认["message"]["error"]["data"]["cleanupConfirmed"],
            false
        );
    }

    #[tokio::test]
    async fn 票据超限不触及上游发送边界() {
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-ticket-boundary-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&目录).unwrap();
        let 夹具 = 目录.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
        let 夹具源码 = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/bridge_ticket_limit_upstream.rs");
        assert!(
            std::process::Command::new("rustc")
                .arg(夹具源码)
                .arg("-o")
                .arg(&夹具)
                .status()
                .unwrap()
                .success()
        );
        let (观察发送, mut 观察接收) = mpsc::unbounded_channel();
        let 配置 = 配置 {
            codex: 夹具,
            cwd: 目录.clone(),
            home: Some(目录.clone()),
            hook: None,
            审查关停已到达: Arc::new(AtomicBool::new(false)),
            测试闸门: Some(Arc::new(测试闸门 {
                引用: Mutex::new(None),
                原始检查目录: None,
                发送观察: Some(观察发送),
            })),
        };
        let (输入发送, 输入) = mpsc::channel(队列上限);
        let (输出发送, mut 输出接收) = mpsc::channel(输出条数上限);
        let 任务 = tokio::spawn(async move {
            let 字节 = AtomicUsize::new(0);
            let (_结束发送, mut 结束) = oneshot::channel();
            let (_停滞发送, mut 停滞) = oneshot::channel();
            运行(
                配置,
                输入,
                &输出发送,
                &字节,
                &mut 结束,
                &mut 停滞,
                &mut 输出状态::default(),
            )
            .await
        });
        for 票据 in 1..=原始请求上限 {
            输入发送.send(Ok(json!({"type":"sendCancelable","ticket":票据,"message":{"id":票据,"method":"test/request"}}))).await.unwrap();
            let 消息 = tokio::time::timeout(Duration::from_secs(5), 观察接收.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(消息["id"], 票据);
        }
        let 审批 = tokio::time::timeout(Duration::from_secs(5), 输出接收.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&审批.内容).unwrap()["message"]["id"],
            "approval"
        );
        输入发送
            .send(Ok(
                json!({"type":"send","message":{"id":"approval","result":{}}}),
            ))
            .await
            .unwrap();
        let 回复 = tokio::time::timeout(Duration::from_secs(5), 观察接收.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(回复["id"], "approval");
        输入发送.send(Ok(json!({"type":"sendCancelable","ticket":33,"message":{"id":33,"method":"test/request"}}))).await.unwrap();
        let 结果 = tokio::time::timeout(Duration::from_secs(30), 任务)
            .await
            .unwrap()
            .unwrap();
        assert!(!结果.unwrap());
        let 帧: Vec<Value> = std::iter::from_fn(|| 输出接收.try_recv().ok())
            .map(|行| serde_json::from_slice(&行.内容).unwrap())
            .collect();
        assert!(
            帧.iter()
                .any(|值| 值["type"] == "error"
                    && 值["message"] == "too many pending bridge requests")
        );
        assert!(观察接收.try_recv().is_err(), "超限请求触及上游发送边界");
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    async fn 封存检查超时仍占用名额并在结束后恢复() {
        use 原始检查结果::{可派发, 工具配对隔离, 检查未完成};

        let 名额 = Arc::new(tokio::sync::Semaphore::new(1));
        let (开始发送, 开始接收) = oneshot::channel();
        let (释放发送, 释放接收) = std::sync::mpsc::channel();
        let 检查 = tokio::spawn(有界封存检查(
            名额.clone(),
            Duration::from_millis(50),
            move || {
                let _ = 开始发送.send(());
                let _ = 释放接收.recv();
                可派发
            },
        ));
        开始接收.await.unwrap();
        assert_eq!(检查.await.unwrap(), 检查未完成);
        assert_eq!(
            有界封存检查(名额.clone(), Duration::from_secs(1), || 可派发).await,
            检查未完成
        );
        释放发送.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if 名额.available_permits() == 1 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            有界封存检查(名额.clone(), Duration::from_secs(1), || 可派发).await,
            可派发
        );
        assert_eq!(
            有界封存检查(名额.clone(), Duration::from_secs(1), || {
                工具配对隔离
            })
            .await,
            工具配对隔离
        );
        assert_eq!(
            有界封存检查(名额, Duration::from_secs(1), || panic!("check failed")).await,
            检查未完成
        );
    }

    #[test]
    fn 在途命令预算拒绝超额并释放一次() {
        let mut 预算 = 在途命令预算 {
            上限: 10,
            ..Default::default()
        };
        assert!(预算.预留("turn", 6));
        assert!(!预算.预留("recovery", 5));
        assert!(!预算.预留("turn", 1));
        assert!(!预算.预留("overflow", usize::MAX));
        预算.释放("turn");
        预算.释放("turn");
        assert!(预算.预留("recovery", 10));
        预算.释放("recovery");
        assert_eq!(预算.字节, 0);
    }

    #[test]
    fn 主目录遵循上游默认值及相对工作目录() {
        let cwd = std::env::current_dir().unwrap();
        let 用户 = cwd.join("example-user");
        assert_eq!(
            解析主目录(None, &cwd, Some(用户.clone())),
            Some(用户.join(".codex"))
        );
        assert_eq!(
            解析主目录(Some(std::ffi::OsStr::new("")), &cwd, Some(用户.clone())),
            Some(用户.join(".codex"))
        );
        assert_eq!(
            解析主目录(Some(std::ffi::OsStr::new(".")), &cwd, None),
            Some(cwd.canonicalize().unwrap())
        );
        assert_eq!(
            解析主目录(
                Some(std::ffi::OsStr::new("nonexistent-codex-home")),
                &cwd,
                Some(用户)
            ),
            None
        );
        assert_eq!(解析主目录(None, &cwd, None), None);
    }

    #[test]
    fn 恢复参数接受一致的准备字段并拒绝冲突() {
        let mut 消息 = json!({"type":"goal/resume","operationId":"op","threadId":"t",
            "model":"m","modelProvider":"p","reasoningEffort":null,
            "resumeParams":{"threadId":"t","model":"m","modelProvider":"p","cwd":"."},
            "requestTimeoutMs":1000,"completionTimeoutMs":0});
        let (_, 参数, _, _) = 解析恢复参数(&消息).unwrap();
        assert_eq!(
            参数.会话参数,
            json!({"cwd":"."}).as_object().unwrap().clone()
        );
        for 键 in ["threadId", "model", "modelProvider"] {
            let 原值 = 消息["resumeParams"][键].clone();
            消息["resumeParams"][键] = json!("different");
            assert!(解析恢复参数(&消息).is_err(), "{键}");
            消息["resumeParams"][键] = 原值;
        }
        消息["resumeParams"] = json!({"cwd":"."});
        assert!(解析恢复参数(&消息).is_ok());
    }

    #[tokio::test]
    async fn 桥子进程入口() {
        let Some(程序) = std::env::var_os("TWINNY_BRIDGE_TEST_FIXTURE") else {
            return;
        };
        let 目录 = PathBuf::from(std::env::var_os("TWINNY_BRIDGE_TEST_HOME").unwrap());
        let 闸门 = Arc::new(测试闸门 {
            引用: Mutex::new(None),
            原始检查目录: std::env::var_os("TWINNY_TEST_RAW_GATE").map(PathBuf::from),
            发送观察: None,
        });
        let 配置 = 配置 {
            codex: 程序.into(),
            cwd: 目录.clone(),
            home: Some(目录),
            hook: None,
            审查关停已到达: Arc::new(AtomicBool::new(false)),
            测试闸门: Some(闸门),
        };
        println!();
        let (输入发送, 输入) = mpsc::channel(队列上限);
        输入线程(输入发送, Arc::clone(&配置.审查关停已到达));
        let (输出发送, 输出接收) = mpsc::channel(输出条数上限);
        let 字节 = Arc::new(AtomicUsize::new(0));
        let (完成发送, mut 完成) = oneshot::channel();
        输出线程(输出接收, 完成发送, 字节.clone(), Arc::new(Mutex::new(None)));
        let (_停滞发送, mut 停滞) = oneshot::channel();
        let 结果 = 运行(
            配置,
            输入,
            &输出发送,
            &字节,
            &mut 完成,
            &mut 停滞,
            &mut 输出状态::default(),
        )
        .await;
        drop(输出发送);
        tokio::time::timeout(Duration::from_secs(15), 完成)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        结果.unwrap();
    }

    struct 测试桥进程 {
        子进程: std::process::Child,
        输入: std::process::ChildStdin,
        输出: std::sync::mpsc::Receiver<Value>,
        诊断: Arc<Mutex<Vec<String>>>,
    }

    impl Drop for 测试桥进程 {
        fn drop(&mut self) {
            let _ = self.子进程.kill();
            let _ = self.子进程.wait();
        }
    }

    impl 测试桥进程 {
        fn 发送(&mut self, 帧: Value) {
            writeln!(self.输入, "{帧}").unwrap();
            self.输入.flush().unwrap();
        }
        #[track_caller]
        fn 读取(&mut self) -> Value {
            match self.输出.recv_timeout(Duration::from_secs(15)) {
                Ok(帧) => 帧,
                Err(错误) => {
                    let 状态 = self.子进程.try_wait();
                    let 诊断 = self.诊断.lock().unwrap();
                    panic!("bridge frame unavailable: {错误}; child={状态:?}; output={诊断:?}")
                }
            }
        }
    }

    #[test]
    fn 检查期间保持顺序取消及运行租约隔离() {
        let 源码 = include_str!("../../tests/twinny_app_server_bridge.rs");
        let 夹具 = 源码.split("const 夹具: &str = r##\"").nth(1).unwrap().split("\"##;").next().unwrap()
            .replace("let mut out = io::stdout().lock();", "let mut out = io::stdout();")
            .replace(r#"} else if line.contains("test/first") {"#, r#"} else if line.contains("test/async-notification") {
   let path = std::path::PathBuf::from(std::env::var_os("TWINNY_TEST_RAW_GATE").unwrap());
   std::thread::spawn(move || {
    while !path.join("entered").exists() { std::thread::sleep(std::time::Duration::from_millis(5)); }
    println!("{{\"method\":\"test/check-progress\"}}");
   });
   writeln!(out, "{{\"id\":{},\"result\":true}}", request_id(&line)).unwrap();
  } else if line.contains("test/first") {"#);
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-raw-check-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&目录).unwrap();
        let 源 = 目录.join("fixture.rs");
        let 程序 = 目录.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&源, &夹具).unwrap();
        assert!(
            std::process::Command::new("rustc")
                .arg(&源)
                .arg("-o")
                .arg(&程序)
                .status()
                .unwrap()
                .success()
        );
        let mut 子进程 = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::桥子进程入口", "--nocapture"])
            .env("TWINNY_BRIDGE_TEST_FIXTURE", &程序)
            .env("TWINNY_BRIDGE_TEST_HOME", &目录)
            .env("TWINNY_TEST_RAW_GATE", &目录)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let 输入 = 子进程.stdin.take().unwrap();
        let stdout = 子进程.stdout.take().unwrap();
        let (发送, 输出) = std::sync::mpsc::channel();
        let 诊断 = Arc::new(Mutex::new(Vec::new()));
        let 子诊断 = 诊断.clone();
        std::thread::spawn(move || {
            for 行 in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(帧) = serde_json::from_str::<Value>(&行) {
                    if 发送.send(帧).is_err() {
                        break;
                    }
                } else {
                    子诊断.lock().unwrap().push(行);
                }
            }
        });
        let mut 桥 = 测试桥进程 {
            子进程,
            输入,
            输出,
            诊断,
        };
        桥.发送(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
        assert_eq!(桥.读取()["message"]["id"], 1);
        桥.发送(json!({"type":"send","message":{"method":"initialized"}}));
        桥.读取();
        桥.读取();
        桥.发送(json!({"type":"send","message":{"id":40,"method":"test/async-notification"}}));
        assert_eq!(桥.读取()["message"]["id"], 40);
        let 等待进入 = || {
            let 截止 = Instant::now() + Duration::from_secs(5);
            while !目录.join("entered").exists() {
                assert!(Instant::now() < 截止, "check did not start");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        std::fs::write(目录.join("hold"), b"").unwrap();
        桥.发送(json!({"type":"send","message":{"id":41,"method":"test/readonly-ping","params":{"threadId":"t"}}}));
        等待进入();
        assert_eq!(桥.读取()["message"]["method"], "test/check-progress");
        桥.发送(json!({"type":"send","message":{"id":42,"method":"test/readonly-ping","params":{"threadId":"s"}}}));
        assert!(matches!(
            桥.输出.recv_timeout(Duration::from_millis(150)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ));
        std::fs::remove_file(目录.join("hold")).unwrap();
        assert_eq!(桥.读取()["message"]["id"], 41);
        assert_eq!(桥.读取()["message"]["id"], 42);

        std::fs::remove_file(目录.join("entered")).unwrap();
        std::fs::remove_file(目录.join("exited")).unwrap();
        std::fs::write(目录.join("hold"), b"").unwrap();
        桥.发送(json!({"type":"sendCancelable","ticket":1,"message":{"id":43,"method":"test/readonly-ping","params":{"threadId":"t"}}}));
        等待进入();
        桥.发送(json!({"type":"cancelRequest","ticket":1}));
        桥.发送(json!({"type":"send","message":{"id":44,"method":"test/readonly-ping"}}));
        assert_eq!(桥.读取()["message"]["id"], 44);
        桥.发送(json!({"type":"send","message":{"method":"test/notification","params":{"threadId":"t"}}}));
        let 诊断 = 桥.读取();
        assert_eq!(诊断["type"], "stderr");
        assert_eq!(
            诊断["message"],
            "Thread isolation check unavailable; notification dropped"
        );
        桥.发送(json!({"type":"sendCancelable","ticket":2,"message":{"id":45,"method":"test/readonly-ping","params":{"threadId":"t"}}}));
        let 拒绝 = 桥.读取();
        assert_eq!(拒绝["message"]["id"], 45);
        assert_eq!(拒绝["ticket"], 2);
        assert_eq!(
            拒绝["message"]["error"]["data"]["code"],
            "CODEX_THREAD_ISOLATION_CHECK_UNAVAILABLE"
        );
        std::fs::remove_file(目录.join("hold")).unwrap();
        let 截止 = Instant::now() + Duration::from_secs(5);
        while !目录.join("exited").exists() {
            assert!(Instant::now() < 截止, "cancelled check did not exit");
            std::thread::sleep(Duration::from_millis(5));
        }
        // 工作线程写入退出标记后才释放名额，允许短暂竞争并验证最终恢复。
        let 截止 = Instant::now() + Duration::from_secs(5);
        let mut 票据 = 3;
        loop {
            桥.发送(json!({"type":"sendCancelable","ticket":票据,"message":{"id":票据,"method":"test/readonly-ping","params":{"threadId":"s"}}}));
            let 帧 = 桥.读取();
            assert_eq!(帧["ticket"], 票据);
            if 帧["message"]["result"] == "pong" {
                break;
            }
            assert_eq!(
                帧["message"]["error"]["data"]["code"],
                "CODEX_THREAD_ISOLATION_CHECK_UNAVAILABLE"
            );
            assert!(Instant::now() < 截止, "检查名额未恢复");
            票据 += 1;
            std::thread::sleep(Duration::from_millis(5));
        }
        桥.发送(json!({"type":"goal/run","operationId":"lease","threadId":"t","action":{"type":"get"},"requestTimeoutMs":10000,"completionTimeoutMs":0,"resumeParams":{"threadId":"t","model":"m","modelProvider":"p"},"settingsParams":{"threadId":"t","collaborationMode":{"mode":"default","settings":{"model":"m","reasoning_effort":null}}},"model":"m","modelProvider":"p","reasoningEffort":null}));
        loop {
            let 帧 = 桥.读取();
            assert_ne!(帧["type"], "goal/rejected", "{帧}");
            if 帧["message"]["id"] == "goal-approval" {
                break;
            }
        }
        std::fs::remove_file(目录.join("entered")).unwrap();
        std::fs::write(目录.join("hold"), b"").unwrap();
        桥.发送(json!({"type":"send","message":{"id":46,"method":"test/readonly-ping","params":{"threadId":"t"}}}));
        等待进入();
        std::fs::remove_file(目录.join("hold")).unwrap();
        let 拒绝 = loop {
            let 帧 = 桥.读取();
            if 帧["message"]["id"] == 46 {
                break 帧;
            }
        };
        assert_eq!(
            拒绝["message"]["error"]["data"]["code"],
            "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"
        );
        桥.发送(json!({"type":"send","message":{"id":47,"method":"test/readonly-ping","params":{"threadId":"s"}}}));
        let 独立 = loop {
            let 帧 = 桥.读取();
            if 帧["message"]["id"] == 47 {
                break 帧;
            }
        };
        assert_eq!(独立["message"]["result"], "pong");
        桥.发送(json!({"type":"close"}));
        let 状态 = 桥.子进程.wait().unwrap();
        assert!(状态.success());
        drop(桥);
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[test]
    fn 轮次请求共享额度拒绝未派发并在响应后释放() {
        let 源码 = include_str!("../../tests/twinny_app_server_bridge.rs");
        let 夹具 = 源码
            .split("const 夹具: &str = r##\"")
            .nth(1)
            .unwrap()
            .split("\"##;")
            .next()
            .unwrap();
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-command-budget-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&目录).unwrap();
        let 源 = 目录.join("fixture.rs");
        let 程序 = 目录.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&源, 夹具).unwrap();
        assert!(
            std::process::Command::new("rustc")
                .arg(&源)
                .arg("-o")
                .arg(&程序)
                .status()
                .unwrap()
                .success()
        );
        let mut 子进程 = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::桥子进程入口", "--nocapture"])
            .env("TWINNY_BRIDGE_TEST_FIXTURE", &程序)
            .env("TWINNY_BRIDGE_TEST_HOME", &目录)
            .env("TWINNY_TEST_COMMAND_BUDGET", "1200")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let 输入 = 子进程.stdin.take().unwrap();
        let stdout = 子进程.stdout.take().unwrap();
        let (发送, 输出) = std::sync::mpsc::channel();
        let 诊断 = Arc::new(Mutex::new(Vec::new()));
        let 子诊断 = 诊断.clone();
        std::thread::spawn(move || {
            for 行 in BufReader::new(stdout).lines().map_while(Result::ok) {
                match serde_json::from_str::<Value>(&行) {
                    Ok(帧) => {
                        if 发送.send(帧).is_err() {
                            break;
                        }
                    }
                    Err(_) => {
                        let mut 诊断 = 子诊断.lock().unwrap();
                        if 诊断.len() < 20 {
                            诊断.push(行.chars().take(1024).collect());
                        }
                    }
                }
            }
        });
        let mut 桥 = 测试桥进程 {
            子进程,
            输入,
            输出,
            诊断,
        };
        桥.发送(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
        assert_eq!(桥.读取()["message"]["id"], 1);
        桥.发送(json!({"type":"send","message":{"method":"initialized"}}));
        桥.读取();
        桥.读取();
        桥.发送(json!({"type":"goal/run","operationId":"op","threadId":"t","action":{"type":"get"},"requestTimeoutMs":10000,"completionTimeoutMs":0,"resumeParams":{"threadId":"t","model":"m","modelProvider":"p"},"settingsParams":{"threadId":"t","collaborationMode":{"mode":"default","settings":{"model":"m","reasoning_effort":null}}},"model":"m","modelProvider":"p","reasoningEffort":null}));
        let 开始 = 桥.读取();
        assert_eq!(开始["type"], "goal/started");
        loop {
            let 帧 = 桥.读取();
            if 帧["message"]["id"] == "goal-approval" {
                桥.发送(json!({"type":"send","message":{"id":"goal-approval","result":{"decision":"start-turn-control"}}}));
            }
            if 帧["event"]["type"] == "turnStarted" {
                break;
            }
        }
        let 请求 = |编号: &str, 文本: String| json!({"type":"goal/turnRequest","requestId":编号,"operationId":"op","threadId":"t","generation":开始["generation"],"turnId":"control-turn","method":"turn/steer","params":{"threadId":"t","expectedTurnId":"control-turn","input":[{"type":"text","text":文本}]},"requestTimeoutMs":10000});
        桥.发送(请求("first", "x".repeat(700)));
        loop {
            if 桥.读取()["message"]["id"] == "turn-approval" {
                break;
            }
        }
        桥.发送(请求(
            "rejected",
            format!("budget-rejected-marker{}", "x".repeat(700)),
        ));
        let 拒绝 = 桥.读取();
        assert_eq!(拒绝["requestId"], "rejected");
        assert_eq!(拒绝["error"]["code"], "GOAL_RECOVERY_UNAVAILABLE");
        桥.发送(
            json!({"type":"send","message":{"id":"turn-approval","result":{"decision":"accept"}}}),
        );
        loop {
            let 帧 = 桥.读取();
            if 帧["requestId"] == "first" {
                assert_eq!(帧["result"]["accepted"], true);
                break;
            }
        }
        桥.发送(请求("after-release", "x".repeat(700)));
        loop {
            let 帧 = 桥.读取();
            if 帧["message"]["id"] == "turn-approval" {
                桥.发送(json!({"type":"send","message":{"id":"turn-approval","result":{"decision":"accept"}}}));
            }
            if 帧["requestId"] == "after-release" {
                assert_eq!(帧["result"]["accepted"], true);
                break;
            }
        }
        assert!(!目录.join("budget-rejected-dispatched").exists());
        桥.发送(json!({"type":"close"}));
        let _ = 桥.子进程.wait();
        drop(桥);
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[test]
    fn 跨进程暂存终态期间处理审批屏障及失权关闭() {
        use sha2::{Digest, Sha256};
        let 源码 = include_str!("../../tests/twinny_app_server_bridge.rs");
        let 夹具 = 源码
            .split("const 夹具: &str = r##\"")
            .nth(1)
            .unwrap()
            .split("\"##;")
            .next()
            .unwrap();
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-pending-pipes-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&目录).unwrap();
        let 源 = 目录.join("fixture.rs");
        let 程序 = 目录.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&源, 夹具).unwrap();
        assert!(
            std::process::Command::new("rustc")
                .arg(&源)
                .arg("-o")
                .arg(&程序)
                .status()
                .unwrap()
                .success()
        );
        for 场景 in ["settle", "loss", "close"] {
            let home = 目录.join(场景);
            std::fs::create_dir(&home).unwrap();
            let mut 子进程 = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tests::桥子进程入口", "--nocapture"])
                .env("TWINNY_BRIDGE_TEST_FIXTURE", &程序)
                .env("TWINNY_BRIDGE_TEST_HOME", &home)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let 输入 = 子进程.stdin.take().unwrap();
            let stdout = 子进程.stdout.take().unwrap();
            let (发送, 输出) = std::sync::mpsc::channel();
            let 诊断 = Arc::new(Mutex::new(Vec::new()));
            let 子诊断 = 诊断.clone();
            std::thread::spawn(move || {
                for 行 in BufReader::new(stdout).lines().map_while(Result::ok) {
                    match serde_json::from_str::<Value>(&行) {
                        Ok(帧) => {
                            if 发送.send(帧).is_err() {
                                break;
                            }
                        }
                        Err(_) => {
                            let mut 诊断 = 子诊断.lock().unwrap();
                            if 诊断.len() < 20 {
                                诊断.push(行.chars().take(1024).collect());
                            }
                        }
                    }
                }
            });
            let mut 桥 = 测试桥进程 {
                子进程,
                输入,
                输出,
                诊断,
            };
            桥.发送(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
            assert_eq!(桥.读取()["message"]["id"], 1);
            桥.发送(json!({"type":"send","message":{"method":"initialized"}}));
            桥.读取();
            桥.读取();
            let 目标 = |操作: &str, 线程: &str, objective: &str| json!({"type":"goal/run","operationId":操作,"threadId":线程,"action":{"type":"set","objective":objective},"requestTimeoutMs":10000,"completionTimeoutMs":10000,"resumeParams":{"threadId":线程,"model":"m","modelProvider":"p"},"settingsParams":{"threadId":线程,"collaborationMode":{"mode":"default","settings":{"model":"m","reasoning_effort":null}}},"model":"m","modelProvider":"p","reasoningEffort":null});
            桥.发送(目标("held", "t", "instant complete"));
            loop {
                let 帧 = 桥.读取();
                assert!(
                    !(帧["operationId"] == "held" && 帧["event"]["type"] == "result"),
                    "{帧}"
                );
                if 帧["type"] == "test/pending" {
                    break;
                }
            }
            assert!(goal_unknown_store::is_blocked(&home, "t").unwrap());
            if 场景 == "settle" {
                桥.发送(json!({"type":"send","message":{"id":3,"method":"test/second","params":{"threadId":"s"}}}));
                loop {
                    let 帧 = 桥.读取();
                    assert!(
                        !(帧["operationId"] == "held" && 帧["event"]["type"] == "result"),
                        "{帧}"
                    );
                    if 帧["message"]["id"] == "approval-7" {
                        桥.发送(json!({"type":"send","message":{"id":"approval-7","result":{"decision":"accept"}}}));
                    }
                    if 帧["message"]["method"] == "test/approval-received" {
                        break;
                    }
                }
                桥.发送(目标("other", "s", "my objective"));
                loop {
                    let 帧 = 桥.读取();
                    assert!(
                        !(帧["operationId"] == "held" && 帧["event"]["type"] == "result"),
                        "{帧}"
                    );
                    assert_ne!(帧["type"], "goal/rejected", "{帧}");
                    if 帧["operationId"] == "other" && 帧["event"]["type"] == "result" {
                        break;
                    }
                }
                assert!(goal_unknown_store::is_blocked(&home, "t").unwrap());
                桥.发送(json!({"type":"test/release"}));
                loop {
                    let 帧 = 桥.读取();
                    if 帧["operationId"] == "held" && 帧["event"]["type"] == "result" {
                        assert_eq!(帧["event"]["result"]["status"], "completed");
                        break;
                    }
                }
                assert!(!goal_unknown_store::is_blocked(&home, "t").unwrap());
            } else if 场景 == "loss" {
                let 锁 = home.join(format!(
                    "twinny-goal-running-{:x}.locktarget.lock",
                    Sha256::digest(b"t")
                ));
                std::fs::set_times(
                    锁,
                    std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH),
                )
                .unwrap();
                loop {
                    let 帧 = 桥.读取();
                    assert!(
                        !(帧["operationId"] == "held" && 帧["event"]["type"] == "result"),
                        "{帧}"
                    );
                    if 帧["operationId"] == "held" && 帧["event"]["outcomeUnknown"] == true {
                        break;
                    }
                }
                桥.发送(json!({"type":"test/release"}));
            }
            桥.发送(json!({"type":"close"}));
            loop {
                match 桥.输出.recv_timeout(Duration::from_secs(30)) {
                    Ok(帧) => assert!(
                        !(场景 != "settle"
                            && 帧["operationId"] == "held"
                            && 帧["event"]["type"] == "result"),
                        "{帧}"
                    ),
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(_) => panic!("bridge did not close"),
                }
            }
            assert!(桥.子进程.wait().unwrap().success());
            if 场景 != "settle" {
                assert!(goal_unknown_store::is_blocked(&home, "t").unwrap());
            }
        }
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    async fn 终态交付等待结算且失效跟踪不会交付() {
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-delivery-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&目录).unwrap();
        for 有效 in [true, false] {
            let 线程 = if 有效 { "valid" } else { "stale" };
            let 守卫 = Arc::new(RunningGuard::acquire(&目录, 线程).unwrap());
            let 引用 = 守卫.clone();
            let 监督 = tokio::spawn(std::future::pending());
            let 帧 = json!({"type":"goal/event","operationId":"op","threadId":线程,"generation":"1","event":{"type":"result"}});
            let mut 表 = HashMap::from([(
                线程.to_owned(),
                运行租约 {
                    守卫,
                    监督,
                    已终态: true,
                    准备完成: true,
                    待交付: Some(帧.clone()),
                },
            )]);
            let mut 活动 = HashMap::from([(
                线程.to_owned(),
                跟踪 {
                    操作: "op".into(),
                    代次: 1,
                    开始: Instant::now(),
                    诊断: 短轮次诊断::default(),
                },
            )]);
            let (发送, mut 接收) = mpsc::channel(4);
            let 字节 = AtomicUsize::new(0);
            let mut 隔离 = 原始隔离::default();
            交付已结算租约(&mut 表, 线程, &mut 活动, &mut 隔离, &发送, &字节)
                .await
                .unwrap();
            assert!(接收.try_recv().is_err());
            assert!(goal_unknown_store::is_blocked(&目录, 线程).unwrap());
            if !有效 {
                活动.remove(线程);
            }
            drop(引用);
            交付已结算租约(&mut 表, 线程, &mut 活动, &mut 隔离, &发送, &字节)
                .await
                .unwrap();
            if 有效 {
                assert_eq!(
                    serde_json::from_slice::<Value>(&接收.try_recv().unwrap().内容).unwrap(),
                    帧
                );
                assert!(!goal_unknown_store::is_blocked(&目录, 线程).unwrap());
            } else {
                assert!(接收.try_recv().is_err());
                assert!(goal_unknown_store::is_blocked(&目录, 线程).unwrap());
            }
        }
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    async fn 终态结算发现失权时交付未知结果并保留隔离() {
        use sha2::{Digest, Sha256};
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-settlement-loss-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&目录).unwrap();
        let 守卫 = Arc::new(RunningGuard::acquire(&目录, "t").unwrap());
        let 引用 = 守卫.clone();
        let 监督 = tokio::spawn(std::future::pending());
        let mut 表 = HashMap::from([(
            "t".to_owned(),
            运行租约 {
                守卫,
                监督,
                已终态: true,
                准备完成: true,
                待交付: Some(json!({"operationId":"op","generation":"1"})),
            },
        )]);
        let mut 活动 = HashMap::from([(
            "t".to_owned(),
            跟踪 {
                操作: "op".into(),
                代次: 1,
                开始: Instant::now(),
                诊断: 短轮次诊断::default(),
            },
        )]);
        let 锁 = 目录.join(format!(
            "twinny-goal-running-{:x}.locktarget.lock",
            Sha256::digest(b"t")
        ));
        std::fs::set_times(
            锁,
            std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH),
        )
        .unwrap();
        let (发送, mut 接收) = mpsc::channel(4);
        let 字节 = AtomicUsize::new(0);
        let mut 隔离 = 原始隔离::default();
        交付已结算租约(&mut 表, "t", &mut 活动, &mut 隔离, &发送, &字节)
            .await
            .unwrap();
        let 帧: Value = serde_json::from_slice(&接收.try_recv().unwrap().内容).unwrap();
        assert_eq!(帧["event"]["outcomeUnknown"], true);
        assert_eq!(帧["operationId"], "op");
        assert!(!隔离.可跟踪("t"));
        assert!(隔离.可跟踪("other"));
        assert!(goal_unknown_store::is_blocked(&目录, "t").unwrap());
        assert!(表.is_empty() && 活动.is_empty());
        drop(引用);
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    async fn 租约结算等待准备终态及最后检查引用() {
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-lease-settle-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&目录).unwrap();
        for 终态先到 in [true, false] {
            let 守卫 = Arc::new(RunningGuard::acquire(&目录, "t").unwrap());
            let 通知 = Arc::new(tokio::sync::Notify::new());
            let 引用 = 租约检查引用 {
                守卫: Some(守卫.clone()),
                已释放: 通知.clone(),
            };
            let 监督 = tokio::spawn(std::future::pending());
            let mut 表 = HashMap::from([(
                "t".to_owned(),
                运行租约 {
                    守卫,
                    监督,
                    已终态: 终态先到,
                    准备完成: !终态先到,
                    待交付: Some(json!({"type":"result"})),
                },
            )]);
            assert_eq!(尝试结算租约(&mut 表, "t").await.unwrap(), None);
            assert!(twinny_core::codex::goal_unknown_store::is_blocked(&目录, "t").unwrap());
            {
                let 项 = 表.get_mut("t").unwrap();
                项.已终态 = true;
                项.准备完成 = true;
            }
            assert_eq!(尝试结算租约(&mut 表, "t").await.unwrap(), None);
            assert!(表.contains_key("t"));
            drop(引用);
            tokio::time::timeout(Duration::from_secs(1), 通知.notified())
                .await
                .unwrap();
            assert_eq!(
                尝试结算租约(&mut 表, "t").await.unwrap(),
                Some(json!({"type":"result"}))
            );
            assert!(!表.contains_key("t"));
            assert!(!twinny_core::codex::goal_unknown_store::is_blocked(&目录, "t").unwrap());
        }
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    async fn 租约标记清除失败时返回错误并保持阻断() {
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-lease-fail-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&目录).unwrap();
        let 守卫 = Arc::new(RunningGuard::acquire(&目录, "t").unwrap());
        let 标记 = std::fs::read_dir(目录.join("twinny-goal-unknown-v1"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        std::fs::remove_file(&标记).unwrap();
        std::fs::create_dir(&标记).unwrap();
        let 监督 = tokio::spawn(std::future::pending());
        let mut 表 = HashMap::from([(
            "t".to_owned(),
            运行租约 {
                守卫,
                监督,
                已终态: true,
                准备完成: true,
                待交付: Some(json!({"type":"result"})),
            },
        )]);
        assert_eq!(
            尝试结算租约(&mut 表, "t").await,
            Err("Goal lease settlement failed")
        );
        assert!(twinny_core::codex::goal_unknown_store::is_blocked(&目录, "t").unwrap());
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[test]
    fn 监控器失效不能冒充输出停滞() {
        let (发送, 接收) = oneshot::channel::<()>();
        drop(发送);
        let mut 已确认 = false;
        assert_eq!(
            输出停滞原因(接收.blocking_recv(), &mut 已确认),
            "output watchdog unavailable"
        );
        assert!(!已确认);
        assert_eq!(输出停滞原因(Ok(()), &mut 已确认), "output write stalled");
        assert!(已确认);
    }

    #[test]
    fn 清理报告只输出固定分类不泄露原因() {
        let mut 报告 = CleanupReport {
            root_status: None,
            root_wait_error: None,
            先前根进程等待错误: None,
            tree: TreeCleanup::Unknown {
                reason: "secret-path".into(),
            },
            confirmed_snapshot_processes: None,
            snapshot_error: Some("secret-snapshot".into()),
        };
        assert_eq!(
            清理帧(None),
            json!({"type":"cleanup","status":"unknown","code":"PROCESS_CLEANUP_UNKNOWN"})
        );
        assert_eq!(清理帧(Some(&报告)), 清理帧(None));
        报告.tree = TreeCleanup::Failed {
            reason: "secret-failure".into(),
        };
        let 失败 = json!({"type":"cleanup","status":"failed","code":"PROCESS_CLEANUP_FAILED"});
        assert_eq!(清理帧(Some(&报告)), 失败);
        报告.tree = TreeCleanup::Unknown {
            reason: "secret".into(),
        };
        报告.root_wait_error = Some("secret-wait".into());
        assert_eq!(清理帧(Some(&报告)), 失败);
    }

    #[test]
    fn 正常关闭与清理未知分开且实际失败不成功() {
        #[cfg(unix)]
        use std::os::unix::process::ExitStatusExt;
        #[cfg(windows)]
        use std::os::windows::process::ExitStatusExt;
        let mut 报告 = CleanupReport {
            root_status: Some(std::process::ExitStatus::from_raw(0)),
            root_wait_error: None,
            先前根进程等待错误: None,
            tree: TreeCleanup::Unknown {
                reason: "unverified".into(),
            },
            confirmed_snapshot_processes: None,
            snapshot_error: Some("snapshot unavailable".into()),
        };
        assert!(关闭成功(true, Some(&报告)));
        assert!(!关闭成功(false, Some(&报告)));
        assert!(!关闭成功(true, None));
        报告.root_status = None;
        assert!(!关闭成功(true, Some(&报告)));
        报告.root_status = Some(std::process::ExitStatus::from_raw(0));
        报告.root_wait_error = Some("wait failed".into());
        assert!(!关闭成功(true, Some(&报告)));
        报告.root_wait_error = None;
        报告.tree = TreeCleanup::Failed {
            reason: "cleanup failed".into(),
        };
        assert!(!关闭成功(true, Some(&报告)));
    }

    #[test]
    fn 票据严格递增且不超出安全整数() {
        assert_eq!(新票据(&json!(1), 0), Some(1));
        assert_eq!(
            新票据(&json!(最大安全票据), 最大安全票据 - 1),
            Some(最大安全票据)
        );
        for 值 in [
            json!(0),
            json!(1),
            json!(-1),
            json!(1.5),
            json!("2"),
            json!(最大安全票据 + 1),
        ] {
            assert_eq!(新票据(&值, 1), None);
        }
        assert_eq!(新票据(&json!(最大安全票据), 最大安全票据), None);
    }

    #[test]
    fn 零完成超时表示无限且请求超时必须为正() {
        let mut 命令 = json!({"type":"goal/start","operationId":"op","threadId":"thread","action":{"type":"get"},"requestTimeoutMs":1000,"completionTimeoutMs":0});
        let 参数 = 解析目标参数(&命令).unwrap();
        assert_eq!(参数.完成超时, Duration::ZERO);
        命令["requestTimeoutMs"] = json!(0);
        assert!(解析目标参数(&命令).is_err());
        命令["requestTimeoutMs"] = json!(1000);
        命令.as_object_mut().unwrap().remove("completionTimeoutMs");
        assert!(解析目标参数(&命令).is_err());
    }

    #[test]
    fn 目标终态映射为原有轮次结果() {
        for (目标状态, 轮次状态, 预期状态, 预期错误) in [
            ("complete", Some("failed"), "completed", None),
            ("paused", Some("completed"), "completed", None),
            (
                "paused",
                Some("interrupted"),
                "interrupted",
                Some("Goal paused"),
            ),
            (
                "paused",
                Some("failed"),
                "failed",
                Some("Turn failed while Goal was paused"),
            ),
            (
                "paused",
                None,
                "failed",
                Some("Paused Goal turn status is unknown"),
            ),
            ("cleared", None, "interrupted", Some("Goal cleared")),
            (
                "blocked",
                None,
                "failed",
                Some("Goal ended with status blocked"),
            ),
            (
                "usageLimited",
                None,
                "failed",
                Some("Goal ended with status usageLimited"),
            ),
            (
                "budgetLimited",
                None,
                "failed",
                Some("Goal ended with status budgetLimited"),
            ),
        ] {
            let 事件 = 目标控制事件::结果 {
                操作: "op".into(),
                线程: "thread".into(),
                状态: 目标状态.into(),
                轮次: Some("turn".into()),
                轮次状态: 轮次状态.map(str::to_owned),
                目标: None,
                文本: "answer".into(),
            };
            let (线程, 操作, 结束, 值) = 转换目标事件(事件, Some(Duration::from_millis(42)));
            assert_eq!((线程.as_str(), 操作.as_str(), 结束), ("thread", "op", true));
            assert_eq!(值["result"]["threadId"], "thread");
            assert_eq!(值["result"]["turnId"], "turn");
            assert_eq!(值["result"]["text"], "answer");
            assert_eq!(值["result"]["status"], 预期状态);
            assert_eq!(值["result"]["durationMs"], 42);
            assert_eq!(值["result"].get("error").and_then(Value::as_str), 预期错误);
        }
    }

    #[test]
    fn 不可重试上游错误保留为错误而非成功结果() {
        let (_, _, 结束, 值) = 转换目标事件(
            目标控制事件::上游错误 {
                操作: "op".into(),
                线程: "thread".into(),
                参数: json!({"error":{"message":"failure"},"willRetry":false}),
            },
            None,
        );
        assert!(结束);
        assert_eq!(值["type"], "upstreamError");
        assert_eq!(值["code"], "CODEX_THREAD_GOAL_FAILED");
        assert_eq!(值["outcomeUnknown"], true);
        assert_eq!(值["message"], "failure");
        assert_eq!(值["params"]["error"]["message"], "failure");
        assert!(值.get("result").is_none());
    }

    #[test]
    fn 短轮次诊断不会转换成目标终态() {
        let (线程, 操作, 结束, 值) = 转换目标事件(
            目标控制事件::短轮次诊断 {
                操作: "op".into(),
                线程: "thread".into(),
                最近轮次: vec![twinny_core::codex::goal_short_turn::轮次证据 {
                    时长: Duration::from_millis(123),
                    状态: "completed".into(),
                }],
            },
            None,
        );
        assert_eq!(
            (线程.as_str(), 操作.as_str(), 结束),
            ("thread", "op", false)
        );
        assert_eq!(值["code"], "GOAL_SHORT_TURN_DIAGNOSTIC");
        assert!(值.get("turns").is_none());
    }

    #[test]
    fn 失败事件保留结果未知标志() {
        for 未知 in [false, true] {
            let (_, _, 结束, 值) = 转换目标事件(
                目标控制事件::失败 {
                    操作: "op".into(),
                    线程: "thread".into(),
                    代码: twinny_core::codex::goal_controller::目标失败代码::超时,
                    原因: "timeout".into(),
                    结果未知: 未知,
                },
                None,
            );
            assert!(结束);
            assert_eq!(值["outcomeUnknown"], 未知);
            assert_eq!(值["action"], if 未知 { "holdQueue" } else { "retainTask" });
        }
    }
}
