use crate::project_directory::待建绝对路径;
use std::{
    fs::{self, TryLockError},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(crate) const 设备身份文件: &str = "agent-device-identity.key";
const 旧配置域绑定文件: &str = "旧配置域";

pub const 数据子目录: [&str; 7] = [
    "sessions", "config", "projects", "skills", "logs", "runtime", "cache",
];

pub fn 默认数据根() -> io::Result<PathBuf> {
    let 主目录 = dirs::home_dir().ok_or_else(|| io::Error::other("用户主目录不可用"))?;
    Ok(待建绝对路径(&主目录)?.join("Twinny"))
}

pub fn 解析数据根() -> io::Result<PathBuf> {
    match std::env::var_os("TWINNY_DATA_DIR") {
        Some(路径) => {
            let 路径 = PathBuf::from(路径);
            if !路径.is_absolute() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Twinny 数据根须为绝对路径",
                ));
            }
            Ok(路径)
        }
        None => 默认数据根(),
    }
}

pub fn 准备数据根() -> io::Result<PathBuf> {
    let 根 = 准备独立目录(解析数据根()?)?;
    for 目录 in 数据子目录 {
        准备子目录(&根, 目录)?;
    }
    Ok(根)
}

pub fn 解析配置域根(数据根: &Path) -> io::Result<PathBuf> {
    let 正式目录 = 数据根.join("config/managed-profiles");
    for 路径 in [&正式目录, &数据根.join("profiles")] {
        if 已有目录(路径)? {
            return Ok(路径.clone());
        }
    }
    核验目录祖先(&正式目录)?;
    Ok(正式目录)
}

pub struct 受管配置域 {
    pub 目录: PathBuf,
    pub 引擎目录: PathBuf,
}

pub fn 受管配置域路径(
    数据根: &Path,
    配置域根: &Path,
    名称: &str,
    自定义数据根: bool,
) -> io::Result<受管配置域> {
    if !核验配置域名称(名称) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid Twinny profile",
        ));
    }
    let 目录 = 配置域根.join(名称);
    // 沿用默认域的原生 sessions 和已有自定义数据根、独立域的存放位置。
    let 显式 = 显式旧配置域(名称, 自定义数据根)?;
    let 已保存 = 读取旧配置域绑定(&目录)?;
    if let (Some(显式), Some(已保存)) = (&显式, &已保存)
        && 显式 != 已保存
    {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "named Twinny profile already binds a different engine directory",
        ));
    }
    let 引擎目录 = if let Some(旧目录名) = 已保存.or(显式) {
        if 名称 == "default" || 名称.starts_with("import-") {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if 已有目录(&目录.join("codex"))? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "named Twinny profile already has a managed engine directory",
            ));
        }
        核验已有引擎目录(数据根, &旧目录名)?
    } else if 名称 == "default" && !自定义数据根 {
        数据根.to_path_buf()
    } else {
        目录.join("codex")
    };
    Ok(受管配置域 {
        目录, 引擎目录
    })
}

fn 显式旧配置域(名称: &str, 自定义数据根: bool) -> io::Result<Option<String>> {
    let Some(旧目录名) = std::env::var_os("TWINNY_EXISTING_PROFILE") else {
        return Ok(None);
    };
    let 指定配置域 = std::env::var("TWINNY_PROFILE").unwrap_or_default();
    if !自定义数据根
        || !核验配置域名称(&指定配置域)
        || 指定配置域 == "default"
        || 指定配置域.starts_with("import-")
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Twinny existing profile requires an explicit data root and named profile",
        ));
    }
    if 指定配置域 != 名称 {
        return Ok(None);
    }
    旧目录名
        .into_string()
        .map(Some)
        .map_err(|_| io::ErrorKind::InvalidInput.into())
}

fn 读取旧配置域绑定(配置域: &Path) -> io::Result<Option<String>> {
    核验目录祖先(配置域)?;
    let 路径 = 配置域.join(旧配置域绑定文件);
    match 路径.symlink_metadata() {
        Err(错误) if 错误.kind() == io::ErrorKind::NotFound => return Ok(None),
        Ok(属性) if 属性.is_file() => {}
        Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
        Err(错误) => return Err(错误),
    }
    let mut 名称 = String::new();
    fs::File::open(路径)?.take(34).read_to_string(&mut 名称)?;
    let 名称 = 名称.strip_suffix('\n').ok_or(io::ErrorKind::InvalidData)?;
    if !核验配置域名称(名称) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(名称.to_owned()))
}

