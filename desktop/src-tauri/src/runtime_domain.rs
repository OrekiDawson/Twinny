use std::{
    fs, io,
    path::{Path, PathBuf},
};

use tauri::Manager;
#[cfg(test)]
use twinny_core::data_directory::核验外部域隔离;
use twinny_core::{
    data_directory::{
        准备受管配置域, 准备子目录, 准备数据根, 准备独立目录, 受管配置域路径, 核验配置域名称,
        解析设备信任目录, 解析配置域根,
    },
    project_directory::待建绝对路径,
};

pub(crate) struct 运行域 {
    pub 数据目录: PathBuf,
    pub 配置目录: PathBuf,
    pub 配置域目录: PathBuf,
    pub 配置域根: PathBuf,
    pub 当前配置域: String,
    pub 启动配置文件: PathBuf,
    pub 强制配置域: bool,
    pub 旧外观目录: Option<PathBuf>,
    pub 迁移候选: Option<PathBuf>,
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
        let 数据目录 = 准备数据根()?;
        let 配置目录 = 数据目录.join("config");
        #[cfg(windows)]
        let 日志目录 = 数据目录.join("logs");
        let 配置域根 = 准备独立目录(解析配置域根(&数据目录)?)?;
        let 迁移候选 = if 自定义数据.is_none() {
            let 旧产品数据 = 原应用数据.with_file_name(if cfg!(target_os = "linux") {
                "twinny"
            } else {
                "Twinny"
            });
            let 候选 = 旧产品数据.join("profiles/default/codex");
            (候选 != 数据目录 && 候选.join("sessions").is_dir()).then_some(候选)
        } else {
            None
        };
        let 启动配置文件 = 配置目录.join("启动配置域");
        let 显式配置域 = match std::env::var("TWINNY_PROFILE") {
            Ok(名称) => Some(名称),
            Err(std::env::VarError::NotPresent) => None,
            Err(错误) => return Err(错误.into()),
        };
        let 强制配置域 = 显式配置域.is_some();
        let 配置域名称 = match 显式配置域 {
            Some(名称) => 名称,
            None => 读取有效启动配置域(&启动配置文件, &数据目录, &配置域根)
                .unwrap_or_else(|_| "default".into()),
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
        let 受管配置域 =
            准备受管配置域(&数据目录, &配置域根, &配置域名称, 自定义数据.is_some())?;
        let 配置域目录 = 受管配置域.目录;
        let 引擎配置目录 = 受管配置域.引擎目录;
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
            && 选择引擎程序(&内嵌运行时, &受管运行时, None).is_ok()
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
            迁移候选,
            旧数据目录,
            引擎配置目录,
            受管运行时,
            内嵌运行时,
            指定引擎,
            #[cfg(windows)]
            沙箱初始化失败,
        })
    }

    pub fn 设备信任目录(&self) -> io::Result<PathBuf> {
        解析设备信任目录(&self.数据目录, self.旧数据目录.as_deref())
    }

    pub fn 引擎程序(&self) -> Result<PathBuf, &'static str> {
        #[cfg(windows)]
        if self.沙箱初始化失败 {
            return Err("project_sandbox_not_ready");
        }
        选择引擎程序(&self.内嵌运行时, &self.受管运行时, self.指定引擎.as_deref())
    }
}

fn 选择引擎程序(
    内嵌运行时: &Path,
    受管运行时: &Path,
    指定引擎: Option<&Path>,
) -> Result<PathBuf, &'static str> {
    if let Some(指定路径) = 指定引擎 {
        return 指定路径
            .is_file()
            .then(|| 指定路径.to_owned())
            .ok_or("engine_unavailable");
    }
    let 文件名 = if cfg!(windows) { "codex.exe" } else { "codex" };
    [内嵌运行时, 受管运行时]
        .into_iter()
        .map(|运行时| 运行时.join("bin").join(文件名))
        .find(|路径| 路径.is_file())
        .ok_or("engine_unavailable")
}

pub(crate) fn 读取有效启动配置域(
    配置: &Path,
    数据根: &Path,
    配置域根: &Path,
) -> io::Result<String> {
    let 名称 = 读取启动配置域(配置)?;
    if 可选配置域(数据根, 配置域根, &名称).is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "所选启动配置域不可用",
        ));
    }
    Ok(名称)
}

