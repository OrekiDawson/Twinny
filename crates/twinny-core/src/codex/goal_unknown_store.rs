//! Durable, fail-closed intent markers for operations whose outcome may be unknown.
//!
//! This store is independent of the legacy TypeScript resume files. Every writer
//! must hold the existing per-thread running lease for the entire operation,
//! including confirmation and marker removal. Legacy clients do not read these
//! markers and must not be allowed to operate on the same threads.

use sha2::{Digest, Sha256};
use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
};

const DIRECTORY: &str = "twinny-goal-unknown-v1";

fn marker(root: &Path, thread: &str) -> io::Result<PathBuf> {
    if thread.is_empty() || thread.len() > 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid thread ID",
        ));
    }
    Ok(root
        .join(DIRECTORY)
        .join(format!("{:x}.pending", Sha256::digest(thread.as_bytes()))))
}

/// Any existing directory entry, including a damaged or incomplete marker, blocks.
pub fn is_blocked(root: &Path, thread: &str) -> io::Result<bool> {
    let path = marker(root, thread)?;
    let root_meta = fs::metadata(root)?;
    if !root_meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "storage root is not a directory",
        ));
    }
    match fs::metadata(root.join(DIRECTORY)) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "marker store is not a directory",
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    }
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Persist before dispatch. Failure is never permission to dispatch: a partial
/// marker is intentionally retained. The caller must already own the thread's
/// running lease and retain it throughout the upstream operation.
pub fn begin(root: &Path, thread: &str) -> io::Result<()> {
    let path = marker(root, thread)?;
    fs::create_dir_all(root.join(DIRECTORY))?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(b"twinny goal outcome pending v1\n")?;
    file.sync_all()?;
    sync_directory(&root.join(DIRECTORY))?;
    sync_directory(root)?;
    Ok(())
}

/// Call only while holding the same running lease, after authoritative evidence
/// proves that the operation can no longer execute and its outcome is known.
/// A successful RPC cancellation alone does not prove a turn has stopped.
pub fn resolve(root: &Path, thread: &str) -> io::Result<()> {
    fs::remove_file(marker(root, thread)?)?;
    sync_directory(&root.join(DIRECTORY))
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> io::Result<()> {
    fs::File::open(path)?.sync_all()
}

// Windows does not provide a portable directory fsync through std. The marker
// protects process restarts, but no power-loss durability guarantee is made.
#[cfg(not(unix))]
fn sync_directory(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!(
                "twinny-unknown-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn markers_survive_reopen_and_are_independent() {
        let root = Temp::new();
        begin(&root.0, "a").unwrap();
        assert!(is_blocked(&root.0, "a").unwrap());
        assert!(!is_blocked(&root.0, "b").unwrap());
        assert_eq!(
            begin(&root.0, "a").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        resolve(&root.0, "a").unwrap();
        assert!(!is_blocked(&root.0, "a").unwrap());
    }

    #[test]
    fn incomplete_marker_and_real_io_failures_fail_closed() {
        let root = Temp::new();
        fs::create_dir(root.0.join(DIRECTORY)).unwrap();
        fs::write(marker(&root.0, "a").unwrap(), b"").unwrap();
        assert!(is_blocked(&root.0, "a").unwrap());
        assert_eq!(
            begin(&root.0, "a").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        let bad_root = root.0.join("file");
        fs::write(&bad_root, b"x").unwrap();
        assert!(begin(&bad_root, "b").is_err());
        assert!(is_blocked(&bad_root, "b").is_err());
        assert!(begin(&root.0, "").is_err());
    }

    #[test]
    fn interrupted_child_marker_survives_process_exit() {
        const ENV: &str = "TWINNY_UNKNOWN_CHILD_ROOT";
        if let Some(root) = std::env::var_os(ENV) {
            begin(Path::new(&root), "child").unwrap();
            std::process::exit(17);
        }
        let root = Temp::new();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "codex::goal_unknown_store::tests::interrupted_child_marker_survives_process_exit",
                "--nocapture",
            ])
            .env(ENV, &root.0)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(17));
        assert!(is_blocked(&root.0, "child").unwrap());
        assert!(begin(&root.0, "child").is_err());
    }
}