fn 写入旧配置域绑定(配置域: &Path, 名称: &str) -> io::Result<()> {
    if let Some(已保存) = 读取旧配置域绑定(配置域)? {
        return if 已保存 == 名称 {
            Ok(())
        } else {
            Err(io::ErrorKind::AlreadyExists.into())
        };
    }
    let mut 随机 = [0; 16];
    getrandom::fill(&mut 随机)
        .map_err(|错误| io::Error::other(format!("无法生成配置域暂存名：{错误}")))?;
    let 暂存 = 配置域.join(format!(".旧配置域-{}.tmp", uuid::Uuid::from_bytes(随机)));
    let mut 文件 = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&暂存)?;
    let 写入 = writeln!(文件, "{名称}").and_then(|()| 文件.sync_all());
    drop(文件);
    let 目标 = 配置域.join(旧配置域绑定文件);
    #[cfg(windows)]
    let 发布 = 写入.and_then(|()| crate::持久发布新文件(&暂存, &目标));
    #[cfg(unix)]
    let 发布 = 写入.and_then(|()| fs::hard_link(&暂存, &目标));
    let _ = fs::remove_file(暂存);
    发布
}

fn 核验已有引擎目录(数据根: &Path, 旧目录名: &str) -> io::Result<PathBuf> {
    if !核验配置域名称(旧目录名)
        || 数据子目录.contains(&旧目录名)
        || matches!(旧目录名, "profiles" | "agent-link")
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a legacy profile subdirectory under the Twinny data root",
        ));
    }
    let 根 = 数据根.canonicalize()?;
    let 目录 = 根.join(旧目录名);
    核验独立目录(&目录)?;
    let 会话目录 = 目录.join("sessions");
    if !已有目录(&会话目录)? {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "existing Twinny session directory unavailable",
        ));
    }
    let 实际目录 = 目录.canonicalize()?;
    let 实际会话 = 会话目录.canonicalize()?;
    if 实际目录.parent() != Some(&根) || 实际会话.parent() != Some(&实际目录) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(实际目录)
}

pub fn 准备受管配置域(
    数据根: &Path,
    配置域根: &Path,
    名称: &str,
    自定义数据根: bool,
) -> io::Result<受管配置域> {
    if !核验配置域名称(名称) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let 目录 = 准备独立目录(配置域根.join(名称))?;
    let 受管 = 受管配置域路径(数据根, 配置域根, 名称, 自定义数据根)?;
    let 显式 = 显式旧配置域(名称, 自定义数据根)?;
    if 显式.is_none() && 已有目录(&受管.引擎目录.join("sessions"))? {
        return Ok(受管配置域 {
            目录,
            引擎目录: 受管.引擎目录.canonicalize()?,
        });
    }
    let 初始化锁 = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(目录.join("初始化.lock"))?;
    let 截止 = Instant::now() + Duration::from_millis(750);
    loop {
        match 初始化锁.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) if Instant::now() < 截止 => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(错误) => return Err(错误.into()),
        }
    }
    let 初始化结果 = (|| {
        let 受管 = 受管配置域路径(数据根, 配置域根, 名称, 自定义数据根)?;
        let 显式 = 显式旧配置域(名称, 自定义数据根)?;
        let 引擎目录 = if let Some(旧目录名) = 显式 {
            写入旧配置域绑定(&目录, &旧目录名)?;
            受管.引擎目录
        } else if 读取旧配置域绑定(&目录)?.is_none() {
            let 引擎目录 = 准备独立目录(受管.引擎目录)?;
            准备子目录(&引擎目录, "sessions")?;
            引擎目录
        } else {
            受管.引擎目录
        };
        Ok(受管配置域 {
            目录, 引擎目录
        })
    })();
    // 显式释放进程启动期间可能被子进程暂时继承的文件锁。
    let 解锁结果 = 初始化锁.unlock();
    初始化结果.and_then(|配置域| 解锁结果.map(|()| 配置域))
}

