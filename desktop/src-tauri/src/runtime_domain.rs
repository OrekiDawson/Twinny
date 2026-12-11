use std::{
    fs, io,
    path::{Path, PathBuf},
};

use tauri::Manager;
use twinny_core::project_directory::待建绝对路径;

pub(crate) struct 运行域 {
    pub 数据目录: PathBuf,
    pub 配置目录: PathBuf,
    pub 配置域目录: PathBuf,
    pub 配置域根: PathBuf,
    pub 当前配置域: String,
    pub 启动配置文件: PathBuf,
    pub 强制配置域: bool,
    pub 旧外观目录: Option<PathBuf>,
    旧数据目录: Option<PathBuf>,
    pub 引擎配置目录: PathBuf,
    受管运行时: PathBuf,
    内嵌运行时: PathBuf,
    指定引擎: Option<PathBuf>,
    #[cfg(windows)]
    沙箱初始化失败: bool,
}

impl 运行域 {
    pub fn 打开(应用: &tauri::AppHandle) -> Result<Self, Box<dyn std::error::Error>> {
        let 系统路径 = 应用.path();
        let 原应用数据 = 待建绝对路径(&系统路径.app_local_data_dir()?)?;
        let 自定义数据 = std::env::var_os("TWINNY_DATA_DIR").map(PathBuf::from);
        let 数据目录 = 准备独立目录(自定义数据.clone().unwrap_or(应用目录(&原应用数据)?))?;
        let 选择目录 = |名称: &str, 平台目录: PathBuf| {
            准备独立目录(if 自定义数据.is_some() {
                数据目录.join(名称)
            } else {
                平台目录
            })
        };
        let 配置目录 = 选择目录("config", 应用目录(&系统路径.app_config_dir()?)?)?;
        选择目录("cache", 应用目录(&系统路径.app_cache_dir()?)?)?;
        #[cfg(target_os = "macos")]
        选择目录("logs", 应用目录(&系统路径.app_log_dir()?)?)?;
        #[cfg(windows)]
        let 日志目录 = 准备子目录(&数据目录, "logs")?;
        #[cfg(target_os = "linux")]
        准备子目录(&数据目录, "logs")?;
        let 配置域根 = 准备子目录(&数据目录, "profiles")?;
        let 启动配置文件 = 配置目录.join("启动配置域");
        let 显式配置域 = match std::env::var("TWINNY_PROFILE") {
            Ok(名称) => Some(名称),
            Err(std::env::VarError::NotPresent) => None,
            Err(错误) => return Err(错误.into()),
        };
        let 强制配置域 = 显式配置域.is_some();
        let 配置域名称 = match 显式配置域 {
            Some(名称) => 名称,
            None => {
                读取有效启动配置域(&启动配置文件, &配置域根).unwrap_or_else(|_| "default".into())
            }
        };
        if !核验配置域名称(&配置域名称) {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "invalid Twinny profile").into(),
            );
        }
        let 旧数据目录 = 自定义数据.is_none().then_some(原应用数据);
        let 旧外观目录 = if 配置域名称 == "default" {
            旧数据目录.clone()
        } else {
            None
        };
        let 配置目录 = 准备子目录(&准备子目录(&配置目录, "profiles")?, &配置域名称)?;
        let 配置域目录 = 准备子目录(&配置域根, &配置域名称)?;
        let 引擎配置目录 = 准备子目录(&配置域目录, "codex")?;
        let 受管运行时 = 准备子目录(&数据目录, "runtime")?;
        let 内嵌运行时 = 系统路径.resource_dir()?.join("runtime");
        let 指定引擎 = std::env::var_os("TWINNY_CODEX_BINARY")
            .map(PathBuf::from)
            .map(|路径| {
                if 路径.is_absolute() {
                    Ok(路径)
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "expected absolute Codex binary path",
                    ))
                }
            })
            .transpose()?;
        #[cfg(windows)]
        let mut 沙箱初始化失败 = false;
        #[cfg(windows)]
        if 指定引擎.is_none()
            && 内嵌运行时.join("bin/codex.exe").is_file()
            && let Err(错误) = 初始化受限沙箱配置(&引擎配置目录)
        {
            use std::io::Write;
            沙箱初始化失败 = true;
            if let Ok(mut 日志) = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(日志目录.join("受限沙箱初始化失败.log"))
            {
                let _ = writeln!(日志, "受限沙箱初始化失败：{错误}");
            }
        }
        Ok(Self {
            数据目录,
            配置目录,
            配置域目录,
            配置域根,
            当前配置域: 配置域名称,
            启动配置文件,
            强制配置域,
            旧外观目录,
            旧数据目录,
            引擎配置目录,
            受管运行时,
            内嵌运行时,
            指定引擎,
            #[cfg(windows)]
            沙箱初始化失败,
        })
    }

    pub fn 设备信任目录(&self) -> PathBuf {
        let 目标 = self.数据目录.join("agent-link");
        if matches!(目标.symlink_metadata(), Err(错误) if 错误.kind() == io::ErrorKind::NotFound)
            && let Some(旧数据) = &self.旧数据目录
        {
            let 旧目录 = 旧数据.join("agent-link");
            if matches!(旧目录.symlink_metadata(), Ok(属性) if 属性.is_dir() && !属性.file_type().is_symlink())
            {
                // 配对私钥留在原 Twinny 路径，供现有后台服务继续使用。
                return 旧目录;
            }
        }
        目标
    }

    pub fn 引擎程序(&self) -> Result<PathBuf, &'static str> {
        #[cfg(windows)]
        if self.沙箱初始化失败 {
            return Err("project_sandbox_not_ready");
        }
        if let Some(指定路径) = &self.指定引擎 {
            return 指定路径
                .is_file()
                .then(|| 指定路径.to_owned())
                .ok_or("engine_unavailable");
        }
        let 文件名 = if cfg!(windows) { "codex.exe" } else { "codex" };
        [
            self.内嵌运行时.join("bin").join(文件名),
            self.受管运行时.join("bin").join(文件名),
        ]
        .into_iter()
        .find(|路径| 路径.is_file())
        .ok_or("engine_unavailable")
    }
}