pub(crate) fn 可选配置域(
    数据根: &Path,
    根: &Path,
    名称: &str,
) -> Option<Option<twinny_core::codex::会话导入::导入概要>> {
    if !核验配置域名称(名称) {
        return None;
    }
    if 名称 == "default" {
        return Some(None);
    }
    let 目录 = 根.join(名称);
    if !目录.symlink_metadata().is_ok_and(|属性| 属性.is_dir()) {
        return None;
    }
    if 名称.starts_with("import-") {
        return twinny_core::codex::会话导入::读取导入概要(&目录)
            .ok()
            .flatten()
            .map(Some);
    }
    let 引擎目录 = 受管配置域路径(数据根, 根, 名称, true).ok()?.引擎目录;
    [&引擎目录, &引擎目录.join("sessions")]
        .into_iter()
        .all(|路径| 路径.symlink_metadata().is_ok_and(|属性| 属性.is_dir()))
        .then_some(None)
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
    // 交由固定版本的 Codex 按宿主能力和系统策略选择沙箱。
    let 写入 = 文件
        .write_all(b"[features]\nprefer_mxc = true\n\n[windows]\nsandbox = \"elevated\"\n")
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

    #[test]
    fn 可切换已创建的受管配置域及保留导入验证() {
        let 目录 = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("twinny-select-managed-{}", std::process::id()));
        fs::create_dir(&目录).unwrap();
        assert!(可选配置域(&目录, &目录, "wowtype").is_none());
        assert!(可选配置域(&目录, &目录, "../unrelated").is_none());
        fs::create_dir_all(目录.join("wowtype/codex/sessions")).unwrap();
        assert!(可选配置域(&目录, &目录, "wowtype").is_some());
        let 启动 = 目录.join("selection");
        fs::write(
            &启动, "wowtype
",
        )
        .unwrap();
        assert_eq!(读取有效启动配置域(&启动, &目录, &目录).unwrap(), "wowtype");
        let 旧域 = 目录.join("existing");
        fs::create_dir_all(旧域.join("sessions")).unwrap();
        fs::create_dir(目录.join("legacy")).unwrap();
        fs::write(目录.join("legacy/旧配置域"), "existing\n").unwrap();
        fs::write(&启动, "legacy\n").unwrap();
        assert_eq!(读取有效启动配置域(&启动, &目录, &目录).unwrap(), "legacy");
        fs::remove_dir(旧域.join("sessions")).unwrap();
        assert!(读取有效启动配置域(&启动, &目录, &目录).is_err());
        fs::create_dir_all(目录.join("import-invalid/codex/sessions")).unwrap();
        assert!(可选配置域(&目录, &目录, "import-invalid").is_none());
        fs::remove_dir_all(目录).unwrap();
    }

    #[test]
    fn 引擎默认优先内嵌而缺失时使用受管运行时() {
        let 根 = std::env::temp_dir().join(format!("twinny-engine-{}", std::process::id()));
        let 内嵌 = 根.join("内嵌");
        let 受管 = 根.join("受管");
        let 文件名 = if cfg!(windows) { "codex.exe" } else { "codex" };
        let 内嵌程序 = 内嵌.join("bin").join(文件名);
        let 受管程序 = 受管.join("bin").join(文件名);
        let 指定程序 = 根.join(文件名);
        assert!(选择引擎程序(&内嵌, &受管, None).is_err());
        fs::create_dir_all(受管程序.parent().unwrap()).unwrap();
        fs::write(&受管程序, []).unwrap();
        assert_eq!(选择引擎程序(&内嵌, &受管, None).unwrap(), 受管程序);
        fs::create_dir_all(内嵌程序.parent().unwrap()).unwrap();
        fs::write(&内嵌程序, []).unwrap();
        assert_eq!(选择引擎程序(&内嵌, &受管, None).unwrap(), 内嵌程序);
        assert!(选择引擎程序(&内嵌, &受管, Some(&指定程序)).is_err());
        fs::write(&指定程序, []).unwrap();
        assert_eq!(
            选择引擎程序(&内嵌, &受管, Some(&指定程序)).unwrap(),
            指定程序
        );
        fs::remove_dir_all(根).unwrap();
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
            "[features]\nprefer_mxc = true\n\n[windows]\nsandbox = \"elevated\"\n"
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
