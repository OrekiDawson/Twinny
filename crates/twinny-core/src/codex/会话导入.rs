use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use cap_std::{ambient_authority, fs::Dir};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const 导入概要文件: &str = "导入会话.json";
const 暂存概要文件: &str = ".导入会话.json.tmp";
const 导入项目文件: &str = "导入项目.json";
const 目标数据库: &str = "goals_1.sqlite";
const 目标日志: &str = "goals_1.sqlite-wal";

#[derive(Clone, Debug)]
pub struct 导入记录 {
    pub created_at: u64,
    pub sessions: usize,
    pub projects: Vec<PathBuf>,
}

#[derive(Deserialize, Serialize)]
pub struct 导入概要 {
    pub created_at: u64,
    pub sessions: usize,
}

pub fn 读取导入概要(配置域: &Path) -> io::Result<Option<导入概要>> {
    读取导入文件(配置域, 导入概要文件)
}

pub fn 读取导入项目(配置域: &Path) -> io::Result<Option<Vec<PathBuf>>> {
    读取导入文件(配置域, 导入项目文件)
}

fn 读取导入文件<T: serde::de::DeserializeOwned>(
    配置域: &Path,
    名称: &str,
) -> io::Result<Option<T>> {
    match fs::File::open(配置域.join(名称)) {
        Ok(文件) => serde_json::from_reader(BufReader::new(文件))
            .map(Some)
            .map_err(io::Error::other),
        Err(错误) if 错误.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(错误) => Err(错误),
    }
}

pub struct 会话导入暂存 {
    配置域根: PathBuf,
    配置域: PathBuf,
    名称: String,
    编号: Vec<Uuid>,
    已发布: bool,
    pub 记录: 导入记录,
}

impl 会话导入暂存 {
    pub fn 引擎目录(&self) -> PathBuf {
        self.配置域.join("codex")
    }

    pub fn 会话编号(&self) -> &[Uuid] {
        &self.编号
    }

    pub fn 发布(mut self) -> io::Result<(String, 导入记录)> {
        // 引擎索引使用绝对路径。从一开始就在最终目录核验，仅发布可见性标记。
        renamest::rename_exclusive(
            self.配置域.join(暂存概要文件),
            self.配置域.join(导入概要文件),
        )?;
        self.已发布 = true;
        Ok((self.名称.clone(), self.记录.clone()))
    }
}

impl Drop for 会话导入暂存 {
    fn drop(&mut self) {
        // 发布前失败时，只回收本次创建的配置域。
        if !self.已发布
            && let Ok(根) = Dir::open_ambient_dir(&self.配置域根, ambient_authority())
            && let Some(名称) = self.配置域.file_name()
        {
            let _ = 根.remove_dir_all(名称);
        }
    }
}

pub fn 暂存会话导入(来源: &Path, 配置域根: &Path) -> io::Result<会话导入暂存> {
    let 来源 = 来源.canonicalize()?;
    let 配置域根 = 配置域根.canonicalize()?;
    if 来源.starts_with(&配置域根) || 配置域根.starts_with(&来源) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "配置域重叠"));
    }
    let 来源 = Dir::open_ambient_dir(来源, ambient_authority())?;
    let 清单 = 核对来源文件(&来源)?;
    let 编号: Vec<_> = 清单.values().filter_map(|编号| *编号).collect();
    let 会话数 = 编号.len();
    if 会话数 == 0 {
        return Err(io::Error::new(io::ErrorKind::NotFound, "缺少原生会话记录"));
    }

    let mut 随机 = [0; 16];
    getrandom::fill(&mut 随机).map_err(|错误| io::Error::other(错误.to_string()))?;
    let 随机 = Uuid::from_bytes(随机).simple().to_string();
    let 名称 = format!("import-{}", &随机[..20]);
    let 配置域 = 配置域根.join(&名称);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&配置域)?;
    }
    #[cfg(not(unix))]
    fs::create_dir(&配置域)?;
    let mut 导入 = 会话导入暂存 {
        配置域根,
        配置域,
        名称,
        编号,
        已发布: false,
        记录: 导入记录 {
            created_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            sessions: 会话数,
            projects: Vec::new(),
        },
    };
    let 引擎目录 = 导入.引擎目录();
    fs::create_dir(&引擎目录)?;
    let mut 摘要 = BTreeMap::new();
    let mut 项目 = BTreeSet::new();
    for (路径, 编号) in &清单 {
        let 目标 = 引擎目录.join(路径);
        fs::create_dir_all(目标.parent().expect("导入文件须位于引擎目录内"))?;
        let mut 源文件 = 读取普通文件(&来源, 路径)?;
        let mut 目标文件 = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&目标)?;
        摘要.insert(路径, 传输并摘要(&mut 源文件, &mut 目标文件)?);
        目标文件.sync_all()?;
        if let Some(编号) = 编号
            && let Some(目录) = 会话项目目录(&目标, *编号)?
        {
            项目.insert(目录);
        }
    }
    // 目录选择要求源客户端已退出。二次核对也拒绝复制期间发生的变化。
    if 清单 != 核对来源文件(&来源)? {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "源会话清单已变化",
        ));
    }
    for (路径, 已复制摘要) in 摘要 {
        let mut 源文件 = 读取普通文件(&来源, 路径)?;
        if 已复制摘要 != 传输并摘要(&mut 源文件, &mut io::sink())? {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "源会话内容已变化",
            ));
        }
    }
    导入.记录.projects = 项目.into_iter().collect();
    写入导入文件(
        &导入.配置域.join(暂存概要文件),
        &导入概要 {
            created_at: 导入.记录.created_at,
            sessions: 导入.记录.sessions,
        },
    )?;
    写入导入文件(&导入.配置域.join(导入项目文件), &导入.记录.projects)?;
    Ok(导入)
}

