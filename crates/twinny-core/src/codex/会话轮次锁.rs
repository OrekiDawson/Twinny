use std::{
    collections::HashMap,
    fs::{File, OpenOptions, TryLockError},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    time::SystemTime,
};

pub const 轮次日志文件: &str = "turn-journal.jsonl";

pub struct 会话轮次锁(File);

impl 会话轮次锁 {
    pub fn 历史版本(&self) -> io::Result<Option<String>> {
        let mut 文件 = &self.0;
        let 长度 = 文件.metadata()?.len();
        if 长度 != 16 {
            return Ok(None);
        }
        let mut 版本 = [0; 16];
        文件.seek(SeekFrom::Start(0))?;
        文件.read_exact(&mut 版本)?;
        Ok(Some(format!("{:032x}", u128::from_le_bytes(版本))))
    }

    pub fn 更新历史版本(&self) -> io::Result<()> {
        let mut 版本 = [0; 16];
        getrandom::fill(&mut 版本).map_err(|错误| io::Error::other(错误.to_string()))?;
        let mut 文件 = &self.0;
        文件.seek(SeekFrom::Start(0))?;
        文件.write_all(&版本)?;
        文件.sync_data()
    }
}

impl Drop for 会话轮次锁 {
    fn drop(&mut self) {
        // 显式解锁，避免 Unix 并发派生进程暂时继承的文件描述符延长持锁。
        let _ = self.0.unlock();
    }
}

pub fn 获取会话轮次锁(日志: &Path, 会话: &str) -> Result<会话轮次锁, TryLockError> {
    let 摘要 = 会话.bytes().fold(0xcbf29ce484222325u64, |散列, 字节| {
        (散列 ^ u64::from(字节)).wrapping_mul(0x100000001b3)
    });
    let 路径 = 日志.with_extension(format!("jsonl.turn-{摘要:016x}.lock"));
    let 文件 = 打开锁文件(&路径).map_err(TryLockError::Error)?;
    文件.try_lock()?;
    Ok(会话轮次锁(文件))
}

pub fn 获取轮次日志锁(日志: &Path, 等待: bool) -> Result<会话轮次锁, TryLockError> {
    let 文件 =
        打开锁文件(&日志.with_extension("jsonl.turn-journal.lock")).map_err(TryLockError::Error)?;
    if 等待 {
        文件.lock().map_err(TryLockError::Error)?;
    } else {
        文件.try_lock()?;
    }
    Ok(会话轮次锁(文件))
}

fn 打开锁文件(路径: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(路径)
}

#[derive(Default)]
pub struct 未确认轮次索引 {
    版本: Option<(same_file::Handle, u64, SystemTime)>,
    条目: HashMap<String, Option<String>>,
}

impl 未确认轮次索引 {
    // 调用方持有相同日志的锁。只在文件身份、大小或修改时间变化时重新读取。
    pub fn 读取(&mut self, 日志: &Path) -> io::Result<&HashMap<String, Option<String>>> {
        let mut 文件 = match File::open(日志) {
            Ok(文件) => 文件,
            Err(错误) if 错误.kind() == io::ErrorKind::NotFound => {
                *self = Self::default();
                return Ok(&self.条目);
            }
            Err(错误) => return Err(错误),
        };
        let 属性 = 文件.metadata()?;
        let 版本 = (
            same_file::Handle::from_file(文件.try_clone()?)?,
            属性.len(),
            属性.modified()?,
        );
        if self.版本.as_ref() != Some(&版本) {
            let mut 正文 = String::new();
            文件.read_to_string(&mut 正文)?;
            self.条目 = 解析未确认轮次(&正文)?;
            self.版本 = Some(版本);
        }
        Ok(&self.条目)
    }
}

pub fn 读取未确认轮次(日志: &Path) -> io::Result<HashMap<String, Option<String>>> {
    match std::fs::read_to_string(日志) {
        Ok(正文) => 解析未确认轮次(&正文),
        Err(错误) if 错误.kind() == io::ErrorKind::NotFound => Ok(HashMap::new()),
        Err(错误) => Err(错误),
    }
}

fn 解析未确认轮次(正文: &str) -> io::Result<HashMap<String, Option<String>>> {
    let mut 未确认 = HashMap::new();
    for 行 in 正文.lines() {
        let 条目: Vec<serde_json::Value> = serde_json::from_str(行)?;
        let [会话, 未知, 轮次 @ ..] = 条目.as_slice() else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        let 会话 = 会话.as_str().ok_or(io::ErrorKind::InvalidData)?;
        let 轮次 = match 轮次 {
            [] | [serde_json::Value::Null] => None,
            [serde_json::Value::String(值)] if !值.is_empty() => Some(值.clone()),
            _ => return Err(io::ErrorKind::InvalidData.into()),
        };
        if 未知.as_bool().ok_or(io::ErrorKind::InvalidData)? {
            未确认.insert(会话.to_owned(), 轮次);
        } else {
            未确认.remove(会话);
        }
    }
    Ok(未确认)
}
