//! WIP：与旧进程互斥的目录租约；接入生产前须验证失权及恢复调用链。

use sha2::{Digest, Sha256};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tokio::sync::watch;
use tokio::task::JoinHandle;

const 过期毫秒: i64 = 10_000;
const 刷新间隔: Duration = Duration::from_secs(5);
const 标记名: &str = "twinny-owner";
static 临时序号: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Error)]
pub enum 锁错误 {
    #[error("Goal 锁已被持有")]
    忙碌,
    #[error("Goal 锁已失权")]
    失权,
    #[error("Goal 锁已过期，无法安全确认目录所有权")]
    过期待处理,
    #[error("Goal 锁文件操作失败")]
    文件(#[from] io::Error),
}

#[derive(Clone, Copy)]
pub enum 锁范围 {
    运行,
    恢复,
    状态,
}

struct 锁状态 {
    目录: PathBuf,
    句柄: fs::File,
    毫秒: i64,
    秒精度: bool,
    有效: bool,
}

pub struct 目标租约 {
    状态: Arc<Mutex<锁状态>>,
    刷新: JoinHandle<()>,
    失权: watch::Sender<bool>,
    _拥有锁: Option<fs::File>,
}

fn 毫秒(时间: SystemTime) -> io::Result<i64> {
    let 时长 = 时间.duration_since(UNIX_EPOCH).map_err(io::Error::other)?;
    i64::try_from(时长.as_millis()).map_err(io::Error::other)
}

fn 修改时间(目录: &Path) -> io::Result<i64> {
    毫秒(fs::metadata(目录)?.modified()?)
}

#[cfg(test)]
fn 设定时间(目录: &Path, 毫秒数: i64) -> io::Result<()> {
    let 时间 = UNIX_EPOCH + Duration::from_millis(u64::try_from(毫秒数).map_err(io::Error::other)?);
    fs::set_times(目录, fs::FileTimes::new().set_modified(时间))
}

fn 临时目录(目录: &Path) -> PathBuf {
    let mut 名称 = 目录.as_os_str().to_os_string();
    名称.push(format!(
        ".{}.{}",
        std::process::id(),
        临时序号.fetch_add(1, Ordering::Relaxed)
    ));
    PathBuf::from(名称)
}

fn 删除候选(目录: &Path) {
    let _ = fs::remove_file(目录.join(标记名));
    let _ = fs::remove_dir(目录);
}

fn 打开目录(目录: &Path) -> io::Result<fs::File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES,
        };
        fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(目录)
    }
    #[cfg(unix)]
    {
        fs::File::open(目录)
    }
}

fn 相同目录(甲: &fs::File, 乙: &fs::File) -> io::Result<bool> {
    Ok(same_file::Handle::from_file(甲.try_clone()?)?
        == same_file::Handle::from_file(乙.try_clone()?)?)
}

fn 路径仍属租约(状态: &锁状态) -> io::Result<bool> {
    相同目录(&状态.句柄, &打开目录(&状态.目录)?)
}

fn 确认已发布租约(
    句柄: &fs::File,
    目录: &Path,
    时间: i64,
    秒精度: bool,
) -> Result<i64, 锁错误> {
    确认已发布租约内部(句柄, 目录, 时间, 秒精度, || {})
}

fn 确认已发布租约内部(
    句柄: &fs::File,
    目录: &Path,
    时间: i64,
    秒精度: bool,
    检查后: impl FnOnce(),
) -> Result<i64, 锁错误> {
    if !相同目录(句柄, &打开目录(目录)?)? || 修改时间(目录)? != 时间 {
        return Err(锁错误::失权);
    }
    let 当前 = 毫秒(SystemTime::now())?;
    if 当前 - 时间 <= 过期毫秒 {
        return Ok(时间);
    }
    // 租约尚未交付；只通过原目录句柄刷新，并在交付前再次核对路径身份。
    检查后();
    let 新时间 = if 秒精度 {
        ((当前 + 999) / 1000) * 1000
    } else {
        当前
    };
    let 新时间 =
        UNIX_EPOCH + Duration::from_millis(u64::try_from(新时间).map_err(io::Error::other)?);
    句柄.set_times(fs::FileTimes::new().set_modified(新时间))?;
    let 实际 = 毫秒(句柄.metadata()?.modified()?)?;
    if !相同目录(句柄, &打开目录(目录)?)?
        || 修改时间(目录)? != 实际
        || 毫秒(SystemTime::now())? - 实际 > 过期毫秒
    {
        return Err(锁错误::失权);
    }
    Ok(实际)
}