fn 写入导入文件(路径: &Path, 值: &impl Serialize) -> io::Result<()> {
    let mut 文件 = fs::File::create(路径)?;
    serde_json::to_writer(&mut 文件, 值).map_err(io::Error::other)?;
    文件.sync_all()
}

fn 核对来源文件(来源: &Dir) -> io::Result<BTreeMap<PathBuf, Option<Uuid>>> {
    let mut 清单 = BTreeMap::new();
    let mut 编号 = BTreeSet::new();
    for (根, 分层) in [("sessions", 3), ("archived_sessions", 0)] {
        let 路径 = Path::new(根);
        if 检查存在(来源, 路径, true)? {
            收集会话文件(来源, 路径, 分层, &mut 清单, &mut 编号)?;
        }
    }
    for 项 in 来源.entries()? {
        let 名称 = 项?.file_name();
        if let Some(名称) = 名称.to_str()
            && 名称.starts_with("goals_")
            && 名称.ends_with(".sqlite")
            && 名称 != 目标数据库
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "不支持的目标数据库版本",
            ));
        }
    }
    let 有目标 = 检查存在(来源, Path::new(目标数据库), false)?;
    let 有日志 = 检查存在(来源, Path::new(目标日志), false)?;
    if 有日志 && !有目标 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "缺少目标数据库主体",
        ));
    }
    if 有目标 {
        清单.insert(目标数据库.into(), None);
    }
    if 有日志 {
        清单.insert(目标日志.into(), None);
    }
    let 索引 = Path::new("session_index.jsonl");
    if 检查存在(来源, 索引, false)? {
        清单.insert(索引.into(), None);
    }
    Ok(清单)
}

fn 检查存在(来源: &Dir, 路径: &Path, 目录: bool) -> io::Result<bool> {
    match 来源.symlink_metadata(路径) {
        Ok(属性)
            if if 目录 {
                属性.is_dir()
            } else {
                属性.is_file()
            } =>
        {
            Ok(true)
        }
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "导入路径类型不符",
        )),
        Err(错误) if 错误.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(错误) => Err(错误),
    }
}

fn 收集会话文件(
    来源: &Dir,
    目录: &Path,
    剩余层级: usize,
    清单: &mut BTreeMap<PathBuf, Option<Uuid>>,
    编号: &mut BTreeSet<Uuid>,
) -> io::Result<()> {
    for 项 in 来源.read_dir(目录)? {
        let 项 = 项?;
        let 路径 = 目录.join(项.file_name());
        let 类型 = 项.file_type()?;
        if 类型.is_dir() && 剩余层级 > 0 {
            收集会话文件(来源, &路径, 剩余层级 - 1, 清单, 编号)?;
        } else if let Some(名称) = 路径.file_name().and_then(|值| 值.to_str())
            && let Some(名称) = 名称
                .strip_prefix("rollout-")
                .and_then(|值| 值.strip_suffix(".jsonl"))
        {
            let 标识 = 名称
                .get(名称.len().saturating_sub(36)..)
                .and_then(|结尾| Uuid::parse_str(结尾).ok());
            let Some(标识) = 标识.filter(|标识| 类型.is_file() && 编号.insert(*标识))
            else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "会话记录类型或编号冲突",
                ));
            };
            清单.insert(路径, Some(标识));
        } else if 类型.is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "会话目录含重定向",
            ));
        }
    }
    Ok(())
}

