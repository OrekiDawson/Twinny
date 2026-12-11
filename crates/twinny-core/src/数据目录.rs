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

pub fn 解析配置域根(数据根: &Path) -> io::Result<PathBuf> {
    兼容配置子目录(数据根, "profiles", "managed-profiles", None)
}

pub fn 解析设备信任目录(
    数据根: &Path, 旧应用数据: Option<&Path>
) -> io::Result<PathBuf> {
    兼容配置子目录(数据根, "agent-link", "agent-link", 旧应用数据)
}

fn 兼容配置子目录(
    数据根: &Path,
    旧名称: &str,
    正式名称: &str,
    旧应用数据: Option<&Path>,
) -> io::Result<PathBuf> {
    let 正式目录 = 数据根.join("config").join(正式名称);
    let 原一级目录 = 数据根.join(旧名称);
    let 旧应用目录 = 旧应用数据.map(|目录| 目录.join(旧名称));
    for 目录 in [&正式目录, &原一级目录]
        .into_iter()
        .chain(旧应用目录.as_ref())
    {
        match fs::symlink_metadata(目录) {
            Ok(_) => {
                核验目录祖先(目录)?;
                return Ok(目录.clone());
            }
            Err(错误) if 错误.kind() == io::ErrorKind::NotFound => {}
            Err(错误) => return Err(错误),
        }
    }
    核验目录祖先(&正式目录)?;
    Ok(正式目录)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 新数据根仅包含正式目录并沿用已有配置域和配对位置() {
        let mut 随机 = [0; 8];
        getrandom::fill(&mut 随机).unwrap();
        let 根 =
            std::env::temp_dir().join(format!("twinny-layout-{:016x}", u64::from_le_bytes(随机)));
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

        let 旧设备信任 = 准备子目录(&根, "agent-link").unwrap();
        let 身份 = 旧设备信任.join("identity");
        fs::write(&身份, b"original identity").unwrap();
        assert_eq!(解析设备信任目录(&根, None).unwrap(), 旧设备信任);
        assert_eq!(fs::read(身份).unwrap(), b"original identity");
        assert!(!新设备信任.exists());
        fs::remove_dir_all(根).unwrap();
    }
}