fn 创建锁目录<C, M>(mut 创建: C, mut 读取: M) -> Result<(), 锁错误>
where
    C: FnMut() -> io::Result<()>,
    M: FnMut() -> io::Result<i64>,
{
    for _ in 0..8 {
        match 创建() {
            Ok(()) => return Ok(()),
            Err(错误) if 错误.kind() == io::ErrorKind::AlreadyExists => match 读取() {
                Ok(时间) => {
                    // 读取与删除之间可能出现新的持有者，过期目录不能安全自动回收。
                    return if 时间 >= 毫秒(SystemTime::now())? - 过期毫秒 {
                        Err(锁错误::忙碌)
                    } else {
                        Err(锁错误::过期待处理)
                    };
                }
                Err(错误) if 错误.kind() == io::ErrorKind::NotFound => continue,
                Err(错误) => return Err(错误.into()),
            },
            Err(错误) => return Err(错误.into()),
        }
    }
    Err(锁错误::忙碌)
}

fn 锁目录(根: &Path, 范围: 锁范围, 线程: &str) -> PathBuf {
    let 名称 = match 范围 {
        锁范围::状态 => "twinny-goal-resume-state.locktarget.lock".to_owned(),
        范围 => {
            let 范围 = match 范围 {
                锁范围::运行 => "running",
                锁范围::恢复 => "resume",
                锁范围::状态 => unreachable!(),
            };
            format!(
                "twinny-goal-{范围}-{:x}.locktarget.lock",
                Sha256::digest(线程.as_bytes())
            )
        }
    };
    根.join(名称)
}

fn 拥有锁路径(根: &Path, 范围: 锁范围, 线程: &str) -> PathBuf {
    let 范围 = match 范围 {
        锁范围::运行 => "running",
        锁范围::恢复 => "resume",
        锁范围::状态 => "state",
    };
    let 标识 = if 范围 == "state" {
        "global".to_owned()
    } else {
        format!("{:x}", Sha256::digest(线程.as_bytes()))
    };
    根.join(format!("twinny-goal-{范围}-{标识}.owner.lock"))
}

fn 获取拥有锁(根: &Path, 范围: 锁范围, 线程: &str) -> Result<fs::File, 锁错误> {
    let 文件 = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(拥有锁路径(根, 范围, 线程))?;
    match 文件.try_lock() {
        Ok(()) => Ok(文件),
        Err(fs::TryLockError::WouldBlock) => Err(锁错误::忙碌),
        Err(fs::TryLockError::Error(错误)) => Err(错误.into()),
    }
}

impl 目标租约 {
    /// 与 proper-lockfile 使用相同的目录名、10 秒失效和 5 秒心跳。
    pub fn 获取(根: &Path, 范围: 锁范围, 线程: &str) -> Result<Self, 锁错误> {
        Self::获取内部(根, 范围, 线程, || 毫秒(SystemTime::now()))
    }

