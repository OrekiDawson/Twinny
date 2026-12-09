use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub struct 个人助理目录 {
    pub 工作目录: PathBuf,
}

impl 个人助理目录 {
    /// 跟随实际账户主目录，解析当前进程的 Twinny 路径覆盖。
    pub fn 从环境解析() -> io::Result<Self> {
        Self::解析(
            dirs::home_dir().as_deref(),
            std::env::var_os("TWINNY_HOME"),
            std::env::var_os("TWINNY_WORKSPACE"),
        )
    }

    fn 解析(
        主目录: Option<&Path>,
        数据覆盖: Option<OsString>,
        工作区覆盖: Option<OsString>,
    ) -> io::Result<Self> {
        let 解析覆盖 = |覆盖: OsString| -> io::Result<PathBuf> {
            let 路径 = PathBuf::from(覆盖);
            if 路径.is_absolute() {
                return Ok(路径);
            }
            if let Ok(后缀) = 路径.strip_prefix("~") {
                return Ok(主目录
                    .ok_or_else(|| io::Error::other("用户主目录不可用"))?
                    .join(后缀));
            }
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Twinny 路径须为绝对路径或以 ~/ 开头",
            ))
        };
        let 数据目录 = match 数据覆盖 {
            Some(覆盖) => 解析覆盖(覆盖)?,
            None => 主目录
                .ok_or_else(|| io::Error::other("用户主目录不可用"))?
                .join(".twinny"),
        };
        let 工作目录 = match 工作区覆盖 {
            Some(覆盖) => 解析覆盖(覆盖)?,
            None => 数据目录.join("workspace"),
        };
        Ok(Self { 工作目录 })
    }

    /// 创建持久目录，沿用已有文件和目录内容。
    pub fn 准备工作目录(&self) -> io::Result<PathBuf> {
        fs::create_dir_all(&self.工作目录)?;
        核验工作目录(&self.工作目录)
    }
}

/// 已指定的工作目录必须存在且可读取。检查不写入引擎或项目配置。
pub fn 核验工作目录(目录: &Path) -> io::Result<PathBuf> {
    if !目录.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "工作目录须为绝对路径",
        ));
    }
    let 路径 = 目录.canonicalize()?;
    // read_dir 同时检查目录类型和访问权限。
    fs::read_dir(&路径)?;
    Ok(路径)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 解析默认位置和两种覆盖并保留已有文件() {
        let 主目录 = std::env::temp_dir().join(format!(
            "twinny-personal-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        fs::create_dir(&主目录).unwrap();
        let 默认 = 个人助理目录::解析(Some(&主目录), None, None).unwrap();
        assert_eq!(默认.工作目录, 主目录.join(".twinny/workspace"));
        assert!(!默认.工作目录.exists());
        let 指定根 =
            个人助理目录::解析(Some(&主目录), Some("~/自定义 Twinny".into()), None).unwrap();
        assert_eq!(
            指定根.工作目录,
            主目录.join("自定义 Twinny").join("workspace")
        );
        let 工作区 = 个人助理目录::解析(
            Some(&主目录),
            Some(主目录.join("自定义 Twinny").into_os_string()),
            Some(主目录.join("个人文件").into_os_string()),
        )
        .unwrap();
        let 目录 = 工作区.准备工作目录().unwrap();
        let 文档 = 目录.join("笔记.md");
        fs::write(&文档, "keep").unwrap();
        assert_eq!(工作区.准备工作目录().unwrap(), 目录);
        assert_eq!(fs::read_to_string(文档).unwrap(), "keep");
        assert!(!目录.join(".git").exists());
        assert!(!目录.join(".codex").exists());
        assert!(核验工作目录(&主目录.join("missing")).is_err());
        assert!(个人助理目录::解析(Some(&主目录), None, Some("relative".into())).is_err());
        fs::remove_dir_all(主目录).unwrap();
    }
}