pub(crate) fn 读取有效启动配置域(
    配置: &Path, 配置域根: &Path
) -> io::Result<String> {
    let 名称 = 读取启动配置域(配置)?;
    if 名称 != "default" {
        let 配置域 = 配置域根.join(&名称);
        if !名称.starts_with("import-")
            || !配置域.symlink_metadata()?.is_dir()
            || twinny_core::codex::会话导入::读取导入概要(&配置域)?.is_none()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "所选启动配置域不可用",
            ));
        }
    }
    Ok(名称)
}

fn 读取启动配置域(配置: &Path) -> io::Result<String> {
    use std::io::Read;
    let mut 名称 = String::new();
    match fs::File::open(配置) {
        Ok(文件) => 文件.take(34).read_to_string(&mut 名称)?,
        Err(错误) if 错误.kind() == io::ErrorKind::NotFound => return Ok("default".into()),
        Err(错误) => return Err(错误),
    };
    let 名称 = 名称.strip_suffix('\n').unwrap_or(&名称);
    if !核验配置域名称(名称) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "启动配置域无效"));
    }
    Ok(名称.to_owned())
}

#[cfg(windows)]
fn 初始化受限沙箱配置(配置域: &Path) -> io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static 暂存序号: AtomicU64 = AtomicU64::new(0);
    let 配置 = 配置域.join("config.toml");
    match 配置.symlink_metadata() {
        Ok(_) => return Ok(()),
        Err(错误) if 错误.kind() == io::ErrorKind::NotFound => {}
        Err(错误) => return Err(错误),
    }
    let 时间 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let 序号 = 暂存序号.fetch_add(1, Ordering::Relaxed);
    let 暂存 = 配置域.join(format!(
        ".config.toml.{}.{时间}.{序号}.tmp",
        std::process::id()
    ));
    let mut 文件 = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&暂存)?;
    // Windows 安装包固定携带支持 MXC 的运行时，工作区权限仍由引擎回执确认。
    let 写入 = 文件
        .write_all(b"[windows]\nsandbox = \"mxc\"\n")
        .and_then(|()| 文件.sync_all());
    drop(文件);
    let 发布 = 写入.and_then(|()| {
        twinny_core::持久发布新文件(&暂存, &配置).or_else(|错误| {
            if 错误.kind() == io::ErrorKind::PermissionDenied {
                // 可创建但不可重命名的目录可以尝试原子创建同一个已落盘文件的链接。
                fs::hard_link(&暂存, &配置)
            } else {
                Err(错误)
            }
        })
    });
    let _ = fs::remove_file(暂存);
    match 发布 {
        Err(错误) if 错误.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        结果 => 结果,
    }
}

