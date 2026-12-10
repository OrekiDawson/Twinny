use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 将用户选定且已审核的普通文件包导入显式配置域。
/// 目录完整复制后原子提交，出现同名技能时保留现有版本。
pub fn 导入技能(来源: &Path, 配置域: &Path) -> io::Result<PathBuf> {
    let 名称 = 来源
        .file_name()
        .and_then(|名字| 名字.to_str())
        .filter(|名字| 合法技能名称(名字))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "技能目录名称不符合规范"))?;
    let 来源元数据 = fs::symlink_metadata(来源)?;
    let 清单 = fs::symlink_metadata(来源.join("SKILL.md"))?;
    if !来源元数据.is_dir()
        || 链接或重解析点(&来源元数据)
        || !清单.is_file()
        || 链接或重解析点(&清单)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "需要包含 SKILL.md 的普通目录",
        ));
    }
    let 来源 = 来源.canonicalize()?;
    let 配置域 = 配置域.canonicalize()?;
    if !配置域.is_dir() || 配置域.starts_with(&来源) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "目标配置目录无效",
        ));
    }
    let 技能根 = 配置域.join("skills");
    match fs::create_dir(&技能根) {
        Ok(()) => {}
        Err(错误) if 错误.kind() == io::ErrorKind::AlreadyExists => {}
        Err(错误) => return Err(错误),
    }
    let 根元数据 = fs::symlink_metadata(&技能根)?;
    if !根元数据.is_dir() || 链接或重解析点(&根元数据) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "目标技能目录必须是普通目录",
        ));
    }
    let 目标 = 技能根.join(名称);
    let 标记 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let 暂存 = 配置域.join(format!(".twinny-skill-{}-{标记}", std::process::id()));
    fs::create_dir(&暂存)?;
    let 结果 = 复制目录(&来源, &暂存).and_then(|()| renamest::rename_exclusive(&暂存, &目标));
    if 结果.is_err() {
        let _ = fs::remove_dir_all(&暂存);
    }
    结果.map(|()| 目标)
}

fn 合法技能名称(名称: &str) -> bool {
    !名称.is_empty()
        && 名称.len() <= 64
        && !名称.starts_with('-')
        && !名称.ends_with('-')
        && !名称.contains("--")
        && 名称
            .bytes()
            .all(|字符| 字符.is_ascii_lowercase() || 字符.is_ascii_digit() || 字符 == b'-')
}

fn 链接或重解析点(元数据: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const 重解析点: u32 = 0x400;
        return 元数据.file_attributes() & 重解析点 != 0;
    }
    #[cfg(not(windows))]
    元数据.file_type().is_symlink()
}

fn 复制目录(来源: &Path, 目标: &Path) -> io::Result<()> {
    for 条目 in fs::read_dir(来源)? {
        let 条目 = 条目?;
        let 名称 = 条目.file_name();
        let 源路径 = 条目.path();
        let 目标路径 = 目标.join(&名称);
        let 元数据 = fs::symlink_metadata(&源路径)?;
        let 文件名 = 名称.to_string_lossy().to_ascii_lowercase();
        if 链接或重解析点(&元数据)
            || 文件名 == ".git"
            || 文件名 == "auth.json"
            || 文件名 == ".env"
            || 文件名.starts_with(".env.")
            || matches!(
                源路径
                    .extension()
                    .and_then(|扩展| 扩展.to_str())
                    .map(str::to_ascii_lowercase)
                    .as_deref(),
                Some("key" | "pem" | "pfx" | "p12")
            )
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "包内存在本地链接或不宜迁移的文件",
            ));
        }
        if 元数据.is_dir() {
            fs::create_dir(&目标路径)?;
            复制目录(&源路径, &目标路径)?;
        } else if 元数据.is_file() {
            fs::copy(&源路径, &目标路径)?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "技能只允许包含普通文件和目录",
            ));
        }
    }
    Ok(())
}
