use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use super::重试配置::{原生最大重试次数, 重试类别};

const 默认配置文件: &str = "twinny-retry-defaults.json";
const 默认配置锁: &str = "twinny-retry-defaults.lock";
const 配置容量: u64 = 4096;
static 临时文件序号: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct 配置域重试默认值 {
    pub 请求: Option<u64>,
    pub 流重连: Option<u64>,
}

impl 配置域重试默认值 {
    pub fn 展示(self) -> Value {
        json!({"requestMaxRetries":self.请求,"streamMaxRetries":self.流重连})
    }
}

#[derive(Debug, thiserror::Error)]
pub enum 重试默认值错误 {
    #[error("无法访问选定配置域的重试默认值")]
    存储(#[from] io::Error),
    #[error("选定配置域的重试默认值文件无效")]
    格式,
    #[error("正在更新选定配置域的重试默认值，请重新读取")]
    正在更新,
    #[error("选定配置域的重试默认值已被修改，请重新读取")]
    外部修改,
    #[error("重试默认值已保存或已符合请求，但未确认锁释放。请重新读取后再操作")]
    解锁未确认(#[source] io::Error),
    #[error("重试次数必须在 0 到 {原生最大重试次数} 之间")]
    次数超限,
}

pub struct 重试默认值存储 {
    根: PathBuf,
}

impl 重试默认值存储 {
    pub fn 打开(配置域: &Path) -> Result<Self, 重试默认值错误> {
        let 根 = 配置域.canonicalize()?;
        if !根.is_dir() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "配置域必须是目录").into());
        }
        Ok(Self { 根 })
    }

    pub fn 读取(&self) -> Result<配置域重试默认值, 重试默认值错误> {
        let 内容 = 读取文件(&self.根.join(默认配置文件))?;
        解析配置(内容.as_deref())
    }

    pub fn 设置(
        &self,
        类别: 重试类别,
        次数: Option<u64>,
    ) -> Result<配置域重试默认值, 重试默认值错误> {
        if 次数.is_some_and(|次数| 次数 > 原生最大重试次数) {
            return Err(重试默认值错误::次数超限);
        }
        self.更新(|mut 配置| {
            match 类别 {
                重试类别::请求 => 配置.请求 = 次数,
                重试类别::流重连 => 配置.流重连 = 次数,
            }
            配置
        })
    }

    pub fn 恢复默认(&self) -> Result<配置域重试默认值, 重试默认值错误> {
        self.更新(|_| 配置域重试默认值::default())
    }

    fn 更新(
        &self,
        修改: impl FnOnce(配置域重试默认值) -> 配置域重试默认值,
    ) -> Result<配置域重试默认值, 重试默认值错误> {
        let 锁路径 = self.根.join(默认配置锁);
        检查文件(&锁路径)?;
        let 锁 = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&锁路径)?;
        match 锁.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Err(重试默认值错误::正在更新),
            Err(fs::TryLockError::Error(错误)) => return Err(错误.into()),
        }
        let 结果 = self.持锁更新(修改);
        // 子进程启动可能短暂继承该文件描述符。主动解锁避免下一次写入误报占用。
        let 解锁 = 锁.unlock();
        let 配置 = 结果?;
        解锁.map_err(重试默认值错误::解锁未确认)?;
        Ok(配置)
    }

    fn 持锁更新(
        &self,
        修改: impl FnOnce(配置域重试默认值) -> 配置域重试默认值,
    ) -> Result<配置域重试默认值, 重试默认值错误> {
        let 路径 = self.根.join(默认配置文件);
        let 原内容 = 读取文件(&路径)?;
        let 原配置 = 解析配置(原内容.as_deref())?;
        let 配置 = 修改(原配置);
        if 配置 == 原配置 {
            return Ok(配置);
        }
        let 内容 = 配置.展示().to_string();

        let 临时路径 = self.根.join(format!(
            ".{默认配置文件}.{}.{}.tmp",
            std::process::id(),
            临时文件序号.fetch_add(1, Ordering::Relaxed)
        ));
        let mut 临时 = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&临时路径)?;
        let 结果 = (|| {
            临时.write_all(内容.as_bytes())?;
            临时.sync_all()?;
            drop(临时);
            if 读取文件(&路径)? != 原内容 {
                return Err(重试默认值错误::外部修改);
            }
            fs::rename(&临时路径, &路径)?;
            Ok(配置)
        })();
        if 结果.is_err() {
            let _ = fs::remove_file(临时路径);
        }
        结果
    }
}