pub fn 打开指定受管配置域(名称: &str) -> io::Result<受管配置域> {
    let 数据根 = 解析数据根()?;
    核验独立目录(&数据根)?;
    let 配置域根 = 解析配置域根(&数据根)?;
    let 受管 = 受管配置域路径(
        &数据根,
        &配置域根,
        名称,
        std::env::var_os("TWINNY_DATA_DIR").is_some(),
    )?;
    if !已有目录(&受管.目录)?
        || !已有目录(&受管.引擎目录.join("sessions"))?
        || (名称.starts_with("import-")
            && crate::codex::会话导入::读取导入概要(&受管.目录)?.is_none())
    {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Twinny profile not found",
        ));
    }
    Ok(受管)
}

pub fn 初始化指定受管配置域(名称: &str) -> io::Result<受管配置域> {
    if !核验配置域名称(名称) || 名称.starts_with("import-") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid Twinny profile",
        ));
    }
    let 自定义数据根 = std::env::var_os("TWINNY_DATA_DIR").is_some();
    let 数据根 = 准备数据根()?;
    let 配置域根 = 准备独立目录(解析配置域根(&数据根)?)?;
    准备受管配置域(&数据根, &配置域根, 名称, 自定义数据根)
}

pub fn 核验配置域名称(名称: &str) -> bool {
    !名称.is_empty()
        && 名称.len() <= 32
        && 名称
            .bytes()
            .all(|字节| 字节.is_ascii_lowercase() || 字节.is_ascii_digit() || 字节 == b'-')
        && 名称.bytes().any(|字节| 字节.is_ascii_lowercase())
        && !matches!(名称, "con" | "prn" | "aux" | "nul")
        && !(名称.len() == 4
            && (名称.starts_with("com") || 名称.starts_with("lpt"))
            && 名称.as_bytes()[3].is_ascii_digit())
}

pub fn 解析设备信任目录(
    数据根: &Path, 旧应用数据: Option<&Path>
) -> io::Result<PathBuf> {
    use crate::agent_trust::{
        信任文件, 旧暂存文件, 旧配对代次文件, 暂存文件, 配对代次目录
    };

    let 正式目录 = 数据根.join("config/agent-link");
    let 原一级目录 = 数据根.join("agent-link");
    let 旧应用目录 = 旧应用数据.map(|目录| 目录.join("agent-link"));
    for 目录 in [&正式目录, &原一级目录]
        .into_iter()
        .chain(旧应用目录.as_ref())
    {
        if !已有目录(目录)? {
            continue;
        }
        // 有存储痕迹即沿用原位，让身份加载器报告损坏或缺密钥，避免另建身份。
        for 文件 in [
            设备身份文件,
            信任文件,
            旧配对代次文件,
            暂存文件,
            配对代次目录,
            旧暂存文件,
        ] {
            match fs::symlink_metadata(目录.join(文件)) {
                Ok(_) => return Ok(目录.clone()),
                Err(错误) if 错误.kind() == io::ErrorKind::NotFound => {}
                Err(错误) => return Err(错误),
            }
        }
    }
    核验目录祖先(&正式目录)?;
    Ok(正式目录)
}

fn 已有目录(目录: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(目录) {
        Ok(_) => {
            核验目录祖先(目录)?;
            Ok(true)
        }
        Err(错误) if 错误.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(错误) => Err(错误),
    }
}

pub fn 准备独立目录(路径: PathBuf) -> io::Result<PathBuf> {
    核验独立目录(&路径)?;
    fs::create_dir_all(&路径)?;
    let 规范路径 = 路径.canonicalize()?;
    核验目录祖先(&规范路径)?;
    Ok(规范路径)
}

fn 核验独立目录(路径: &Path) -> io::Result<()> {
    if !路径.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected absolute Twinny directory",
        ));
    }
    核验目录祖先(路径)?;
    if let Some(外部路径) = std::env::var_os("CODEX_HOME").filter(|路径| !路径.is_empty()) {
        核验外部域隔离(路径, &std::path::absolute(外部路径)?)?;
    }
    Ok(())
}

pub fn 核验外部域隔离(受管目录: &Path, 外部目录: &Path) -> io::Result<()> {
    let 受管目录 = 待建绝对路径(受管目录)?;
    let 外部目录 = 待建绝对路径(外部目录)?;
    if 配置域包含(&受管目录, &外部目录) || 配置域包含(&外部目录, &受管目录)
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "external Codex directory",
        ));
    }
    Ok(())
}

