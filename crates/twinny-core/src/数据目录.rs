use crate::project_directory::待建绝对路径;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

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

pub fn 准备独立目录(路径: PathBuf) -> io::Result<PathBuf> {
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