    fn 获取内部(
        根: &Path,
        范围: 锁范围,
        线程: &str,
        候选时间: impl FnOnce() -> io::Result<i64>,
    ) -> Result<Self, 锁错误> {
        tokio::runtime::Handle::try_current()
            .map_err(|_| io::Error::other("Goal 锁需要 Tokio 运行时"))?;
        if !matches!(范围, 锁范围::状态) && 线程.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "线程不能为空").into());
        }
        fs::create_dir_all(根)?;
        let 拥有锁 = matches!(范围, 锁范围::运行 | 锁范围::恢复)
            .then(|| 获取拥有锁(根, 范围, 线程))
            .transpose()?;
        Self::获取内部持有(根, 范围, 线程, 候选时间, 拥有锁)
    }

    fn 获取内部持有(
        根: &Path,
        范围: 锁范围,
        线程: &str,
        候选时间: impl FnOnce() -> io::Result<i64>,
        拥有锁: Option<fs::File>,
    ) -> Result<Self, 锁错误> {
        let 目录 = 锁目录(根, 范围, 线程);
        let mut 候选 = None;
        for _ in 0..100 {
            let 路径 = 临时目录(&目录);
            match fs::create_dir(&路径) {
                Ok(()) => {
                    候选 = Some(路径);
                    break;
                }
                Err(错误) if 错误.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(错误) => return Err(错误.into()),
            }
        }
        let 候选 = 候选.ok_or_else(|| {
            io::Error::new(io::ErrorKind::AlreadyExists, "无法创建唯一 Goal 锁候选目录")
        })?;
        let 初始化 = (|| -> io::Result<(fs::File, i64, bool)> {
            fs::write(候选.join(标记名), b"twinny goal lease")?;
            let 句柄 = 打开目录(&候选)?;
            let 当前 = 候选时间()?;
            let 探测 = (当前.div_euclid(1000) + 1) * 1000 + 5;
            let 时间 =
                UNIX_EPOCH + Duration::from_millis(u64::try_from(探测).map_err(io::Error::other)?);
            句柄.set_times(fs::FileTimes::new().set_modified(时间))?;
            let 实际 = 毫秒(句柄.metadata()?.modified()?)?;
            Ok((句柄, 实际, 实际 % 1000 == 0))
        })();
        let (句柄, 时间, 秒精度) = match 初始化 {
            Ok(值) => 值,
            Err(错误) => {
                删除候选(&候选);
                return Err(错误.into());
            }
        };
        if let Err(错误) = 创建锁目录(
            || renamest::rename_exclusive(&候选, &目录),
            || 修改时间(&目录),
        ) {
            删除候选(&候选);
            return Err(错误);
        }
        let 时间 = 确认已发布租约(&句柄, &目录, 时间, 秒精度)?;
        let 状态 = Arc::new(Mutex::new(锁状态 {
            目录,
            句柄,
            毫秒: 时间,
            秒精度,
            有效: true,
        }));
        let 后台状态 = 状态.clone();
        let (失权, _) = watch::channel(false);
        let 后台通知 = 失权.clone();
        let 刷新 = tokio::spawn(async move {
            loop {
                tokio::time::sleep(刷新间隔).await;
                match 异步刷新锁(后台状态.clone()).await {
                    Some(true) => {}
                    Some(false) | None => {
                        后台通知.send_replace(true);
                        break;
                    }
                }
            }
        });
        Ok(Self {
            状态,
            刷新,
            失权,
            _拥有锁: 拥有锁,
        })
    }

    /// Atomically retires a stale native lease and acquires its replacement.
    /// The process-wide owner lock prevents live writers or another recovery
    /// attempt from replacing the directory while it is inspected or moved.
    pub(crate) fn 接替过期(
        根: &Path, 范围: 锁范围, 线程: &str
    ) -> Result<Self, 锁错误> {
        tokio::runtime::Handle::try_current()
            .map_err(|_| io::Error::other("Goal 锁需要 Tokio 运行时"))?;
        if !matches!(范围, 锁范围::状态) && 线程.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "线程不能为空").into());
        }
        if !matches!(范围, 锁范围::运行 | 锁范围::恢复) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "只有运行或恢复锁允许过期接管",
            )
            .into());
        }
        fs::create_dir_all(根)?;
        let 拥有锁 = 获取拥有锁(根, 范围, 线程)?;
        let 目录 = 锁目录(根, 范围, 线程);
        match fs::symlink_metadata(&目录) {
            Ok(元数据) if 元数据.is_dir() => {
                let 标记 = 目录.join(标记名);
                if !fs::symlink_metadata(&标记).is_ok_and(|元数据| 元数据.is_file()) {
                    return Err(锁错误::过期待处理);
                }
                let 当前 = 毫秒(SystemTime::now())?;
                let 时间 = 修改时间(&目录)?;
                if 当前 - 时间 <= 过期毫秒 {
                    return Err(锁错误::忙碌);
                }
                let 目录句柄 = 打开目录(&目录)?;
                if !相同目录(&目录句柄, &打开目录(&目录)?)? {
                    return Err(锁错误::失权);
                }
                let 隔离 = 临时目录(&目录);
                renamest::rename_exclusive(&目录, &隔离)?;
                if !相同目录(&目录句柄, &打开目录(&隔离)?)? {
                    return Err(锁错误::失权);
                }
                drop(目录句柄);
                删除候选(&隔离);
            }
            Ok(_) => {
                return Err(
                    io::Error::new(io::ErrorKind::InvalidData, "Goal 锁路径不是目录").into(),
                );
            }
            Err(错误) if 错误.kind() == io::ErrorKind::NotFound => {}
            Err(错误) => return Err(错误.into()),
        }
        Self::获取内部持有(根, 范围, 线程, || 毫秒(SystemTime::now()), Some(拥有锁))
    }

    /// 每次依赖租约执行外部操作前均需确认；失权后不得继续恢复。
    pub fn 检查(&self) -> Result<(), 锁错误> {
        let mut 状态 = self.状态.lock().map_err(|_| 锁错误::失权)?;
        if !状态.有效
            || !路径仍属租约(&状态).unwrap_or(false)
            || 修改时间(&状态.目录).ok() != Some(状态.毫秒)
            || 毫秒(SystemTime::now()).map_or(true, |现在| 现在 - 状态.毫秒 > 过期毫秒)
        {
            状态.有效 = false;
            self.失权.send_replace(true);
            return Err(锁错误::失权);
        }
        Ok(())
    }

    /// 在等待远端请求期间订阅失权；后台心跳最多每五秒检查一次。
    pub fn 订阅失权(&self) -> watch::Receiver<bool> {
        self.失权.subscribe()
    }
}

