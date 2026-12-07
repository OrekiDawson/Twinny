//! Durable, fail-closed intent markers for operations whose outcome may be unknown.
//!
//! This store is independent of the legacy TypeScript resume files. Every writer
//! must hold the existing per-thread running lease for the entire operation,
//! including confirmation and marker removal. Legacy clients do not read these
//! markers and must not be allowed to operate on the same threads.

use super::goal_resume_lock::{目标租约, 锁范围, 锁错误};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
};

const DIRECTORY: &str = "twinny-goal-unknown-v1";

/// Owns the actual cross-process running lease for the lifetime of the marker.
/// Dropping the guard leaves the marker in place, even on panic or cancellation.
pub struct RunningGuard {
    root: PathBuf,
    thread: String,
    lease: std::sync::Arc<目标租约>,
}

#[derive(Debug, thiserror::Error)]
pub enum GuardError {
    #[error("a previous Goal outcome is unknown")]
    OutcomeUnknown,
    #[error("running lease unavailable: {0}")]
    Lease(#[from] 锁错误),
    #[error("unknown outcome marker unavailable: {0}")]
    Store(#[from] io::Error),
    #[error("running lease acquisition is unavailable or timed out")]
    Unavailable,
}

// The receiver can be dropped after oneshot::send succeeds but before the
// caller takes ownership. Keep cleanup responsibility and the worker permit
// attached to the value until the caller actually receives it.
struct UndeliveredGuard {
    guard: Option<RunningGuard>,
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
}

impl UndeliveredGuard {
    fn take(mut self) -> RunningGuard {
        self.guard.take().expect("guard already delivered")
    }
}

impl Drop for UndeliveredGuard {
    fn drop(&mut self) {
        if let Some(guard) = self.guard.take() {
            let permit = self.permit.take();
            // Marker cleanup is filesystem I/O and must not block the async
            // executor. Failure to start or complete cleanup leaves it sealed.
            let _ = std::thread::Builder::new().spawn(move || {
                let _ = guard.resolve();
                drop(permit);
            });
        }
    }
}

/// The permit remains held until acquisition and any abandoned-guard cleanup
/// finish. If cleanup fails, the durable marker remains in place.
pub async fn acquire_bounded(
    root: PathBuf,
    thread: String,
    permits: std::sync::Arc<tokio::sync::Semaphore>,
    timeout: std::time::Duration,
) -> Result<RunningGuard, GuardError> {
    acquire_bounded_with(permits, timeout, move || {
        RunningGuard::acquire(&root, &thread)
    })
    .await
}

async fn acquire_bounded_with<F>(
    permits: std::sync::Arc<tokio::sync::Semaphore>,
    timeout: std::time::Duration,
    acquire: F,
) -> Result<RunningGuard, GuardError>
where
    F: FnOnce() -> Result<RunningGuard, GuardError> + Send + 'static,
{
    let permit = permits
        .try_acquire_owned()
        .map_err(|_| GuardError::Unavailable)?;
    let (send, receive) = tokio::sync::oneshot::channel();
    let runtime = tokio::runtime::Handle::current();
    std::thread::Builder::new()
        .spawn(move || {
            let _entered = runtime.enter();
            let result = acquire().map(|guard| UndeliveredGuard {
                guard: Some(guard),
                permit: Some(permit),
            });
            let _ = send.send(result);
        })
        .map_err(GuardError::Store)?;
    tokio::time::timeout(timeout, receive)
        .await
        .map_err(|_| GuardError::Unavailable)?
        .map_err(|_| GuardError::Unavailable)?
        .map(UndeliveredGuard::take)
}

impl RunningGuard {
    pub fn acquire(root: &Path, thread: &str) -> Result<Self, GuardError> {
        if is_blocked(root, thread)? {
            return Err(GuardError::OutcomeUnknown);
        }
        let lease = 目标租约::获取(root, 锁范围::运行, thread)?;
        lease.检查()?;
        if let Err(error) = begin(root, thread) {
            return Err(if error.kind() == io::ErrorKind::AlreadyExists {
                GuardError::OutcomeUnknown
            } else {
                GuardError::Store(error)
            });
        }
        lease.检查()?;
        Ok(Self {
            root: root.to_owned(),
            thread: thread.to_owned(),
            lease: std::sync::Arc::new(lease),
        })
    }

    /// Acquire the running lease while retaining an existing unknown marker.
    /// The caller must perform an authoritative reconciliation and then either
    /// call `resolve` or drop the guard to preserve the marker.
    pub fn acquire_existing_for_reconciliation(
        root: &Path,
        thread: &str,
    ) -> Result<Self, GuardError> {
        if !is_blocked(root, thread)? {
            return Err(GuardError::Unavailable);
        }
        let lease = 目标租约::接替过期(root, 锁范围::运行, thread)?;
        lease.检查()?;
        Ok(Self {
            root: root.to_owned(),
            thread: thread.to_owned(),
            lease: std::sync::Arc::new(lease),
        })
    }

    pub fn check(&self) -> Result<(), GuardError> {
        self.lease.检查().map_err(Into::into)
    }

    pub fn subscribe_loss(&self) -> tokio::sync::watch::Receiver<bool> {
        self.lease.订阅失权()
    }

    /// Share only with a coordinator for the same storage root and thread.
    pub(crate) fn lease_for(
        &self,
        root: &Path,
        thread: &str,
    ) -> Option<std::sync::Arc<目标租约>> {
        (self.root == root && self.thread == thread).then(|| self.lease.clone())
    }

    /// Only call after the tracked operation and every related write have settled.
    pub fn resolve(self) -> Result<(), GuardError> {
        self.lease.检查()?;
        if std::sync::Arc::strong_count(&self.lease) != 1 {
            return Err(GuardError::Store(io::Error::other(
                "running lease still in use",
            )));
        }
        resolve(&self.root, &self.thread)?;
        Ok(())
    }
}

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
    let root_meta = match fs::metadata(root) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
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
fn begin(root: &Path, thread: &str) -> io::Result<()> {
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
fn resolve(root: &Path, thread: &str) -> io::Result<()> {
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

    #[tokio::test]
    async fn receiver_dropped_after_send_cleans_unstarted_guard() {
        let root = Temp::new();
        let permits = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let permit = permits.clone().acquire_owned().await.unwrap();
        let guard = RunningGuard::acquire(&root.0, "thread").unwrap();
        let (send, receive) = tokio::sync::oneshot::channel();
        assert!(
            send.send(UndeliveredGuard {
                guard: Some(guard),
                permit: Some(permit),
            })
            .is_ok()
        );
        assert!(is_blocked(&root.0, "thread").unwrap());
        drop(receive);
        let permit = tokio::time::timeout(std::time::Duration::from_secs(5), permits.acquire())
            .await
            .unwrap()
            .unwrap();
        assert!(!is_blocked(&root.0, "thread").unwrap());
        drop(permit);
    }

    #[tokio::test]
    async fn timed_out_acquisition_retains_permit_until_unstarted_guard_is_resolved() {
        let root = Temp::new();
        let path = root.0.clone();
        let permits = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let (ready_send, ready_receive) = tokio::sync::oneshot::channel();
        let (release_send, release_receive) = std::sync::mpsc::channel();
        let pending = tokio::spawn(acquire_bounded_with(
            permits.clone(),
            std::time::Duration::from_millis(100),
            move || {
                let guard = RunningGuard::acquire(&path, "thread").unwrap();
                ready_send.send(()).unwrap();
                release_receive.recv().unwrap();
                Ok(guard)
            },
        ));
        ready_receive.await.unwrap();
        assert!(matches!(
            pending.await.unwrap(),
            Err(GuardError::Unavailable)
        ));
        assert_eq!(permits.available_permits(), 0);
        assert!(is_blocked(&root.0, "thread").unwrap());
        release_send.send(()).unwrap();
        let permit = tokio::time::timeout(std::time::Duration::from_secs(5), permits.acquire())
            .await
            .unwrap()
            .unwrap();
        assert!(!is_blocked(&root.0, "thread").unwrap());
        drop(permit);
        let guard = acquire_bounded(
            root.0.clone(),
            "thread".into(),
            permits,
            std::time::Duration::from_secs(5),
        )
        .await
        .unwrap();
        guard.resolve().unwrap();
    }

    #[tokio::test]
    async fn guard_holds_running_lease_and_drop_preserves_marker() {
        let root = Temp::new();
        let guard = RunningGuard::acquire(&root.0, "thread").unwrap();
        assert!(matches!(
            RunningGuard::acquire(&root.0, "thread"),
            Err(GuardError::OutcomeUnknown)
        ));
        drop(guard);
        assert!(is_blocked(&root.0, "thread").unwrap());
        assert!(matches!(
            RunningGuard::acquire(&root.0, "thread"),
            Err(GuardError::OutcomeUnknown)
        ));
        resolve(&root.0, "thread").unwrap();
        let guard = RunningGuard::acquire(&root.0, "thread").unwrap();
        guard.resolve().unwrap();
        assert!(!is_blocked(&root.0, "thread").unwrap());
    }

    #[tokio::test]
    async fn lost_lease_prevents_removal() {
        let root = Temp::new();
        let guard = RunningGuard::acquire(&root.0, "thread").unwrap();
        let lock = root.0.join(format!(
            "twinny-goal-running-{:x}.locktarget.lock",
            Sha256::digest(b"thread")
        ));
        fs::set_times(
            &lock,
            fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH),
        )
        .unwrap();
        assert!(guard.resolve().is_err());
        assert!(is_blocked(&root.0, "thread").unwrap());
    }

    #[tokio::test]
    async fn pending_marker_takes_precedence_over_stale_lock() {
        let root = Temp::new();
        let guard = RunningGuard::acquire(&root.0, "thread").unwrap();
        let lock = root.0.join(format!(
            "twinny-goal-running-{:x}.locktarget.lock",
            Sha256::digest(b"thread")
        ));
        fs::set_times(
            &lock,
            fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH),
        )
        .unwrap();
        assert!(matches!(
            RunningGuard::acquire(&root.0, "thread"),
            Err(GuardError::OutcomeUnknown)
        ));
        drop(guard);
        assert!(matches!(
            RunningGuard::acquire(&root.0, "thread"),
            Err(GuardError::OutcomeUnknown)
        ));
    }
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
