use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

use crate::personal_workspace::{个人助理目录, 核验工作目录};

pub fn 默认项目根目录() -> io::Result<PathBuf> {
    系统文档目录()
        .filter(|目录| 目录.is_absolute())
        .map(|目录| 目录.join("Twinny"))
        .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "系统 Documents 目录不可用"))
}

#[cfg(not(target_os = "macos"))]
fn 系统文档目录() -> Option<PathBuf> {
    dirs::document_dir()
}

#[cfg(target_os = "macos")]
fn 系统文档目录() -> Option<PathBuf> {
    use objc2_foundation::{
        NSSearchPathDirectory, NSSearchPathDomainMask, NSSearchPathForDirectoriesInDomains,
    };
    let 路径 = NSSearchPathForDirectoriesInDomains(
        NSSearchPathDirectory::DocumentDirectory,
        NSSearchPathDomainMask::UserDomainMask,
        true,
    )
    .firstObject()?;
    Some(PathBuf::from(路径.to_string()))
}

pub(crate) fn 待建绝对路径(路径: &Path) -> io::Result<PathBuf> {
    if !路径.is_absolute() {
        return Err(io::Error::new(ErrorKind::InvalidInput, "目录须为绝对路径"));
    }
    let mut 祖先 = 路径;
    let mut 缺失 = Vec::new();
    loop {
        match 祖先.canonicalize() {
            Ok(mut 已解析) => {
                for 片段 in 缺失.into_iter().rev() {
                    已解析.push(片段);
                }
                return Ok(已解析);
            }
            Err(错误) if 错误.kind() == ErrorKind::NotFound => {
                // 已存在的祖先由文件系统解析，包括符号链接及 ..。只有普通
                // 名称可作为尚未创建的尾部片段。
                match 祖先.components().next_back() {
                    Some(Component::Normal(名称)) => 缺失.push(名称),
                    _ => return Err(错误),
                }
                祖先 = 祖先.parent().expect("绝对路径的子项有父目录");
            }
            Err(错误) => return Err(错误),
        }
    }
}

fn 位于(路径: &Path, 根: &Path) -> bool {
    if 路径.starts_with(根) {
        return true;
    }
    if 路径.components().count() < 根.components().count() {
        return false;
    }
    // 尚未创建的保留路径没有文件标识。Windows 与 macOS 预留其
    // 大小写等价拼写，以免先创建项目后发生目录重用。
    #[cfg(any(windows, target_os = "macos"))]
    {
        let mut 分段 = 路径.components();
        let mut 子路径 = PathBuf::new();
        let mut 父路径 = PathBuf::new();
        根.components().all(|父| {
            分段.next().is_some_and(|子| {
                let (子, 父) = (子.as_os_str(), 父.as_os_str());
                子路径.push(子);
                父路径.push(父);
                if 子 == 父 {
                    return true;
                }
                if let Ok(相同) = same_file::is_same_file(&子路径, &父路径) {
                    return 相同;
                }
                match (子.to_str(), 父.to_str()) {
                    (Some(子), Some(父)) => 名称比较形式(子) == 名称比较形式(父),
                    _ => 子.eq_ignore_ascii_case(父),
                }
            })
        })
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        false
    }
}

#[cfg(windows)]
fn 名称比较形式(名称: &str) -> String {
    名称.to_uppercase()
}

#[cfg(target_os = "macos")]
fn 名称比较形式(名称: &str) -> String {
    objc2_foundation::NSString::from_str(名称)
        .precomposedStringWithCanonicalMapping()
        .to_string()
        .to_lowercase()
}

fn 排除个人助理目录(路径: &Path, 助理: &Path) -> io::Result<()> {
    if 位于(路径, 助理) {
        Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "项目不能位于个人助理目录",
        ))
    } else {
        Ok(())
    }
}

fn 项目与助理重叠(项目: &Path, 助理: &Path) -> bool {
    位于(项目, 助理) || 位于(助理, 项目)
}

pub fn 核验现有项目目录(目录: &Path) -> io::Result<PathBuf> {
    核验项目与助理隔离(目录, &个人助理目录::从环境解析()?.工作目录)
}

pub fn 核验项目与助理隔离(目录: &Path, 助理: &Path) -> io::Result<PathBuf> {
    let 助理 = 待建绝对路径(助理)?;
    let 目录 = 核验工作目录(目录)?;
    if 项目与助理重叠(&目录, &助理) {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "项目与个人助理目录重叠",
        ));
    }
    Ok(目录)
}

