use cap_std::ambient_authority;
use cap_std::fs::Dir;
use std::io::{self, BufRead, Read, Write};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum 附件读取错误 {
    #[error("attachment is outside allowed roots")]
    不在授权范围,
    #[error(transparent)]
    读取(#[from] io::Error),
}

pub fn 飞书附件类型(文件: &Path) -> (Option<&'static str>, &'static str) {
    let 扩展名 = 文件
        .extension()
        .and_then(|值| 值.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match 扩展名.as_str() {
        "jpg" | "jpeg" => (Some("image/jpeg"), "stream"),
        "png" => (Some("image/png"), "stream"),
        "gif" => (Some("image/gif"), "stream"),
        "webp" => (Some("image/webp"), "stream"),
        "bmp" => (Some("image/bmp"), "stream"),
        "mp4" => (Some("video/mp4"), "mp4"),
        "pdf" => (Some("application/pdf"), "pdf"),
        "txt" => (Some("text/plain"), "stream"),
        "opus" => (None, "opus"),
        "doc" | "docx" => (None, "doc"),
        "xls" | "xlsx" => (None, "xls"),
        "ppt" | "pptx" => (None, "ppt"),
        _ => (None, "stream"),
    }
}

struct 已打开根 {
    路径: PathBuf,
    目录: Dir,
}

impl 已打开根 {
    fn 核对路径(&self) -> Result<(), 附件读取错误> {
        let 当前根 = same_file::Handle::from_path(&self.路径)?;
        let 已授权根 = same_file::Handle::from_file(self.目录.try_clone()?.into_std_file())?;
        if 当前根 != 已授权根 {
            return Err(附件读取错误::不在授权范围);
        }
        Ok(())
    }

    fn 读取(&self, 文件: &Path, 上限: usize) -> Result<Option<Vec<u8>>, 附件读取错误> {
        let Some(相对) = 授权相对路径(&self.路径, 文件) else {
            return Ok(None);
        };
        self.核对路径()?;
        Ok(Some(读取句柄相对文件(&self.目录, 相对, 上限)?))
    }

    fn 打开生成目录(&self) -> io::Result<已打开根> {
        let 已授权根 = self.目录.try_clone()?.into_std_file();
        let 目录 = cap_primitives::fs::open_dir_nofollow(&已授权根, Path::new("generated_images"))?;
        Ok(已打开根 {
            路径: self.路径.join("generated_images"),
            目录: Dir::from_std_file(目录),
        })
    }
}

pub struct 附件授权 {
    工作区: 已打开根,
    配置域: Option<已打开根>,
    生成目录: Option<已打开根>,
}

impl 附件授权 {
    pub fn 打开(工作区: &Path, 配置域: Option<&Path>) -> io::Result<Self> {
        let 工作区 = 已打开根 {
            路径: 工作区.to_owned(),
            目录: 打开授权根(工作区)?,
        };
        let 配置域 = 配置域.and_then(|路径| {
            打开授权根(路径).ok().map(|目录| 已打开根 {
                路径: 路径.to_owned(),
                目录,
            })
        });
        let 生成目录 = match 配置域.as_ref().map(已打开根::打开生成目录) {
            Some(Ok(目录)) => Some(目录),
            Some(Err(错误)) if 错误.kind() != io::ErrorKind::NotFound => return Err(错误),
            _ => None,
        };
        Ok(Self {
            工作区,
            配置域,
            生成目录,
        })
    }

    pub fn 读取(
        &mut self,
        文件: &Path,
        允许生成目录: bool,
        上限: usize,
    ) -> Result<Vec<u8>, 附件读取错误> {
        if let Some(内容) = self.工作区.读取(文件, 上限)? {
            return Ok(内容);
        }
        if 允许生成目录
            && let Some(配置域) = &self.配置域
            && 授权相对路径(&配置域.路径.join("generated_images"), 文件).is_some()
        {
            配置域.核对路径()?;
            let 生成目录 = if let Some(目录) = &self.生成目录 {
                目录
            } else {
                self.生成目录.insert(配置域.打开生成目录()?)
            };
            if let Some(内容) = 生成目录.读取(文件, 上限)? {
                return Ok(内容);
            }
        }
        Err(附件读取错误::不在授权范围)
    }
}

fn 打开授权根(目录: &Path) -> io::Result<Dir> {
    if !目录.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid attachment root",
        ));
    }
    Dir::open_ambient_dir(目录, ambient_authority())
}

