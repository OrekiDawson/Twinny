use cap_std::ambient_authority;
use cap_std::fs::Dir;
use std::io::{self, Read};
use std::path::{Component, Path};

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
    if !root.is_absolute()
        || relative.as_os_str().is_empty()
        || !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid workspace path",
        ));
    }
    let dir = Dir::open_ambient_dir(root, ambient_authority())?;
    let dir = if generated {
        let parent = dir.into_std_file();
        Dir::from_std_file(cap_primitives::fs::open_dir_nofollow(
            &parent,
            Path::new("generated_images"),
        )?)
    } else {
        dir
    };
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