fn 应用目录(框架路径: &Path) -> io::Result<PathBuf> {
    let 名称 = if cfg!(target_os = "linux") {
        "twinny"
    } else {
        "Twinny"
    };
    let 系统目录 = 框架路径
        .parent()
        .ok_or_else(|| io::Error::other("Twinny system directory unavailable"))?;
    Ok(待建绝对路径(系统目录)?.join(名称))
}

fn 准备独立目录(路径: PathBuf) -> io::Result<PathBuf> {
    if !路径.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected absolute Twinny directory",
        ));
    }
    核验目录祖先(&路径)?;
    if let Some(外部路径) = std::env::var_os("CODEX_HOME").filter(|路径| !路径.is_empty()) {
        核验外部域隔离(&路径, &std::path::absolute(外部路径)?)?;
    }
    fs::create_dir_all(&路径)?;
    let 规范路径 = 路径.canonicalize()?;
    核验目录祖先(&规范路径)?;
    Ok(规范路径)
}

fn 核验外部域隔离(受管目录: &Path, 外部目录: &Path) -> io::Result<()> {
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

fn 准备子目录(父目录: &Path, 名称: &str) -> io::Result<PathBuf> {
    let 路径 = 准备独立目录(父目录.join(名称))?;
    if 路径.parent() != Some(父目录) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "redirected Twinny child directory",
        ));
    }
    Ok(路径)
}

pub(crate) fn 核验配置域名称(名称: &str) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 配置域名称只包含可移植的单个路径片段() {
        assert!(核验配置域名称("default"));
        assert!(核验配置域名称("wowtype-01"));
        for 无效名称 in [
            "..",
            "upperCase",
            "foo/bar",
            "foo\\bar",
            "com1",
            "nul",
            "123",
            "",
        ] {
            assert!(!核验配置域名称(无效名称));
        }
    }

    #[cfg(windows)]
    #[test]
    fn 受限沙箱初始化保留显式配置() {
        let 目录 = std::env::temp_dir().join(format!("twinny-sandbox-seed-{}", std::process::id()));
        fs::create_dir(&目录).unwrap();
        let 配置 = 目录.join("config.toml");
        初始化受限沙箱配置(&目录).unwrap();
        assert_eq!(
            fs::read_to_string(&配置).unwrap(),
            "[windows]\nsandbox = \"mxc\"\n"
        );
        fs::write(&配置, "[windows]\nsandbox = \"elevated\"\n").unwrap();
        初始化受限沙箱配置(&目录).unwrap();
        assert_eq!(
            fs::read_to_string(&配置).unwrap(),
            "[windows]\nsandbox = \"elevated\"\n"
        );
        let 暂存 = 目录.join("atomic-test.tmp");
        fs::write(&暂存, b"pending config").unwrap();
        let 结果 = twinny_core::持久发布新文件(&暂存, &配置).unwrap_err();
        assert_eq!(结果.kind(), io::ErrorKind::AlreadyExists);
        assert!(fs::read_to_string(&配置).unwrap().contains("elevated"));
        fs::remove_file(暂存).unwrap();
        fs::remove_file(配置).unwrap();
        fs::remove_dir(目录).unwrap();
    }

    #[test]
    fn 未创建外部域仍检查重叠() {
        let 外部目录 = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("external-{}", std::process::id()));
        let 受管目录 = 外部目录.join("twinny");
        let 阻断 = 核验外部域隔离(&受管目录, &外部目录).unwrap_err();
        assert_eq!(阻断.kind(), io::ErrorKind::PermissionDenied);
        assert!(!外部目录.exists());
    }

    #[test]
    fn 禁止在外部默认目录创建受管子目录() {
        let 外部目录 = std::env::temp_dir().join(".codex").join("twinny-test");
        let 错误 = 准备独立目录(外部目录).unwrap_err();
        assert_eq!(错误.kind(), io::ErrorKind::PermissionDenied);
    }
}
