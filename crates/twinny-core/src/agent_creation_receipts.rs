use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{agent_link::Codex运行组合, agent_pairing::DeviceId};

const 回执上限: usize = 256;
const 存储字节上限: u64 = 256 * 1024;

pub(crate) struct 回执文件 {
    目录: PathBuf,
    文件: PathBuf,
    锁: PathBuf,
    字节上限: u64,
}

pub(crate) struct 创建回执库(回执文件);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct 回执 {
    对端: DeviceId,
    请求: String,
    名称: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    运行组合: Option<Codex运行组合>,
    会话: Option<String>,
}

pub(crate) enum 创建预留 {
    已预留,
    未知,
    冲突,
    容量已满,
    已完成(String),
}

impl 创建回执库 {
    pub(crate) fn 打开(目录: &Path, 范围: &[u8]) -> io::Result<Self> {
        Ok(Self(回执文件::打开(
            目录,
            "agent-creation",
            范围,
            存储字节上限,
        )?))
    }

    pub(crate) fn 预留(
        &self,
        对端: DeviceId,
        请求: &str,
        名称: &str,
        运行组合: Option<&Codex运行组合>,
    ) -> io::Result<创建预留> {
        let (_锁, mut 记录) = self.0.加锁读取::<回执>()?;
        if let Some(已有) = 记录.iter().find(|项| 项.对端 == 对端 && 项.请求 == 请求)
        {
            return Ok(if 已有.名称 != 名称 || 已有.运行组合.as_ref() != 运行组合 {
                创建预留::冲突
            } else if let Some(会话) = &已有.会话 {
                创建预留::已完成(会话.clone())
            } else {
                创建预留::未知
            });
        }
        if 记录.len() == 回执上限 {
            return Ok(创建预留::容量已满);
        }
        记录.push(回执 {
            对端,
            请求: 请求.into(),
            名称: 名称.into(),
            运行组合: 运行组合.cloned(),
            会话: None,
        });
        self.0.保存(&记录)?;
        Ok(创建预留::已预留)
    }

    pub(crate) fn 完成(&self, 对端: DeviceId, 请求: &str, 会话: &str) -> io::Result<()> {
        let (_锁, mut 记录) = self.0.加锁读取::<回执>()?;
        let 选中 = 记录
            .iter_mut()
            .find(|项| 项.对端 == 对端 && 项.请求 == 请求 && 项.会话.is_none())
            .ok_or(io::ErrorKind::InvalidData)?;
        选中.会话 = Some(会话.into());
        self.0.保存(&记录)
    }

    pub(crate) fn 包含会话(&self, 对端: DeviceId, 会话: &str) -> io::Result<bool> {
        let (_锁, 记录) = self.0.加锁读取::<回执>()?;
        Ok(记录
            .iter()
            .any(|项| 项.对端 == 对端 && 项.会话.as_deref() == Some(会话)))
    }

    pub(crate) fn 对端已建会话(&self, 对端: DeviceId) -> io::Result<Vec<String>> {
        let (_锁, 记录) = self.0.加锁读取::<回执>()?;
        Ok(记录
            .into_iter()
            .filter(|项| 项.对端 == 对端)
            .filter_map(|项| 项.会话)
            .collect())
    }

    pub(crate) fn 包含指定会话(
        &self,
        对端: DeviceId,
        会话: &str,
        运行组合: &Codex运行组合,
    ) -> io::Result<bool> {
        let (_锁, 记录) = self.0.加锁读取::<回执>()?;
        Ok(记录.iter().any(|项| {
            项.对端 == 对端
                && 项.会话.as_deref() == Some(会话)
                && 项.运行组合.as_ref() == Some(运行组合)
        }))
    }
}

impl 回执文件 {
    pub(crate) fn 打开(
        目录: &Path,
        类型: &'static str,
        范围: &[u8],
        字节上限: u64,
    ) -> io::Result<Self> {
        let 目录 = 目录.canonicalize()?;
        if !目录.is_dir() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let 前缀 = format!("{类型}-{:x}", Sha256::digest(范围));
        Ok(Self {
            文件: 目录.join(format!("{前缀}.json")),
            锁: 目录.join(format!("{前缀}.lock")),
            目录,
            字节上限,
        })
    }