pub fn 读取附件(
    工作区: &Path,
    文件: &Path,
    配置域: Option<&Path>,
    上限: usize,
) -> Result<Vec<u8>, 附件读取错误> {
    附件授权::打开(工作区, 配置域)?.读取(文件, 配置域.is_some(), 上限)
}

/// 将目录句柄绑定到调用进程的标准流。调用方关闭输入后即释放授权。
pub fn 授权附件会话(
    工作区: &Path,
    配置域: Option<&Path>,
    mut 输入: impl BufRead,
    mut 输出: impl Write,
) -> io::Result<()> {
    let mut 授权 = 附件授权::打开(工作区, 配置域)?;
    写出附件响应(&mut 输出, serde_json::json!({"ready":true}), &[])?;
    输出.flush()?;
    loop {
        let mut 请求 = Vec::new();
        let 长度 = (&mut 输入).take(64 * 1024).read_until(b'\n', &mut 请求)?;
        if 长度 == 0 {
            return Ok(());
        }
        let (文件, 允许生成目录): (PathBuf, bool) = serde_json::from_slice(&请求)?;
        if 请求.last() != Some(&b'\n') || !文件.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid attachment request",
            ));
        }
        match 授权.读取(&文件, 允许生成目录, 30 * 1024 * 1024) {
            Ok(内容) => {
                let (媒体类型, 文件类型) = 飞书附件类型(&文件);
                let 名称: String = 文件
                    .file_name()
                    .and_then(|名称| 名称.to_str())
                    .unwrap_or_default()
                    .chars()
                    .map(|字符| {
                        if 字符.is_ascii_control() {
                            '_'
                        } else {
                            字符
                        }
                    })
                    .collect();
                let 文件名 = match 名称.trim() {
                    "" | "." | ".." => "lark_file",
                    名称 => 名称,
                };
                写出附件响应(
                    &mut 输出,
                    serde_json::json!({"size": 内容.len(), "contentType": 媒体类型, "fileType": 文件类型, "fileName": 文件名}),
                    &内容,
                )?;
            }
            Err(错误) => {
                let 错误码 = match 错误 {
                    附件读取错误::不在授权范围 => "outside",
                    附件读取错误::读取(原因) if 原因.kind() == io::ErrorKind::NotFound => {
                        "missing"
                    }
                    _ => "read_failed",
                };
                写出附件响应(&mut 输出, serde_json::json!({"error": 错误码}), &[])?;
            }
        }
        输出.flush()?;
    }
}

fn 写出附件响应(
    输出: &mut impl Write,
    响应头: serde_json::Value,
    内容: &[u8],
) -> io::Result<()> {
    let 头 = serde_json::to_vec(&响应头)?;
    输出.write_all(&(头.len() as u32).to_le_bytes())?;
    输出.write_all(&头)?;
    输出.write_all(内容)
}

#[cfg(not(windows))]
fn 授权相对路径<'a>(根: &Path, 文件: &'a Path) -> Option<&'a Path> {
    文件.strip_prefix(根).ok()
}

#[cfg(windows)]
fn 授权相对路径<'a>(根: &Path, 文件: &'a Path) -> Option<&'a Path> {
    if let Ok(相对) = 文件.strip_prefix(根) {
        return Some(相对);
    }
    let mut 组件 = 文件.components();
    for 预期 in 根.components() {
        let 预期 = 预期.as_os_str();
        let 实际 = 组件.next()?.as_os_str();
        if !实际.eq_ignore_ascii_case(预期)
            && 实际.to_str()?.to_lowercase() != 预期.to_str()?.to_lowercase()
        {
            return None;
        }
    }
    let 请求根 = 文件.ancestors().nth(组件.clone().count())?;
    same_file::is_same_file(根, 请求根)
        .ok()?
        .then_some(组件.as_path())
}