fn 检查文件(路径: &Path) -> Result<(), 重试默认值错误> {
    match fs::symlink_metadata(路径) {
        Ok(属性) if 属性.is_file() => Ok(()),
        Ok(_) => Err(重试默认值错误::格式),
        Err(错误) if 错误.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(错误) => Err(错误.into()),
    }
}

fn 读取文件(路径: &Path) -> Result<Option<Vec<u8>>, 重试默认值错误> {
    检查文件(路径)?;
    let 文件 = match File::open(路径) {
        Ok(文件) => 文件,
        Err(错误) if 错误.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(错误) => return Err(错误.into()),
    };
    let mut 内容 = Vec::new();
    文件.take(配置容量 + 1).read_to_end(&mut 内容)?;
    if 内容.len() as u64 > 配置容量 {
        return Err(重试默认值错误::格式);
    }
    Ok(Some(内容))
}

fn 解析配置(内容: Option<&[u8]>) -> Result<配置域重试默认值, 重试默认值错误> {
    let Some(内容) = 内容 else {
        return Ok(配置域重试默认值::default());
    };
    let 值: Value = serde_json::from_slice(内容).map_err(|_| 重试默认值错误::格式)?;
    let 字段 = 值.as_object().ok_or(重试默认值错误::格式)?;
    if 字段
        .keys()
        .any(|键| !matches!(键.as_str(), "requestMaxRetries" | "streamMaxRetries"))
    {
        return Err(重试默认值错误::格式);
    }
    let 次数 = |键| match 字段.get(键) {
        None | Some(Value::Null) => Ok(None),
        Some(值) => 值
            .as_u64()
            .filter(|次数| *次数 <= 原生最大重试次数)
            .map(Some)
            .ok_or(重试默认值错误::格式),
    };
    Ok(配置域重试默认值 {
        请求: 次数("requestMaxRetries")?,
        流重连: 次数("streamMaxRetries")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 保留零值和另一类配置且按域隔离() {
        let 根 = std::env::temp_dir().join(format!(
            "twinny-retry-defaults-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let 一 = 根.join("one");
        let 二 = 根.join("two");
        fs::create_dir_all(&一).unwrap();
        fs::create_dir_all(&二).unwrap();
        let 存储 = 重试默认值存储::打开(&一).unwrap();
        存储.设置(重试类别::请求, Some(0)).unwrap();
        存储.设置(重试类别::流重连, Some(4)).unwrap();
        assert_eq!(
            重试默认值存储::打开(&一).unwrap().读取().unwrap(),
            配置域重试默认值 {
                请求: Some(0),
                流重连: Some(4)
            }
        );
        assert_eq!(
            重试默认值存储::打开(&二).unwrap().读取().unwrap(),
            配置域重试默认值::default()
        );
        let 另一域 = 重试默认值存储::打开(&二).unwrap();
        另一域.设置(重试类别::请求, Some(7)).unwrap();
        fs::write(一.join("config.toml"), "model_provider = \"custom\"\n").unwrap();
        存储.设置(重试类别::请求, None).unwrap();
        assert_eq!(存储.读取().unwrap().流重连, Some(4));
        assert_eq!(存储.读取().unwrap().请求, None);
        存储.设置(重试类别::请求, Some(0)).unwrap();
        assert_eq!(存储.恢复默认().unwrap(), 配置域重试默认值::default());
        assert_eq!(
            重试默认值存储::打开(&一).unwrap().读取().unwrap(),
            配置域重试默认值::default()
        );
        assert_eq!(另一域.读取().unwrap().请求, Some(7));
        assert_eq!(
            fs::read_to_string(一.join("config.toml")).unwrap(),
            "model_provider = \"custom\"\n"
        );
        fs::remove_file(一.join("config.toml")).unwrap();
        fs::remove_file(二.join(默认配置文件)).unwrap();
        fs::remove_file(二.join(默认配置锁)).unwrap();
        fs::remove_file(一.join(默认配置文件)).unwrap();
        fs::remove_file(一.join(默认配置锁)).unwrap();
        fs::remove_dir(一).unwrap();
        fs::remove_dir(二).unwrap();
        fs::remove_dir(根).unwrap();
    }

    #[test]
    fn 拒绝无效内容及未知格式() {
        for 内容 in [
            &b"[]"[..],
            &b"{\"requestMaxRetries\":-1}"[..],
            &b"{\"streamMaxRetries\":101}"[..],
            &b"{\"streamMaxRetries\":1.0}"[..],
            &b"{\"future\":0}"[..],
        ] {
            assert!(matches!(解析配置(Some(内容)), Err(重试默认值错误::格式)));
        }
    }
}