async fn 异步刷新锁(状态: Arc<Mutex<锁状态>>) -> Option<bool> {
    tokio::task::spawn_blocking(move || {
        let mut 状态 = 状态.lock().ok()?;
        if !状态.有效 {
            return None;
        }
        if 刷新锁(&mut 状态).is_err() {
            状态.有效 = false;
            return Some(false);
        }
        Some(true)
    })
    .await
    .ok()
    .flatten()
}

fn 刷新锁(状态: &mut 锁状态) -> Result<(), 锁错误> {
    刷新锁内部(状态, || {})
}

fn 刷新锁内部(状态: &mut 锁状态, 检查后: impl FnOnce()) -> Result<(), 锁错误> {
    if !路径仍属租约(状态)? || 毫秒(状态.句柄.metadata()?.modified()?)? != 状态.毫秒
    {
        return Err(锁错误::失权);
    }
    let 当前 = 毫秒(SystemTime::now())?;
    if 当前 - 状态.毫秒 > 过期毫秒 {
        return Err(锁错误::失权);
    }
    let 时间 = if 状态.秒精度 {
        ((当前 + 999) / 1000) * 1000
    } else {
        当前
    };
    检查后();
    let 时间 = UNIX_EPOCH + Duration::from_millis(u64::try_from(时间).map_err(io::Error::other)?);
    状态
        .句柄
        .set_times(fs::FileTimes::new().set_modified(时间))?;
    if !路径仍属租约(状态)? {
        return Err(锁错误::失权);
    }
    状态.毫秒 = 毫秒(状态.句柄.metadata()?.modified()?)?;
    Ok(())
}