fn 配置域包含(目录: &Path, 根: &Path) -> bool {
    if 目录.starts_with(根) {
        return true;
    }
    if cfg!(windows) || cfg!(target_os = "macos") {
        let mut 目录段 = 目录.components();
        return 根.components().all(|根段| {
            目录段
                .next()
                .is_some_and(|子段| 子段.as_os_str().eq_ignore_ascii_case(根段.as_os_str()))
        });
    }
    false
}

fn 核验目录祖先(路径: &Path) -> io::Result<()> {
    if 路径.ancestors().any(|祖先| {
        祖先.file_name().is_some_and(|名称| {
            名称.eq_ignore_ascii_case(".codex") || 名称.eq_ignore_ascii_case(".codex-3rdparty")
        })
    }) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "external Codex directory",
        ));
    }
    for 祖先 in 路径.ancestors().filter(|祖先| 祖先.has_root()) {
        match fs::symlink_metadata(祖先) {
            Ok(属性) if 属性.is_dir() && !属性.file_type().is_symlink() => {}
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "redirected Twinny directory",
                ));
            }
            Err(错误) if 错误.kind() == io::ErrorKind::NotFound => {}
            Err(错误) => return Err(错误),
        }
    }
    Ok(())
}

pub fn 准备子目录(父目录: &Path, 名称: &str) -> io::Result<PathBuf> {
    let 路径 = 准备独立目录(父目录.join(名称))?;
    if 路径.parent() != Some(父目录) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "redirected Twinny child directory",
        ));
    }
    Ok(路径)
}

