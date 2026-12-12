use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use url::Url;

pub const 本地例外: &str = "localhost,.localhost,.local,127.0.0.0/8,::1,169.254.0.0/16,10.0.0.0/8,172.16.0.0/12,192.168.0.0/16,fc00::/7,fe80::/10";

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "camelCase", deny_unknown_fields)]
pub enum 网络代理 {
    #[default]
    System,
    Direct,
    Custom {
        address: String,
    },
}

impl 网络代理 {
    pub fn 核验(&self) -> io::Result<()> {
        let Self::Custom { address } = self else {
            return Ok(());
        };
        let 不可用 = || io::Error::new(io::ErrorKind::InvalidInput, "invalid proxy address");
        if address.len() > 1024 {
            return Err(不可用());
        }
        let url = Url::parse(address).map_err(|_| 不可用())?;
        if !matches!(url.scheme(), "http" | "https" | "socks5" | "socks5h")
            || url.host().is_none()
            || url.port_or_known_default().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !matches!(url.path(), "" | "/")
        {
            return Err(不可用());
        }
        Ok(())
    }

    pub fn 进程(&self, mut 进程: crate::process::ProcessSpec) -> crate::process::ProcessSpec {
        let 地址 = match self {
            Self::System => {
                let 例外 = std::env::var("NO_PROXY")
                    .ok()
                    .or_else(|| std::env::var("no_proxy").ok())
                    .filter(|现有| !现有.is_empty())
                    .map_or_else(|| 本地例外.to_owned(), |现有| format!("{现有},{本地例外}"));
                return 进程.env("NO_PROXY", &例外).env("no_proxy", &例外);
            }
            Self::Direct => "",
            Self::Custom { address } => address,
        };
        for 键 in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
        ] {
            进程 = 进程.env(键, 地址);
        }
        let 例外 = if matches!(self, Self::Direct) {
            "*"
        } else {
            本地例外
        };
        进程.env("NO_PROXY", 例外).env("no_proxy", 例外)
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct 网络设置 {
    #[serde(default)]
    pub default: 网络代理,
    pub codex: Option<网络代理>,
    pub updates: Option<网络代理>,
}

impl 网络设置 {
    fn 核验(&self) -> io::Result<()> {
        self.default.核验()?;
        for 代理 in [&self.codex, &self.updates].into_iter().flatten() {
            代理.核验()?;
        }
        Ok(())
    }

    pub fn 读取() -> io::Result<Self> {
        let 路径 = 配置路径()?;
        use std::io::Read;
        let 文件 = match fs::File::open(&路径) {
            Ok(文件) => 文件,
            Err(错误) if 错误.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(错误) => return Err(错误),
        };
        let mut 数据 = Vec::new();
        文件.take(4097).read_to_end(&mut 数据)?;
        if 数据.len() > 4096 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let 设置: Self = serde_json::from_slice(&数据).map_err(io::Error::other)?;
        设置.核验()?;
        Ok(设置)
    }

    pub fn 保存(&self) -> io::Result<()> {
        use std::io::Write;
        self.核验()?;
        let 内容 = serde_json::to_vec(self).map_err(io::Error::other)?;
        let 路径 = 配置路径()?;
        let 目录 = 路径.parent().ok_or(io::ErrorKind::InvalidInput)?;
        fs::create_dir_all(目录)?;
        let mut 随机 = [0; 16];
        getrandom::fill(&mut 随机).map_err(|错误| io::Error::other(错误.to_string()))?;
        let 暂存 = 目录.join(format!(".network-{}.tmp", uuid::Uuid::from_bytes(随机)));
        let mut 文件 = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&暂存)?;
        let 写入 = 文件.write_all(&内容).and_then(|()| 文件.sync_all());
        drop(文件);
        let 结果 = 写入.and_then(|()| 替换(&暂存, &路径));
        if 结果.is_err() {
            let _ = fs::remove_file(暂存);
        }
        结果
    }

    pub fn codex(&self) -> &网络代理 {
        self.codex.as_ref().unwrap_or(&self.default)
    }
    pub fn updates(&self) -> &网络代理 {
        self.updates.as_ref().unwrap_or(&self.default)
    }
}

fn 配置路径() -> io::Result<PathBuf> {
    Ok(crate::data_directory::解析数据根()?
        .join("config")
        .join("network-proxy.json"))
}

fn 替换(源: &Path, 目标: &Path) -> io::Result<()> {
    #[cfg(windows)]
    return twinny_win_process::持久替换文件(源, 目标);
    #[cfg(not(windows))]
    fs::rename(源, 目标)
}