fn 读取普通文件(来源: &Dir, 路径: &Path) -> io::Result<cap_std::fs::File> {
    if !检查存在(来源, 路径, false)? {
        return Err(io::ErrorKind::NotFound.into());
    }
    let mut 选项 = cap_std::fs::OpenOptions::new();
    选项.read(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        选项.custom_flags(nix::libc::O_NONBLOCK | nix::libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use cap_std::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        选项.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let 文件 = 来源.open_with(路径, &选项)?;
    if !文件.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(文件)
}

fn 传输并摘要(来源: &mut impl Read, 目标: &mut impl Write) -> io::Result<[u8; 32]> {
    let mut 摘要 = Sha256::new();
    let mut 缓冲 = [0; 65536];
    loop {
        let 长度 = 来源.read(&mut 缓冲)?;
        if 长度 == 0 {
            return Ok(摘要.finalize().into());
        }
        摘要.update(&缓冲[..长度]);
        目标.write_all(&缓冲[..长度])?;
    }
}

fn 会话项目目录(路径: &Path, 编号: Uuid) -> io::Result<Option<PathBuf>> {
    // 仅解析官方会话的首条元数据。后续记录保持原样，包括消息及工具历史。
    let mut 首行 = String::new();
    BufReader::new(fs::File::open(路径)?)
        .take(4 * 1024 * 1024)
        .read_line(&mut 首行)?;
    let 数据: serde_json::Value = serde_json::from_str(&首行).map_err(io::Error::other)?;
    let 元数据 = &数据["payload"];
    if 数据["type"] != "session_meta"
        || 元数据["id"]
            .as_str()
            .and_then(|值| Uuid::parse_str(值).ok())
            != Some(编号)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "会话头与文件编号不符",
        ));
    }
    let 路径 = 元数据["cwd"]
        .as_str()
        .map(PathBuf::from)
        .filter(|路径| 路径.is_absolute());
    #[cfg(windows)]
    let 路径 = 路径.filter(|路径| {
        use std::path::{Component, Prefix};
        matches!(路径.components().next(), Some(Component::Prefix(前缀))
            if matches!(前缀.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    });
    Ok(路径)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn 原编号目标和项目进入新配置域且凭据留在源目录() {
        let mut 随机 = [0; 16];
        getrandom::fill(&mut 随机).unwrap();
        let 临时 = std::env::temp_dir();
        let 名称 = format!("twinny-import-{}", Uuid::from_bytes(随机));
        let 根 = 临时.join(&名称);
        let 来源 = 根.join("codex-source");
        let 目标 = 根.join("profiles");
        let 项目 = 根.join("项目");
        let 编号 = Uuid::parse_str("019d1111-9689-7cfa-8123-bcb999380000").unwrap();
        let 相对路径 = PathBuf::from(format!(
            "sessions/2026/12/11/rollout-2026-12-11T19-00-00-{编号}.jsonl"
        ));
        let 源会话 = 来源.join(&相对路径);
        fs::create_dir_all(源会话.parent().unwrap()).unwrap();
        fs::create_dir(&目标).unwrap();
        let 会话 = format!(
            "{}\n{}\n",
            json!({"type":"session_meta","payload":{"id":编号.to_string(),"cwd":项目}}),
            json!({"type":"response_item","payload":{"type":"message","content":[]}})
        );
        fs::write(&源会话, &会话).unwrap();
        fs::write(来源.join(目标数据库), b"goal-db").unwrap();
        fs::write(来源.join(目标日志), b"goal-wal").unwrap();
        fs::write(来源.join("auth.json"), b"still here").unwrap();
        fs::write(来源.join("config.toml"), b"still here").unwrap();
        let 暂存 = 暂存会话导入(&来源, &目标).unwrap();
        assert_eq!(暂存.会话编号(), [编号]);
        assert!(
            读取导入概要(暂存.引擎目录().parent().unwrap())
                .unwrap()
                .is_none()
        );
        let (配置域, 记录) = 暂存.发布().unwrap();
        let 配置域 = 目标.join(配置域);
        let 引擎目录 = 配置域.join("codex");
        assert_eq!(记录.sessions, 1);
        assert_eq!(记录.projects, [项目]);
        assert_eq!(fs::read_to_string(引擎目录.join(相对路径)).unwrap(), 会话);
        assert_eq!(fs::read(引擎目录.join(目标日志)).unwrap(), b"goal-wal");
        assert!(!引擎目录.join("auth.json").exists());
        assert!(!引擎目录.join("config.toml").exists());
        assert_eq!(fs::read_to_string(源会话).unwrap(), 会话);
        assert_eq!(fs::read(来源.join("auth.json")).unwrap(), b"still here");
        assert_eq!(读取导入概要(&配置域).unwrap().unwrap().sessions, 1);

        let 归档 = 来源.join("archived_sessions");
        fs::create_dir(&归档).unwrap();
        fs::write(
            归档.join(format!("rollout-2026-12-11T19-00-00-{编号}.jsonl")),
            &会话,
        )
        .unwrap();
        assert!(
            matches!(暂存会话导入(&来源, &目标), Err(错误) if 错误.kind() == io::ErrorKind::InvalidData)
        );
        Dir::open_ambient_dir(临时, ambient_authority())
            .unwrap()
            .remove_dir_all(&名称)
            .unwrap();
    }
}