fn 核验项目名(名称: &str) -> io::Result<()> {
    let 设备名 = 名称
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let 保留设备 = matches!(设备名.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|前缀| {
            设备名.strip_prefix(前缀).is_some_and(|编号| {
                matches!(
                    编号,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        });
    if 名称.is_empty()
        || 名称.len() > 180
        || 名称.trim() != 名称
        || 名称.ends_with('.')
        || 名称
            .chars()
            .any(|字| 字.is_control() || "/\\:*?\"<>|".contains(字))
        || 保留设备
    {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "项目名不是有效目录名",
        ));
    }
    Ok(())
}

pub fn 核验项目根目录(根: &Path) -> io::Result<PathBuf> {
    核验项目根与助理隔离(根, &个人助理目录::从环境解析()?.工作目录)
}

pub fn 核验项目根与助理隔离(根: &Path, 助理: &Path) -> io::Result<PathBuf> {
    let 助理 = 待建绝对路径(助理)?;
    let 根 = 核验工作目录(根)?;
    排除个人助理目录(&根, &助理)?;
    Ok(根)
}

pub fn 分配项目目录(
    项目根: Option<&Path>, 项目名: Option<&str>
) -> io::Result<PathBuf> {
    let 助理 = 个人助理目录::从环境解析()?.工作目录;
    分配独立项目目录(项目根, 项目名, &助理)
}

pub fn 分配独立项目目录(
    项目根: Option<&Path>,
    项目名: Option<&str>,
    助理: &Path,
) -> io::Result<PathBuf> {
    let 默认根;
    let 根 = match 项目根 {
        Some(根) => 根,
        None => {
            默认根 = 默认项目根目录()?;
            核验工作目录(默认根.parent().expect("Twinny 子目录有父目录"))?;
            &默认根
        }
    };
    在根目录分配(根, 项目名, 助理)
}

fn 在根目录分配(根: &Path, 项目名: Option<&str>, 助理: &Path) -> io::Result<PathBuf> {
    if let Some(名称) = 项目名 {
        核验项目名(名称)?;
    }
    let 助理 = 待建绝对路径(助理)?;
    let 根 = 待建绝对路径(根)?;
    排除个人助理目录(&根, &助理)?;
    if let Some(名称) = 项目名
        && 项目与助理重叠(&根.join(名称), &助理)
    {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "项目与个人助理目录重叠",
        ));
    }
    fs::create_dir_all(&根)?;
    let 根 = 核验工作目录(&根)?;
    排除个人助理目录(&根, &助理)?;
    if let Some(名称) = 项目名 {
        let 目录 = 根.join(名称);
        if 项目与助理重叠(&目录, &助理) {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "项目与个人助理目录重叠",
            ));
        }
        fs::create_dir(&目录)?;
        return Ok(目录);
    }
    for 序号 in 1..=10_000 {
        let 名称 = if 序号 == 1 {
            "Project".to_owned()
        } else {
            format!("Project-{序号}")
        };
        let 目录 = 根.join(名称);
        if 项目与助理重叠(&目录, &助理) {
            continue;
        }
        match fs::create_dir(&目录) {
            Ok(()) => return Ok(目录),
            Err(错误) if 错误.kind() == ErrorKind::AlreadyExists => continue,
            Err(错误) => return Err(错误),
        }
    }
    Err(io::Error::new(
        ErrorKind::AlreadyExists,
        "找不到可用的新项目目录",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(any(windows, target_os = "macos"))]
    fn 已存在的目录以实际身份区分大小写变体() {
        let 根 = std::env::temp_dir().join(format!("twinny-project-case-{}", std::process::id()));
        let 助理 = 根.join("Assistant");
        let 项目 = 根.join("assistant");
        fs::create_dir_all(&助理).unwrap();
        match fs::create_dir(&项目) {
            Ok(()) => assert!(!项目与助理重叠(&项目, &助理)),
            Err(错误) if 错误.kind() == ErrorKind::AlreadyExists => {
                assert!(项目与助理重叠(&项目, &助理));
            }
            Err(错误) => panic!("无法测试项目目录：{错误}"),
        }
        fs::remove_dir_all(根).unwrap();
    }

    #[test]
    #[ignore = "需提供系统独立解析的 Documents 路径"]
    fn 默认项目根与系统文档目录一致() {
        let 系统路径 =
            std::env::var_os("TWINNY_TEST_SYSTEM_DOCUMENTS").expect("需提供 Documents 验收路径");
        assert_eq!(
            默认项目根目录().unwrap(),
            PathBuf::from(系统路径).join("Twinny")
        );
    }

    #[test]
    fn 并发分配不共享目录或覆盖原有文件() {
        let 根 = std::env::temp_dir().join(format!(
            "twinny-projects-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let 助理 = 根.join("Assistant");
        let 现有 = 根.join("Project");
        fs::create_dir_all(&现有).unwrap();
        fs::write(现有.join("保留.txt"), "keep").unwrap();
        std::thread::scope(|域| {
            let 甲 = 域.spawn(|| 在根目录分配(&根, None, &助理).unwrap());
            let 乙 = 域.spawn(|| 在根目录分配(&根, None, &助理).unwrap());
            let 甲 = 甲.join().unwrap();
            let 乙 = 乙.join().unwrap();
            assert_ne!(甲, 乙);
            assert!(!甲.join(".git").exists());
        });
        assert_eq!(fs::read_to_string(现有.join("保留.txt")).unwrap(), "keep");
        assert_eq!(
            在根目录分配(&根, Some("Project"), &助理)
                .unwrap_err()
                .kind(),
            ErrorKind::AlreadyExists
        );
        assert_eq!(
            在根目录分配(&根, Some("Assistant"), &助理)
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );
        #[cfg(any(windows, target_os = "macos"))]
        assert_eq!(
            在根目录分配(&根, Some("assistant"), &助理)
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );
        let 带上级 = 现有.join("..").join("Assistant");
        assert_eq!(待建绝对路径(&带上级).unwrap(), 待建绝对路径(&助理).unwrap());
        assert!(在根目录分配(&根, Some("Elsewhere"), &带上级).is_ok());
        assert_eq!(
            在根目录分配(&助理, None, &助理).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            在根目录分配(&根, Some("../escaped"), &助理)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        assert!(!助理.exists());
        fs::remove_dir_all(&根).unwrap();
    }
}