#[cfg(test)]
mod 测试 {
    use super::*;

    #[test]
    fn 配置域初始化时等待竞争锁且已有域可直接打开() {
        let mut 随机 = [0; 8];
        getrandom::fill(&mut 随机).unwrap();
        let 根 = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "twinny-配置域竞争-{:016x}",
            u64::from_le_bytes(随机)
        ));
        let 配置根 = 根.join("config/managed-profiles");
        let 配置域 = 配置根.join("example");
        fs::create_dir_all(&配置域).unwrap();
        let 锁路径 = 配置域.join("初始化.lock");
        let 锁 = fs::File::create(&锁路径).unwrap();
        锁.try_lock().unwrap();
        std::thread::scope(|范围| {
            let (发送, 就绪) = std::sync::mpsc::channel();
            let (根, 配置根) = (&根, &配置根);
            let 打开 = 范围.spawn(move || {
                let 结果 = 准备受管配置域(根, 配置根, "example", true);
                发送.send(结果).unwrap();
            });
            assert!(matches!(
                就绪.recv_timeout(Duration::from_millis(80)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ));
            锁.unlock().unwrap();
            let 域 = 就绪.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
            打开.join().unwrap();
            assert!(域.引擎目录.join("sessions").is_dir());
            锁.try_lock().unwrap();
            let 重开 = 准备受管配置域(根, 配置根, "example", true).unwrap();
            assert_eq!(重开.引擎目录, 域.引擎目录);
        });
        drop(锁);
        fs::remove_dir_all(根).unwrap();
    }

    #[test]
    fn 旧配置域必须是数据根内的真实目录且沿用历史() {
        let mut 随机 = [0; 8];
        getrandom::fill(&mut 随机).unwrap();
        let 根 = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("twinny-旧配置域-{:016x}", u64::from_le_bytes(随机)));
        let 旧目录 = 根.join("profile");
        fs::create_dir_all(旧目录.join("sessions")).unwrap();
        fs::write(旧目录.join("sessions/original.jsonl"), b"original").unwrap();
        let 引擎 = 核验已有引擎目录(&根, "profile").unwrap();
        assert_eq!(引擎, 旧目录.canonicalize().unwrap());
        assert_eq!(
            fs::read(引擎.join("sessions/original.jsonl")).unwrap(),
            b"original"
        );
        let 配置域根 = 根.join("config/managed-profiles");
        let 配置域 = 配置域根.join("existing");
        let 配置域 = 准备独立目录(配置域).unwrap();
        写入旧配置域绑定(&配置域, "profile").unwrap();
        写入旧配置域绑定(&配置域, "profile").unwrap();
        assert!(写入旧配置域绑定(&配置域, "other").is_err());
        let 重启后 = 受管配置域路径(&根, &配置域根, "existing", true).unwrap();
        assert_eq!(重启后.引擎目录, 引擎);
        assert!(!配置域.join("codex").exists());
        assert!(受管配置域路径(&根, &配置域根, "../other", true).is_err());
        #[cfg(windows)]
        {
            let 大小写目录 = 根.join("MixedCase");
            fs::create_dir_all(大小写目录.join("Sessions")).unwrap();
            assert!(
                核验已有引擎目录(&根, "mixedcase")
                    .is_ok_and(|目录| 目录 == 大小写目录.canonicalize().unwrap())
            );
        }
        for 无效目录 in [
            "config",
            "sessions",
            "profiles",
            "agent-link",
            "../profile",
            "missing",
        ] {
            assert!(核验已有引擎目录(&根, 无效目录).is_err());
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&旧目录, 根.join("alias")).unwrap();
            assert!(核验已有引擎目录(&根, "alias").is_err());
        }
        fs::remove_dir_all(根).unwrap();
    }

    #[test]
    fn 新数据根仅包含正式目录并沿用已有配置域和配对位置() {
        let mut 随机 = [0; 8];
        getrandom::fill(&mut 随机).unwrap();
        let 根 = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("twinny-layout-{:016x}", u64::from_le_bytes(随机)));
        let 根 = 准备独立目录(根).unwrap();
        for 名称 in 数据子目录 {
            准备子目录(&根, 名称).unwrap();
        }
        let 新配置域 = 解析配置域根(&根).unwrap();
        let 新设备信任 = 解析设备信任目录(&根, None).unwrap();
        assert_eq!(新配置域, 根.join("config/managed-profiles"));
        assert_eq!(新设备信任, 根.join("config/agent-link"));
        for 路径 in [&新配置域, &新设备信任] {
            准备独立目录(路径.clone()).unwrap();
        }
        assert_eq!(fs::read_dir(&根).unwrap().count(), 数据子目录.len());
        fs::remove_dir(&新配置域).unwrap();
        fs::remove_dir(&新设备信任).unwrap();

        // 旧版设置外观目录与旧官方会话目录同时存在。
        let 旧配置域 = 准备子目录(&根, "profiles").unwrap();
        let 旧会话 = 旧配置域.join("default/codex/sessions");
        fs::create_dir_all(&旧会话).unwrap();
        let 文件 = 旧会话.join("已保存会话.jsonl");
        fs::write(&文件, b"original session").unwrap();
        fs::create_dir_all(根.join("config/profiles/default")).unwrap();
        assert_eq!(解析配置域根(&根).unwrap(), 旧配置域);
        assert_eq!(fs::read(&文件).unwrap(), b"original session");
        assert!(!新配置域.exists());

        let 默认域 = 准备受管配置域(&根, &旧配置域, "default", false).unwrap();
        assert_eq!(默认域.引擎目录, 根);
        let 自定义默认域 = 准备受管配置域(&根, &旧配置域, "default", true).unwrap();
        assert_eq!(自定义默认域.引擎目录, 旧配置域.join("default/codex"));
        assert_eq!(fs::read(&文件).unwrap(), b"original session");
        let 项目域 = 准备受管配置域(&根, &旧配置域, "wowtype", true).unwrap();
        assert_eq!(项目域.引擎目录, 旧配置域.join("wowtype/codex"));
        assert!(项目域.引擎目录.join("sessions").is_dir());
        assert!(准备受管配置域(&根, &旧配置域, "../outside", true).is_err());

        准备独立目录(新设备信任.clone()).unwrap();
        let 旧设备信任 = 准备子目录(&根, "agent-link").unwrap();
        let 身份 = 旧设备信任.join(设备身份文件);
        fs::write(&身份, b"original identity").unwrap();
        assert_eq!(解析设备信任目录(&根, None).unwrap(), 旧设备信任);
        assert_eq!(fs::read(身份).unwrap(), b"original identity");
        fs::write(
            新设备信任.join(crate::agent_trust::信任文件),
            b"cannot discard",
        )
        .unwrap();
        assert_eq!(解析设备信任目录(&根, None).unwrap(), 新设备信任);
        fs::remove_dir_all(根).unwrap();
    }
}