    pub(crate) fn 加锁读取<T: DeserializeOwned>(&self) -> io::Result<(File, Vec<T>)> {
        let 文件 = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&self.锁)?;
        文件.lock()?;
        let 记录 = self.读取()?;
        Ok((文件, 记录))
    }

    fn 读取<T: DeserializeOwned>(&self) -> io::Result<Vec<T>> {
        let 文件 = match File::open(&self.文件) {
            Ok(文件) => 文件,
            Err(错误) if 错误.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(错误) => return Err(错误),
        };
        let mut 字节 = Vec::new();
        文件.take(self.字节上限 + 1).read_to_end(&mut 字节)?;
        if 字节.len() as u64 > self.字节上限 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let 记录: Vec<T> = serde_json::from_slice(&字节)?;
        if 记录.len() > 回执上限 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(记录)
    }

    pub(crate) fn 保存<T: Serialize>(&self, 记录: &[T]) -> io::Result<()> {
        let 内容 = serde_json::to_vec(记录)?;
        if 内容.len() as u64 > self.字节上限 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.原子写入(&self.文件, &内容)
    }

    pub(crate) fn 关联文件(&self, 标识: &[u8]) -> PathBuf {
        self.文件
            .with_extension(format!("{:x}.txt", Sha256::digest(标识)))
    }

    pub(crate) fn 原子写入(&self, 路径: &Path, 内容: &[u8]) -> io::Result<()> {
        let mut 随机 = [0; 16];
        getrandom::fill(&mut 随机).map_err(|_| io::Error::other("receipt staging unavailable"))?;
        let 临时 = self
            .目录
            .join(format!(".agent-creation-{}.tmp", Uuid::from_bytes(随机)));
        let mut 选项 = OpenOptions::new();
        选项.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            选项.mode(0o600);
        }
        let mut 文件 = 选项.open(&临时)?;
        let 写入 = 文件.write_all(内容).and_then(|()| 文件.sync_all());
        drop(文件);
        let 结果 = 写入.and_then(|()| fs::rename(&临时, 路径));
        if 结果.is_err() {
            let _ = fs::remove_file(&临时);
        }
        结果?;
        #[cfg(unix)]
        File::open(&self.目录)?.sync_all()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 并发预留与重启重放不重复创建() {
        let mut 随机 = [0; 16];
        getrandom::fill(&mut 随机).unwrap();
        let 根 = std::env::temp_dir().join(format!("twinny-creation-{}", Uuid::from_bytes(随机)));
        fs::create_dir(&根).unwrap();
        let 记录 = 创建回执库::打开(&根, b"test scoped receiver").unwrap();
        let 请求 = "019c0000-0000-7000-8000-000000000011";
        let 会话 = "019c0000-0000-7000-8000-000000000012";
        let 对端 = [11; 32];
        let 结果 = std::thread::scope(|scope| {
            let 并行库 = 创建回执库::打开(&根, b"test scoped receiver").unwrap();
            let 并行 = scope.spawn(move || 并行库.预留(对端, 请求, "测试会话", None).unwrap());
            let 本次 = 记录.预留(对端, 请求, "测试会话", None).unwrap();
            [本次, 并行.join().unwrap()]
        });
        assert_eq!(
            结果
                .iter()
                .filter(|项| matches!(项, 创建预留::已预留))
                .count(),
            1
        );
        assert_eq!(
            结果
                .iter()
                .filter(|项| matches!(项, 创建预留::未知))
                .count(),
            1
        );
        let 重启 = 创建回执库::打开(&根, b"test scoped receiver").unwrap();
        assert!(matches!(
            重启.预留(对端, 请求, "测试会话", None).unwrap(),
            创建预留::未知
        ));
        assert!(重启.对端已建会话(对端).unwrap().is_empty());
        assert!(matches!(
            重启.预留(对端, 请求, "不同名称", None).unwrap(),
            创建预留::冲突
        ));
        重启.完成(对端, 请求, 会话).unwrap();
        assert!(
            matches!(记录.预留(对端, 请求, "测试会话", None).unwrap(), 创建预留::已完成(id) if id == 会话)
        );
        let 约束 = Codex运行组合::新建("fixture", "qa-model", "xhigh").unwrap();
        assert!(matches!(
            重启.预留(对端, 请求, "测试会话", Some(&约束)).unwrap(),
            创建预留::冲突
        ));
        assert!(记录.包含会话(对端, 会话).unwrap());
        assert!(!记录.包含会话([12; 32], 会话).unwrap());
        assert_eq!(记录.对端已建会话(对端).unwrap(), [会话]);
        assert!(记录.对端已建会话([12; 32]).unwrap().is_empty());
        fs::remove_dir_all(根).unwrap();
    }
}