impl Drop for 目标租约 {
    fn drop(&mut self) {
        self.刷新.abort();
        if let Ok(mut 状态) = self.状态.lock() {
            if 状态.有效
                && 路径仍属租约(&状态).unwrap_or(false)
                && 修改时间(&状态.目录).ok() == Some(状态.毫秒)
                && 毫秒(SystemTime::now()).is_ok_and(|现在| 现在 - 状态.毫秒 <= 过期毫秒)
            {
                let 临时 = 临时目录(&状态.目录);
                if renamest::rename_exclusive(&状态.目录, &临时).is_ok() {
                    删除候选(&临时);
                }
            }
            状态.有效 = false;
        }
        if let Some(拥有锁) = &self._拥有锁 {
            let _ = 拥有锁.unlock();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static 序号: AtomicU64 = AtomicU64::new(0);
    struct 测试目录(PathBuf);
    impl 测试目录 {
        fn 新建() -> Self {
            let 路径 = std::env::temp_dir().join(format!(
                "twinny-goal-lock-{}-{}",
                std::process::id(),
                序号.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&路径).unwrap();
            Self(路径)
        }
    }
    impl Drop for 测试目录 {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn 心跳等待文件锁时不阻塞运行时() {
        let 目录 = 测试目录::新建();
        let 租约 = 目标租约::获取(&目录.0, 锁范围::恢复, "heartbeat").unwrap();
        let 状态 = 租约.状态.clone();
        let (已锁定, 等待锁定) = tokio::sync::oneshot::channel();
        let (放行, 等待放行) = std::sync::mpsc::channel();
        let 持锁线程 = std::thread::spawn(move || {
            let _守卫 = 状态.lock().unwrap();
            let _ = 已锁定.send(());
            等待放行.recv_timeout(Duration::from_secs(5)).is_ok()
        });
        等待锁定.await.unwrap();
        let mut 刷新 = tokio::spawn(异步刷新锁(租约.状态.clone()));
        let 运行时可推进 = tokio::time::timeout(Duration::from_millis(100), &mut 刷新)
            .await
            .is_err();
        let _ = 放行.send(());
        assert!(持锁线程.join().unwrap(), "刷新阻塞了运行时");
        assert!(运行时可推进, "刷新在持锁期间意外完成");
        assert_eq!(刷新.await.unwrap(), Some(true));
    }

    #[test]
    fn 锁目录读取时消失可重试且其他错误不隐藏() {
        let 次数 = std::cell::Cell::new(0);
        创建锁目录(
            || {
                let 当前 = 次数.get();
                次数.set(当前 + 1);
                if 当前 == 0 {
                    Err(io::ErrorKind::AlreadyExists.into())
                } else {
                    Ok(())
                }
            },
            || Err(io::ErrorKind::NotFound.into()),
        )
        .unwrap();
        assert_eq!(次数.get(), 2);
        assert!(matches!(
            创建锁目录(
                || Err(io::ErrorKind::AlreadyExists.into()),
                || Err(io::ErrorKind::NotFound.into())
            ),
            Err(锁错误::忙碌)
        ));
        assert!(matches!(
            创建锁目录(|| Err(io::ErrorKind::AlreadyExists.into()), || Err(io::ErrorKind::PermissionDenied.into())),
            Err(锁错误::文件(错误)) if 错误.kind() == io::ErrorKind::PermissionDenied
        ));
    }

    #[tokio::test]
    async fn 发布后过期的候选刷新后可安全交付() {
        let 目录 = 测试目录::新建();
        let 路径 = 目录.0.join("published");
        fs::create_dir(&路径).unwrap();
        let 句柄 = 打开目录(&路径).unwrap();
        let 过期 = 毫秒(SystemTime::now()).unwrap() - 20_000;
        设定时间(&路径, 过期).unwrap();
        let 刷新后 = 确认已发布租约(&句柄, &路径, 过期, false).unwrap();
        assert_eq!(修改时间(&路径).unwrap(), 刷新后);
        assert!(毫秒(SystemTime::now()).unwrap() - 刷新后 <= 过期毫秒);
    }

    #[tokio::test]
    async fn 过期候选发布后交付并释放可再次获取() {
        let 目录 = 测试目录::新建();
        let 路径 = 锁目录(&目录.0, 锁范围::运行, "delayed");
        let 锁 = 目标租约::获取内部(&目录.0, 锁范围::运行, "delayed", || {
            Ok(毫秒(SystemTime::now())? - 20_000)
        })
        .unwrap();
        锁.检查().unwrap();
        assert!(路径.join(标记名).is_file());
        assert!(matches!(
            目标租约::获取(&目录.0, 锁范围::运行, "delayed"),
            Err(锁错误::忙碌)
        ));
        drop(锁);
        assert!(!路径.exists());
        目标租约::获取(&目录.0, 锁范围::运行, "delayed")
            .unwrap()
            .检查()
            .unwrap();
    }

    #[tokio::test]
    async fn 发布后替换的候选不能成为有效租约() {
        let 目录 = 测试目录::新建();
        let 路径 = 目录.0.join("published");
        fs::create_dir(&路径).unwrap();
        let 句柄 = 打开目录(&路径).unwrap();
        设定时间(&路径, 毫秒(SystemTime::now()).unwrap()).unwrap();
        let 当前 = 修改时间(&路径).unwrap();
        fs::rename(&路径, 目录.0.join("old")).unwrap();
        fs::create_dir(&路径).unwrap();
        设定时间(&路径, 当前).unwrap();
        assert!(matches!(
            确认已发布租约(&句柄, &路径, 当前, false),
            Err(锁错误::失权)
        ));
        assert!(路径.is_dir());
    }

    #[tokio::test]
    async fn 发布校验后替换目录不会被刷新或删除() {
        let 目录 = 测试目录::新建();
        let 路径 = 目录.0.join("published");
        fs::create_dir(&路径).unwrap();
        let 句柄 = 打开目录(&路径).unwrap();
        let 过期 = 毫秒(SystemTime::now()).unwrap() - 20_000;
        设定时间(&路径, 过期).unwrap();
        let 结果 = 确认已发布租约内部(&句柄, &路径, 过期, false, || {
            fs::rename(&路径, 目录.0.join("original")).unwrap();
            fs::create_dir(&路径).unwrap();
            fs::write(路径.join(标记名), b"replacement").unwrap();
            设定时间(&路径, 过期).unwrap();
        });
        assert!(matches!(结果, Err(锁错误::失权)));
        assert_eq!(修改时间(&路径).unwrap(), 过期);
        assert_eq!(fs::read(路径.join(标记名)).unwrap(), b"replacement");
    }

    #[tokio::test]
    async fn 锁按线程和范围隔离并释放() {
        let 目录 = 测试目录::新建();
        let 锁 = 目标租约::获取(&目录.0, 锁范围::恢复, "a").unwrap();
        assert!(matches!(
            目标租约::获取(&目录.0, 锁范围::恢复, "a"),
            Err(锁错误::忙碌)
        ));
        let 另一线程 = 目标租约::获取(&目录.0, 锁范围::恢复, "b").unwrap();
        let 另一范围 = 目标租约::获取(&目录.0, 锁范围::运行, "a").unwrap();
        锁.检查().unwrap();
        drop(锁);
        let 新锁 = 目标租约::获取(&目录.0, 锁范围::恢复, "a").unwrap();
        drop((另一线程, 另一范围, 新锁));
    }

    #[tokio::test]
    async fn 失权后不得删除替换锁() {
        let 目录 = 测试目录::新建();
        let 锁 = 目标租约::获取(&目录.0, 锁范围::恢复, "a").unwrap();
        let mut 通知 = 锁.订阅失权();
        let 路径 = 锁目录(&目录.0, 锁范围::恢复, "a");
        let 原时间 = 修改时间(&路径).unwrap();
        fs::remove_file(路径.join(标记名)).unwrap();
        fs::remove_dir(&路径).unwrap();
        fs::create_dir(&路径).unwrap();
        设定时间(&路径, 原时间 + 2_000).unwrap();
        assert!(matches!(锁.检查(), Err(锁错误::失权)));
        通知.changed().await.unwrap();
        assert!(*通知.borrow());
        drop(锁);
        assert!(路径.is_dir());
    }

    #[tokio::test]
    async fn 心跳检查后目录被替换不得续约新目录() {
        let 目录 = 测试目录::新建();
        let 锁 = 目标租约::获取(&目录.0, 锁范围::恢复, "a").unwrap();
        let 路径 = 锁目录(&目录.0, 锁范围::恢复, "a");
        let 原目录 = 目录.0.join("original");
        let 原时间 = 修改时间(&路径).unwrap();
        let mut 通知 = 锁.订阅失权();
        {
            let mut 状态 = 锁.状态.lock().unwrap();
            let 结果 = 刷新锁内部(&mut 状态, || {
                fs::rename(&路径, &原目录).unwrap();
                fs::create_dir(&路径).unwrap();
                设定时间(&路径, 原时间).unwrap();
            });
            assert!(结果.is_err());
        }
        assert_eq!(修改时间(&路径).unwrap(), 原时间);
        assert!(matches!(锁.检查(), Err(锁错误::失权)));
        通知.changed().await.unwrap();
        assert!(*通知.borrow());
        drop(锁);
        assert!(路径.is_dir());
        assert_eq!(修改时间(&路径).unwrap(), 原时间);
    }

    #[tokio::test]
    async fn 同时间戳的替换目录不能冒充原租约() {
        let 目录 = 测试目录::新建();
        let 锁 = 目标租约::获取(&目录.0, 锁范围::恢复, "a").unwrap();
        let 路径 = 锁目录(&目录.0, 锁范围::恢复, "a");
        let 原时间 = 修改时间(&路径).unwrap();
        fs::rename(&路径, 目录.0.join("original")).unwrap();
        fs::create_dir(&路径).unwrap();
        设定时间(&路径, 原时间).unwrap();
        assert!(matches!(锁.检查(), Err(锁错误::失权)));
        drop(锁);
        assert!(路径.is_dir());
    }

    #[tokio::test]
    async fn 过期目录不能未经所有权确认而删除() {
        let 目录 = 测试目录::新建();
        let 路径 = 锁目录(&目录.0, 锁范围::恢复, "a");
        fs::create_dir(&路径).unwrap();
        设定时间(&路径, 毫秒(SystemTime::now()).unwrap() - 20_000).unwrap();
        assert!(matches!(
            目标租约::获取(&目录.0, 锁范围::恢复, "a"),
            Err(锁错误::过期待处理)
        ));
        assert!(路径.is_dir());
    }

    #[tokio::test]
    async fn 过期原生租约保留标记并阻止重新获取() {
        let 目录 = 测试目录::新建();
        let 锁 = 目标租约::获取(&目录.0, 锁范围::恢复, "a").unwrap();
        let 路径 = 锁目录(&目录.0, 锁范围::恢复, "a");
        设定时间(&路径, 毫秒(SystemTime::now()).unwrap() - 20_000).unwrap();
        assert!(matches!(锁.检查(), Err(锁错误::失权)));
        drop(锁);
        assert!(路径.join(标记名).is_file());
        assert!(matches!(
            目标租约::获取(&目录.0, 锁范围::恢复, "a"),
            Err(锁错误::过期待处理)
        ));
    }

    #[tokio::test]
    async fn 陈旧原生租约只能在拥有者退出后受控接管() {
        for 范围 in [锁范围::运行, 锁范围::恢复] {
            let 目录 = 测试目录::新建();
            let 租约 = 目标租约::获取(&目录.0, 范围, "a").unwrap();
            let 路径 = 锁目录(&目录.0, 范围, "a");
            设定时间(&路径, 毫秒(SystemTime::now()).unwrap() - 20_000).unwrap();
            assert!(matches!(
                目标租约::接替过期(&目录.0, 范围, "a"),
                Err(锁错误::忙碌)
            ));
            assert!(路径.is_dir());
            drop(租约);
            let 新租约 = 目标租约::接替过期(&目录.0, 范围, "a").unwrap();
            新租约.检查().unwrap();
            assert!(路径.join(标记名).is_file());
            assert!(matches!(
                目标租约::获取(&目录.0, 范围, "a"),
                Err(锁错误::忙碌)
            ));
            drop(新租约);
            assert!(!路径.exists());
        }
    }

    #[tokio::test]
    #[ignore = "需要 Node 和 proper-lockfile 4.1.2；验证旧进程过期锁行为"]
    async fn 旧版过期回收拒绝非空目录但接受空目录() {
        use std::process::Command;
        let 目录 = 测试目录::新建();
        let 路径 = 锁目录(&目录.0, 锁范围::运行, "a");
        let 目标 = 路径.to_str().unwrap().strip_suffix(".lock").unwrap();
        fs::create_dir(&路径).unwrap();
        let 标记 = 路径.join("quarantine");
        fs::write(&标记, b"quarantine").unwrap();
        let 过期 = 毫秒(SystemTime::now()).unwrap() - 60_000;
        设定时间(&路径, 过期).unwrap();
        let 脚本 = "require('proper-lockfile').lock(process.argv[1],{realpath:false}).then(r=>r().then(()=>process.exit(2))).catch(e=>process.exit(e.code==='ENOTEMPTY'?0:3))";
        let 结果 = Command::new("node")
            .args(["-e", 脚本, 目标])
            .status()
            .unwrap();
        assert!(结果.success(), "非空目录未阻止旧版过期回收");
        assert!(标记.exists());
        fs::remove_file(标记).unwrap();
        设定时间(&路径, 过期).unwrap();
        let 脚本 = "require('proper-lockfile').lock(process.argv[1],{realpath:false}).then(r=>r().then(()=>process.exit(0))).catch(()=>process.exit(3))";
        let 结果 = Command::new("node")
            .args(["-e", 脚本, 目标])
            .status()
            .unwrap();
        assert!(结果.success(), "空目录的过期回收行为发生变化");
    }

    #[tokio::test]
    #[ignore = "需要 Node 和 proper-lockfile 4.1.2；复现旧版过期回收竞争"]
    async fn 旧版过期检查后可删除刚替换的空锁目录() {
        use std::process::Command;
        let 目录 = 测试目录::新建();
        let 路径 = 锁目录(&目录.0, 锁范围::运行, "a");
        let 目标 = 路径.to_str().unwrap().strip_suffix(".lock").unwrap();
        fs::create_dir(&路径).unwrap();
        设定时间(&路径, 毫秒(SystemTime::now()).unwrap() - 60_000).unwrap();
        let 脚本 = r#"
const fs = require('fs');
const lock = require('proper-lockfile');
const injected = Object.assign({}, fs);
let replaced = false;
injected.rmdir = (p, cb) => {
  if (!replaced) {
    replaced = true;
    fs.rmdirSync(p);
    fs.mkdirSync(p);
  }
  fs.rmdir(p, cb);
};
lock.lock(process.argv[1], { realpath: false, fs: injected })
  .then(release => release().then(() => process.exit(replaced ? 0 : 2)))
  .catch(() => process.exit(3));
"#;
        let 结果 = Command::new("node")
            .args(["-e", 脚本, 目标])
            .status()
            .unwrap();
        assert!(结果.success(), "未能复现旧版删除新锁目录的竞争");
    }

    #[tokio::test]
    #[ignore = "需要 Node 和 proper-lockfile 4.1.2；验证旧版回收与新租约竞争"]
    async fn 旧版过期回收不能删除新原生租约() {
        use std::io::{BufRead, BufReader, Write};
        use std::process::{Command, Stdio};
        let 目录 = 测试目录::新建();
        let 路径 = 锁目录(&目录.0, 锁范围::运行, "a");
        let 目标 = 路径.to_str().unwrap().strip_suffix(".lock").unwrap();
        fs::create_dir(&路径).unwrap();
        设定时间(&路径, 毫秒(SystemTime::now()).unwrap() - 60_000).unwrap();
        let 脚本 = r#"
const fs = require('fs');
const lock = require('proper-lockfile');
const injected = Object.assign({}, fs);
injected.rmdir = (p, cb) => {
  fs.rmdirSync(p);
  console.log('ready');
  process.stdin.once('data', () => fs.rmdir(p, cb));
};
lock.lock(process.argv[1], { realpath: false, fs: injected })
  .then(release => release().then(() => process.exit(2)))
  .catch(e => process.exit(e.code === 'ENOTEMPTY' || e.code === 'EEXIST' ? 0 : 3));
"#;
        let mut 子进程 = Command::new("node")
            .args(["-e", 脚本, 目标])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut 输出 = BufReader::new(子进程.stdout.take().unwrap());
        let mut 行 = String::new();
        输出.read_line(&mut 行).unwrap();
        assert_eq!(行.trim(), "ready");
        let 锁 = 目标租约::获取(&目录.0, 锁范围::运行, "a").unwrap();
        子进程
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"continue\n")
            .unwrap();
        assert!(子进程.wait().unwrap().success());
        锁.检查().unwrap();
        assert!(路径.join(标记名).is_file());
        drop(锁);
        assert!(!路径.exists());
    }

    #[tokio::test]
    #[ignore = "需要已安装 Node 和 proper-lockfile；仅用于与旧版本跨进程互斥验收"]
    async fn 与旧进程互斥且心跳跨越过期时间() {
        use std::io::{BufRead, BufReader, Write};
        use std::process::{Command, Stdio};
        let 目录 = 测试目录::新建();
        let 仓库 = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let 锁路径 = 锁目录(&目录.0, 锁范围::恢复, "a");
        let 目标 = 锁路径.to_str().unwrap().strip_suffix(".lock").unwrap();
        let 锁 = 目标租约::获取(&目录.0, 锁范围::恢复, "a").unwrap();
        tokio::time::sleep(Duration::from_secs(12)).await;
        锁.检查().unwrap();
        let 结果 = Command::new("node").current_dir(仓库).args([
            "-e", "require('proper-lockfile').lock(process.argv[1],{realpath:false}).then(r=>r().then(()=>process.exit(2))).catch(e=>process.exit(e.code==='ELOCKED'?0:3))", 目标
        ]).status().unwrap();
        assert!(结果.success());
        drop(锁);
        let mut 子进程 = Command::new("node").current_dir(仓库).args([
            "-e", "require('proper-lockfile').lock(process.argv[1],{realpath:false}).then(r=>{console.log('ready');process.stdin.once('data',()=>r().then(()=>process.exit(0)))})", 目标
        ]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut 输出 = BufReader::new(子进程.stdout.take().unwrap());
        let mut 行 = String::new();
        输出.read_line(&mut 行).unwrap();
        assert_eq!(行.trim(), "ready");
        assert!(matches!(
            目标租约::获取(&目录.0, 锁范围::恢复, "a"),
            Err(锁错误::忙碌)
        ));
        子进程.stdin.as_mut().unwrap().write_all(b"stop\n").unwrap();
        assert!(子进程.wait().unwrap().success());
    }
}