/// Open a regular file relative to the trusted workspace handle and read it once.
pub fn read_workspace_file(root: &Path, relative: &Path, max_bytes: usize) -> io::Result<Vec<u8>> {
    read_file(root, relative, max_bytes, false)
}

pub fn read_generated_image(root: &Path, relative: &Path, max_bytes: usize) -> io::Result<Vec<u8>> {
    read_file(root, relative, max_bytes, true)
}

fn read_file(
    root: &Path,
    relative: &Path,
    max_bytes: usize,
    generated: bool,
) -> io::Result<Vec<u8>> {
    let dir = 打开授权根(root)?;
    let dir = if generated {
        let parent = dir.into_std_file();
        Dir::from_std_file(cap_primitives::fs::open_dir_nofollow(
            &parent,
            Path::new("generated_images"),
        )?)
    } else {
        dir
    };
    读取句柄相对文件(&dir, relative, max_bytes)
}

fn 读取句柄相对文件(dir: &Dir, relative: &Path, max_bytes: usize) -> io::Result<Vec<u8>> {
    if relative.as_os_str().is_empty()
        || !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid workspace path",
        ));
    }
    let mut options = cap_std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(nix::libc::O_NONBLOCK);
    }
    let file = dir.open_with(relative, &options)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let mut bytes = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds size limit",
        ));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn 已授权的工作区和生成目录身份不能被替换() {
        let 根 = std::env::temp_dir().join(format!("twinny-附件根核对-{}", std::process::id()));
        let 工作区 = 根.join("workspace");
        let 配置域 = 根.join("profile");
        let 图片目录 = 配置域.join("generated_images");
        let 工作区文件 = 工作区.join("report.txt");
        let 图片 = 图片目录.join("preview.png");
        fs::create_dir_all(&工作区).unwrap();
        fs::create_dir_all(&配置域).unwrap();
        fs::write(&工作区文件, b"original workspace").unwrap();
        let mut 授权 = 附件授权::打开(&工作区, Some(&配置域)).unwrap();
        fs::create_dir(&图片目录).unwrap();
        fs::write(&图片, b"original image").unwrap();
        assert_eq!(授权.读取(&图片, true, 64).unwrap(), b"original image");
        assert!(matches!(
            授权.读取(&图片, false, 64),
            Err(附件读取错误::不在授权范围)
        ));
        for (目录, 文件, 备份) in [
            (&工作区, &工作区文件, "original-workspace"),
            (&图片目录, &图片, "original-images"),
        ] {
            match fs::rename(目录, 根.join(备份)) {
                Ok(()) => {
                    fs::create_dir(目录).unwrap();
                    fs::write(文件, b"unrelated fixture").unwrap();
                    assert!(matches!(
                        授权.读取(文件, true, 64),
                        Err(附件读取错误::不在授权范围)
                    ));
                }
                Err(错误) if cfg!(windows) && 错误.raw_os_error() == Some(32) => {
                    // Windows 拒绝替换仍被授权句柄占用的目录。
                    assert!(授权.读取(文件, true, 64).unwrap().starts_with(b"original "));
                }
                Err(错误) => panic!("无法模拟授权根替换：{错误}"),
            }
        }
        drop(授权);
        fs::remove_dir_all(根).unwrap();
    }

    #[test]
    fn 附件只能在当前工作区及当前配置域生成目录中读取() {
        let root = std::env::temp_dir().join(format!(
            "twinny-attachment-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let workspace = root.join("workspace");
        let adjacent = root.join("workspace-other");
        let home = root.join("codex");
        let other_home = root.join("codex-other");
        let file = workspace.join("..report.txt");
        let generated = home.join("generated_images").join("image.png");
        let other = other_home.join("generated_images").join("image.png");
        for (target, bytes) in [
            (&file, b"workspace".as_slice()),
            (&generated, b"generated".as_slice()),
            (&other, b"outside".as_slice()),
            (&adjacent.join("..report.txt"), b"outside".as_slice()),
        ] {
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::write(target, bytes).unwrap();
        }

        assert_eq!(读取附件(&workspace, &file, None, 64).unwrap(), b"workspace");
        assert_eq!(
            读取附件(&workspace, &generated, Some(&home), 64).unwrap(),
            b"generated"
        );
        for target in [&generated, &other, &adjacent.join("..report.txt")] {
            assert!(matches!(
                读取附件(&workspace, target, None, 64),
                Err(附件读取错误::不在授权范围)
            ));
        }
        assert!(matches!(
            读取附件(&workspace, &other, Some(&home), 64),
            Err(附件读取错误::不在授权范围)
        ));
        assert!(
            读取附件(
                &workspace,
                &workspace.join("../workspace-other/..report.txt"),
                Some(&home),
                64
            )
            .is_err()
        );

        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn 文件范围以完整的路径组件匹配大小写变体() {
        let 测试目录 =
            std::env::temp_dir().join(format!("twinny-附件大小写-{}", std::process::id()));
        let 根 = 测试目录.join("Übersicht");
        fs::create_dir_all(&根).unwrap();
        let 实际请求根 = 测试目录.join("übersicht");
        let 预期 = same_file::is_same_file(&根, &实际请求根)
            .unwrap_or(false)
            .then_some(Path::new("..report.txt"));
        assert_eq!(授权相对路径(&根, &实际请求根.join("..report.txt")), 预期);
        assert!(授权相对路径(&根, &测试目录.join("übersicht-other/report.txt")).is_none());
        fs::remove_dir_all(测试目录).unwrap();
    }

    #[test]
    fn generated_images_are_confined_to_their_directory() {
        let root = std::env::temp_dir().join(format!(
            "twinny-generated-cap-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let generated = root.join("generated_images");
        let secrets = root.join("secrets");
        fs::create_dir_all(&generated).unwrap();
        fs::create_dir(&secrets).unwrap();
        fs::write(generated.join("image.png"), b"image").unwrap();
        fs::write(secrets.join("private.png"), b"private").unwrap();
        assert_eq!(
            read_generated_image(&root, Path::new("image.png"), 32).unwrap(),
            b"image"
        );
        assert!(read_generated_image(&root, Path::new("../secrets/private.png"), 32).is_err());
        #[cfg(unix)]
        let create_link =
            |link: &Path, target: &Path| std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        let create_link = |link: &Path, target: &Path| {
            use std::os::windows::process::CommandExt;
            assert!(
                std::process::Command::new("cmd.exe")
                    .creation_flags(0x08000000)
                    .args(["/C", "mklink", "/J"])
                    .arg(link)
                    .arg(target)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        };
        #[cfg(unix)]
        let remove_link = |link: &Path| fs::remove_file(link).unwrap();
        #[cfg(windows)]
        let remove_link = |link: &Path| fs::remove_dir(link).unwrap();
        create_link(&generated.join("link"), &secrets);
        assert!(read_generated_image(&root, Path::new("link/private.png"), 32).is_err());
        remove_link(&generated.join("link"));
        fs::remove_file(generated.join("image.png")).unwrap();
        fs::remove_dir(&generated).unwrap();
        create_link(&generated, &secrets);
        assert!(read_generated_image(&root, Path::new("private.png"), 32).is_err());
        remove_link(&generated);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn restricts_relative_reads_and_size() {
        let root = std::env::temp_dir().join(format!(
            "twinny-cap-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("inside"), b"inside").unwrap();
        assert_eq!(
            read_workspace_file(&root, Path::new("inside"), 6).unwrap(),
            b"inside"
        );
        assert!(read_workspace_file(&root, Path::new("inside"), 5).is_err());
        assert!(read_workspace_file(&root, Path::new("../outside"), 32).is_err());
        assert!(read_workspace_file(&root, &root.join("inside"), 32).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn rejects_fifo_without_waiting_for_writer() {
        let root = std::env::temp_dir().join(format!(
            "twinny-fifo-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(root.join("pipe"))
                .status()
                .unwrap()
                .success()
        );
        let (send, receive) = std::sync::mpsc::channel();
        let test_root = root.clone();
        std::thread::spawn(move || {
            send.send(read_workspace_file(&test_root, Path::new("pipe"), 32).is_err())
                .unwrap()
        });
        assert!(
            receive
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_that_leave_workspace() {
        use std::os::unix::fs::symlink;
        let base = std::env::temp_dir().join(format!(
            "twinny-symlink-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = base.join("workspace");
        fs::create_dir_all(&root).unwrap();
        fs::write(base.join("outside"), b"secret").unwrap();
        symlink(base.join("outside"), root.join("link")).unwrap();
        assert!(read_workspace_file(&root, Path::new("link"), 100).is_err());
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn junction_replacement_cannot_read_outside() {
        use std::os::windows::fs::MetadataExt;
        use std::os::windows::process::CommandExt;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let base = std::env::temp_dir().join(format!(
            "twinny-junction-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = base.join("workspace");
        let outside = base.join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("file"), b"outside secret").unwrap();
        let swap = root.join("swap");
        let create_junction = |link: &Path, target: &Path| {
            std::process::Command::new("cmd.exe")
                .creation_flags(0x08000000)
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .unwrap()
                .status
                .success()
        };
        assert!(create_junction(&swap, &outside), "junction creation failed");
        assert_ne!(
            fs::symlink_metadata(&swap).unwrap().file_attributes() & 0x400,
            0
        );
        assert_eq!(fs::read(swap.join("file")).unwrap(), b"outside secret");
        assert!(read_workspace_file(&root, Path::new("swap/file"), 128).is_err());
        fs::remove_dir(&swap).unwrap();
        fs::create_dir(&swap).unwrap();
        fs::write(swap.join("file"), b"inside").unwrap();
        assert_eq!(
            read_workspace_file(&root, Path::new("swap/file"), 128).unwrap(),
            b"inside"
        );
        fs::remove_file(swap.join("file")).unwrap();
        fs::remove_dir(&swap).unwrap();
        let stop = Arc::new(AtomicBool::new(true));
        let running = stop.clone();
        let count = Arc::new(AtomicUsize::new(0));
        let created = count.clone();
        let (ready, started) = std::sync::mpsc::sync_channel(1);
        let replace = std::thread::spawn(move || {
            for _ in 0..100 {
                if !running.load(Ordering::Relaxed) {
                    break;
                }
                if create_junction(&swap, &outside) {
                    if created.fetch_add(1, Ordering::Relaxed) == 0 {
                        ready.send(()).unwrap();
                    }
                    std::thread::sleep(std::time::Duration::from_millis(3));
                    let _ = fs::remove_dir(&swap);
                }
                if fs::create_dir(&swap).is_ok() {
                    let _ = fs::write(swap.join("file"), b"inside");
                    std::thread::sleep(std::time::Duration::from_millis(3));
                    let _ = fs::remove_file(swap.join("file"));
                    let _ = fs::remove_dir(&swap);
                }
            }
        });
        started
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        for _ in 0..5000 {
            if let Ok(bytes) = read_workspace_file(&root, Path::new("swap/file"), 128) {
                assert!(bytes.is_empty() || bytes == b"inside");
            }
        }
        stop.store(false, Ordering::Relaxed);
        replace.join().unwrap();
        assert!(
            count.load(Ordering::Relaxed) > 0,
            "race did not create a junction"
        );
        fs::remove_dir_all(base).unwrap();
    }
}
