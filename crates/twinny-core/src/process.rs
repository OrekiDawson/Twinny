use std::ffi::OsString;
use std::io;
#[cfg(windows)]
use std::os::windows::io::AsHandle;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use thiserror::Error;
#[cfg(not(windows))]
use tokio::process::Child;
use tokio::process::{ChildStderr, ChildStdin, ChildStdout, Command};

#[cfg(unix)]
use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};

#[cfg(windows)]
use process_wrap::tokio::{
    ChildWrapper, CommandWrap, CreationFlags, JobObject, JobObjectChild, JobObjectHandle,
    KillOnDrop,
};
#[cfg(any(unix, windows))]
use std::time::Duration;
#[cfg(windows)]
use std::time::Instant;
#[cfg(windows)]
use twinny_win_process::{DirectProcessHandle, job_is_empty, terminate_job_processes};
#[cfg(windows)]
type WrappedChild = Box<dyn ChildWrapper>;
#[cfg(not(windows))]
type WrappedChild = Child;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShellFlavor {
    PowerShell,
    Cmd,
    GitBash,
    Posix,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShellCommand {
    executable: PathBuf,
    flavor: ShellFlavor,
}

impl ShellCommand {
    pub fn new(executable: impl Into<PathBuf>, flavor: ShellFlavor) -> Self {
        Self {
            executable: executable.into(),
            flavor,
        }
    }

    pub async fn spawn(
        &self,
        script: &str,
        working_directory: impl AsRef<Path>,
    ) -> Result<ManagedProcess, ProcessError> {
        self.spawn_with_env(
            script,
            working_directory,
            std::iter::empty::<(OsString, OsString)>(),
        )
        .await
    }

    pub async fn spawn_with_env<I, K, V>(
        &self,
        script: &str,
        working_directory: impl AsRef<Path>,
        environment: I,
    ) -> Result<ManagedProcess, ProcessError>
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<OsString>,
        V: Into<OsString>,
    {
        let mut command = Command::new(&self.executable);
        command
            .current_dir(working_directory)
            .envs(
                environment
                    .into_iter()
                    .map(|(key, value)| (key.into(), value.into())),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        if self.flavor == ShellFlavor::Cmd {
            use std::os::windows::process::CommandExt;

            command.args(["/D", "/S"]);
            command.as_std_mut().raw_arg(format!("/C \"{script}\""));
        } else {
            command.args(self.arguments(script));
        }
        #[cfg(not(windows))]
        command.args(self.arguments(script));

        ManagedProcess::spawn(command).map_err(ProcessError::Io)
    }

    fn arguments(&self, script: &str) -> Vec<OsString> {
        let arguments: &[&str] = match self.flavor {
            ShellFlavor::PowerShell => &["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"],
            ShellFlavor::Cmd => &["/D", "/S", "/C"],
            ShellFlavor::GitBash => &["--noprofile", "--norc", "-c"],
            ShellFlavor::Posix => &["-lc"],
        };
        arguments
            .iter()
            .map(OsString::from)
            .chain(std::iter::once(OsString::from(script)))
            .collect()
    }
}

/// A process invocation with each native argument and environment entry kept separate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProcessSpec {
    executable: PathBuf,
    arguments: Vec<OsString>,
    working_directory: PathBuf,
    environment: Vec<(OsString, OsString)>,
}

impl ProcessSpec {
    pub fn new(executable: impl Into<PathBuf>, working_directory: impl Into<PathBuf>) -> Self {
        Self {
            executable: executable.into(),
            arguments: Vec::new(),
            working_directory: working_directory.into(),
            environment: Vec::new(),
        }
    }

    pub fn arg(mut self, argument: impl Into<OsString>) -> Self {
        self.arguments.push(argument.into());
        self
    }

    pub fn args<I, S>(mut self, arguments: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.arguments.extend(arguments.into_iter().map(Into::into));
        self
    }

    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.environment.push((key.into(), value.into()));
        self
    }

    pub fn spawn(self) -> Result<ManagedProcess, ProcessError> {
        let mut command = Command::new(self.executable);
        command
            .args(self.arguments)
            .current_dir(self.working_directory)
            .envs(self.environment)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        ManagedProcess::spawn(command).map_err(ProcessError::Io)
    }
}

#[derive(Debug, Error)]
pub enum ProcessError {
    #[error("failed to manage child process: {0}")]
    Io(#[from] io::Error),
    #[error("failed to terminate child process tree: {0}")]
    ProcessTreeTermination(String),
    #[error(transparent)]
    Poll(#[from] ProcessWaitError),
}

/// Root wait and process-tree cleanup are independent observations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupReport {
    pub root_status: Option<ExitStatus>,
    pub root_wait_error: Option<String>,
    /// 最终清理尝试前观察到的根进程等待错误。
    pub prior_root_wait_error: Option<String>,
    pub tree: TreeCleanup,
    /// Number of snapshot handles confirmed signaled, not a whole-tree count.
    pub confirmed_snapshot_processes: Option<usize>,
    pub snapshot_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeCleanup {
    /// The cleanup request failed; its remote effects can still be unknown.
    Failed { reason: String },
    /// A request or an empty process container is not proof of tree exit.
    Unknown { reason: String },
}

#[cfg(windows)]
#[derive(Clone)]
struct 回退完成记录 {
    时间: tokio::time::Instant,
    错误: Option<String>,
}

struct CleanupReportInProgress {
    deadline: tokio::time::Instant,
    tree: TreeCleanup,
    confirmed_snapshot_processes: Option<usize>,
    snapshot_error: Option<String>,
    #[cfg(windows)]
    生命周期: Option<tokio::task::JoinHandle<Windows清理结果>>,
}

#[cfg(windows)]
#[derive(Debug)]
struct Windows清理结果 {
    tree: TreeCleanup,
    confirmed_snapshot_processes: Option<usize>,
    snapshot_error: Option<String>,
}

#[derive(Debug, Error)]
pub enum ProcessWaitError {
    #[error("failed to poll child process: {0}")]
    Io(#[from] io::Error),
    #[error("root process exited with {status:?}, but descendant cleanup failed: {cleanup_error}")]
    Cleanup {
        status: ExitStatus,
        cleanup_error: String,
    },
}

impl ProcessWaitError {
    pub fn root_exit_status(&self) -> Option<ExitStatus> {
        match self {
            Self::Io(_) => None,
            Self::Cleanup { status, .. } => Some(*status),
        }
    }
}

#[cfg(all(windows, test))]
type 测试快照采集器 =
    Box<dyn FnOnce(JobObjectHandle) -> io::Result<Vec<DirectProcessHandle>> + Send>;

/// Owns a process and the platform-native boundary used to stop all of its descendants.
pub struct ManagedProcess {
    child: WrappedChild,
    process_id: Option<u32>,
    cleanup_error: Arc<Mutex<Option<String>>>,
    清理流程已推进: Arc<AtomicBool>,
    #[cfg(windows)]
    清理回退已排队: Arc<AtomicBool>,
    #[cfg(windows)]
    回退完成: Arc<Mutex<Option<回退完成记录>>>,
    cleanup_report_in_progress: Option<CleanupReportInProgress>,
    cleanup_report: Option<CleanupReport>,
    #[cfg(all(windows, test))]
    测试快照采集: Option<测试快照采集器>,
    #[cfg(windows)]
    job_handle: JobObjectHandle,
    #[cfg(windows)]
    direct_process_handle: Option<DirectProcessHandle>,
}

#[derive(Clone)]
pub(crate) struct ProcessTreeTerminationHandle {
    process_id: Option<u32>,
    #[cfg(windows)]
    job_handle: Option<JobObjectHandle>,
    #[cfg(windows)]
    direct_process_handle: Option<DirectProcessHandle>,
    cleanup_error: Arc<Mutex<Option<String>>>,
    清理流程已推进: Arc<AtomicBool>,
    #[cfg(windows)]
    清理回退已排队: Arc<AtomicBool>,
    #[cfg(windows)]
    回退完成: Arc<Mutex<Option<回退完成记录>>>,
}

impl ProcessTreeTerminationHandle {
    #[cfg(windows)]
    fn 发布回退完成(&self, 错误: Option<String>) -> Option<tokio::time::Instant> {
        // Publication under this lock is the observable completion point.
        // An OS operation may have finished earlier; that is not proof of publication.
        let mut 记录 = self.回退完成.lock().ok()?;
        let 时间 = tokio::time::Instant::now();
        *记录 = Some(回退完成记录 { 时间, 错误 });
        Some(时间)
    }

    #[cfg(test)]
    pub(crate) fn from_process_id(process_id: Option<u32>) -> Self {
        Self {
            process_id,
            #[cfg(windows)]
            job_handle: None,
            #[cfg(windows)]
            direct_process_handle: None,
            cleanup_error: Arc::new(Mutex::new(None)),
            清理流程已推进: Arc::new(AtomicBool::new(false)),
            #[cfg(windows)]
            清理回退已排队: Arc::new(AtomicBool::new(false)),
            #[cfg(windows)]
            回退完成: Arc::new(Mutex::new(None)),
        }
    }

    pub(crate) fn terminate(&self) -> io::Result<()> {
        #[cfg(windows)]
        {
            let result = self
                .job_handle
                .as_ref()
                .ok_or_else(|| {
                    io::Error::other("managed process has no Windows Job Object handle")
                })?
                .terminate(1)
                .map_err(io::Error::other);
            if result.is_ok() {
                self.清理流程已推进.store(true, Ordering::Release);
                self.clear_cleanup_error();
            }
            result
        }

        #[cfg(unix)]
        {
            let result = terminate_process_tree(self.process_id);
            if result.is_ok() {
                self.清理流程已推进.store(true, Ordering::Release);
            }
            result
        }

        #[cfg(not(any(unix, windows)))]
        {
            Ok(())
        }
    }

    #[cfg(windows)]
    pub(crate) fn schedule_fallback(&self, job_error: String) -> io::Result<()> {
        if self
            .清理回退已排队
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(());
        }
        let process_tree = self.clone();
        let result = std::thread::Builder::new()
            .name("twinny-process-tree-cleanup".to_owned())
            .spawn(move || {
                let taskkill_result = match (
                    &process_tree.direct_process_handle,
                    &process_tree.job_handle,
                ) {
                    (Some(root_process), Some(job)) => match root_process.has_exited() {
                        Ok(true) => Err(io::Error::other(
                            "root process exited; skipping PID-based taskkill",
                        )),
                        Ok(false) => match root_process.is_in_job(job.as_handle()) {
                            Ok(true) => 同步清理_windows_子进程树(process_tree.process_id),
                            Ok(false) => Err(io::Error::other(
                                "root process is no longer in its managed Job Object; skipping PID-based taskkill",
                            )),
                            Err(error) => Err(io::Error::other(format!(
                                "could not verify root process identity; skipping PID-based taskkill: {error}"
                            ))),
                        },
                        Err(error) => Err(io::Error::other(format!(
                            "could not verify root process state; skipping PID-based taskkill: {error}"
                        ))),
                    },
                    _ => Err(io::Error::other(
                        "root process identity is unavailable; skipping PID-based taskkill",
                    )),
                };
                let taskkill_summary = match taskkill_result {
                    Ok(()) => "taskkill succeeded".to_owned(),
                    Err(error) => format!("taskkill tree cleanup failed: {error}"),
                };
                let job_cleanup = process_tree
                    .job_handle
                    .as_ref()
                    .ok_or_else(|| {
                        io::Error::other("managed process has no Windows Job Object handle")
                    })
                    .and_then(|job| {
                        terminate_job_processes(job.as_handle(), Duration::from_secs(10))
                    });
                let 错误 = match job_cleanup {
                    Ok(()) => {
                        process_tree
                            .清理流程已推进
                            .store(true, Ordering::Release);
                        process_tree.clear_cleanup_error();
                        None
                    }
                    Err(job_cleanup_error) => {
                        let 根结果 = process_tree.terminate_direct_child();
                        let 错误 = match 根结果 {
                        Ok(()) => format!(
                            "{job_error}; {taskkill_summary}; Job Object descendant cleanup failed: {job_cleanup_error}; direct child was terminated and reaped but descendants were not confirmed"
                        ),
                        Err(root_error) => format!(
                            "{job_error}; {taskkill_summary}; Job Object descendant cleanup failed: {job_cleanup_error}; direct child cleanup failed: {root_error}"
                        ),
                        };
                        process_tree.record_cleanup_error(错误.clone());
                        Some(错误)
                    }
                };
                process_tree.发布回退完成(错误);
            })
            .map(|_| ());
        if result.is_err() {
            self.清理回退已排队.store(false, Ordering::Release);
        }
        result
    }

    pub(crate) fn terminate_or_schedule_fallback(&self) {
        if let Err(error) = self.terminate() {
            #[cfg(windows)]
            if let Err(schedule_error) = self.schedule_fallback(error.to_string()) {
                self.record_cleanup_error(format!(
                    "{error}; scheduling process cleanup failed: {schedule_error}"
                ));
            }
            #[cfg(not(windows))]
            self.record_cleanup_error(error.to_string());
        }
    }

    fn record_cleanup_error(&self, error: String) {
        if let Ok(mut cleanup_error) = self.cleanup_error.lock() {
            *cleanup_error = Some(error);
        }
    }

    #[cfg(windows)]
    fn clear_cleanup_error(&self) {
        if let Ok(mut cleanup_error) = self.cleanup_error.lock() {
            *cleanup_error = None;
        }
    }

    #[cfg(windows)]
    fn terminate_direct_child(&self) -> io::Result<()> {
        match &self.direct_process_handle {
            Some(handle) => handle.terminate_and_wait(Duration::from_secs(10)),
            None => Err(io::Error::other(
                "verified direct process handle is unavailable; refusing PID-only cleanup",
            )),
        }
    }

    #[cfg(windows)]
    #[cfg(test)]
    fn cleanup_after_injected_tree_failure(
        &self,
        job_error: &str,
        taskkill_error: io::Error,
    ) -> io::Result<()> {
        match self.terminate_direct_child() {
            Ok(()) => Err(io::Error::other(format!(
                "{job_error}; taskkill tree cleanup failed: {taskkill_error}; direct child was terminated and reaped but descendants were not confirmed"
            ))),
            Err(root_error) => Err(io::Error::other(format!(
                "{job_error}; taskkill tree cleanup failed: {taskkill_error}; direct child cleanup failed: {root_error}"
            ))),
        }
    }
}

#[cfg(windows)]
struct Windows终止守卫 {
    终止: ProcessTreeTerminationHandle,
    已请求: bool,
}

#[cfg(windows)]
impl Windows终止守卫 {
    fn 请求(&mut self) -> io::Result<()> {
        self.已请求 = true;
        if self.终止.清理回退已排队.load(Ordering::Acquire) {
            return Ok(());
        }
        let 结果 = self
            .终止
            .job_handle
            .as_ref()
            .unwrap()
            .terminate(1)
            .map_err(io::Error::other);
        结果.map_err(|错误| {
            let 回退 = self.终止.schedule_fallback(错误.to_string());
            if 回退.is_err() {
                let 终止 = self.终止.clone();
                if let Err(线程错误) = std::thread::Builder::new()
                    .name("twinny-root-cleanup".into())
                    .spawn(move || {
                        if let Err(错误) = 终止.terminate_direct_child() {
                            终止.record_cleanup_error(format!(
                                "direct child cleanup failed: {错误}"
                            ));
                        }
                    })
                {
                    self.终止.record_cleanup_error(format!(
                        "could not start direct child cleanup: {线程错误}"
                    ));
                }
            }
            io::Error::other(format!(
                "Job termination failed: {错误}; fallback scheduling: {回退:?}"
            ))
        })
    }
}

#[cfg(windows)]
impl Drop for Windows终止守卫 {
    fn drop(&mut self) {
        if !self.已请求 {
            let _ = self.请求();
        }
    }
}

#[cfg(windows)]
fn 快照额度() -> &'static Arc<tokio::sync::Semaphore> {
    // 超时不会停止已运行的阻塞采集，许可由采集线程持有至实际退出。
    static 额度: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    额度.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(4)))
}

#[cfg(windows)]
fn 启动_windows_清理<F>(
    终止: ProcessTreeTerminationHandle,
    截止: tokio::time::Instant,
    额度: Arc<tokio::sync::Semaphore>,
    采集: F,
) -> tokio::task::JoinHandle<Windows清理结果>
where
    F: FnOnce(JobObjectHandle) -> io::Result<Vec<DirectProcessHandle>> + Send + 'static,
{
    let mut 守卫 = Windows终止守卫 {
        终止,
        已请求: false,
    };
    tokio::spawn(async move {
        let 快照 = match 额度.try_acquire_owned() {
            Ok(许可) => {
                let 作业 = 守卫.终止.job_handle.as_ref().unwrap().clone();
                let mut 任务 = tokio::task::spawn_blocking(move || {
                    let _许可 = 许可;
                    采集(作业)
                });
                let 结果 = tokio::time::timeout_at(截止, &mut 任务).await;
                if tokio::time::Instant::now() >= 截止 {
                    任务.abort();
                    Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "snapshot capture timed out",
                    ))
                } else {
                    match 结果 {
                        Ok(Ok(结果)) => 结果,
                        Ok(Err(错误)) => {
                            Err(io::Error::other(format!("snapshot task failed: {错误}")))
                        }
                        Err(_) => {
                            任务.abort();
                            Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "snapshot capture timed out",
                            ))
                        }
                    }
                }
            }
            Err(_) => Err(io::Error::other("snapshot capture capacity exhausted")),
        };
        let tree = match 守卫.请求() {
            Ok(()) => TreeCleanup::Unknown {
                reason: "process-tree exit has not been confirmed".into(),
            },
            Err(错误) => TreeCleanup::Failed {
                reason: 错误.to_string(),
            },
        };
        let (confirmed_snapshot_processes, snapshot_error) = match 快照 {
            Ok(句柄) => {
                let 数量 = 句柄.len();
                let mut 任务 = tokio::task::spawn_blocking(move || {
                    twinny_win_process::wait_for_known_processes(
                        &句柄,
                        截止.saturating_duration_since(tokio::time::Instant::now()),
                    )
                });
                let 结果 = tokio::time::timeout_at(截止, &mut 任务).await;
                if tokio::time::Instant::now() >= 截止 {
                    任务.abort();
                    (None, Some("snapshot wait timed out".into()))
                } else {
                    match 结果 {
                        Ok(Ok(Ok(()))) => (Some(数量), None),
                        Ok(Ok(Err(错误))) => (None, Some(错误.to_string())),
                        Ok(Err(错误)) => {
                            (None, Some(format!("snapshot wait task failed: {错误}")))
                        }
                        Err(_) => {
                            任务.abort();
                            (None, Some("snapshot wait timed out".into()))
                        }
                    }
                }
            }
            Err(错误) => (None, Some(错误.to_string())),
        };
        Windows清理结果 {
            tree,
            confirmed_snapshot_processes,
            snapshot_error,
        }
    })
}

impl ManagedProcess {
    pub(crate) fn spawn(command: Command) -> io::Result<Self> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

            let mut command = CommandWrap::from(command);
            command
                .wrap(CreationFlags(CREATE_NO_WINDOW))
                .wrap(KillOnDrop)
                .wrap(JobObject);
            let child = command.spawn()?;
            let process_id = child
                .id()
                .ok_or_else(|| io::Error::other("managed Windows process has no process ID"))?;
            let job_handle = job_object_handle(&child).ok_or_else(|| {
                io::Error::other("managed Windows process was not assigned to a Job Object")
            })?;
            let direct_process_handle = match DirectProcessHandle::open(process_id) {
                Ok(handle) => handle,
                Err(open_error) => match child.process_handle() {
                    Some(handle) => DirectProcessHandle::duplicate(handle).map_err(|duplicate_error| {
                        io::Error::other(format!(
                            "opening the direct child handle failed: {open_error}; duplicating the child-owned handle failed: {duplicate_error}"
                        ))
                    })?,
                    None => {
                        return Err(io::Error::other(format!(
                            "opening the direct child handle failed: {open_error}; child wrapper exposes no process handle"
                        )));
                    }
                },
            };
            Ok(Self {
                child,
                process_id: Some(process_id),
                cleanup_error: Arc::new(Mutex::new(None)),
                清理流程已推进: Arc::new(AtomicBool::new(false)),
                cleanup_report_in_progress: None,
                cleanup_report: None,
                #[cfg(test)]
                测试快照采集: None,
                #[cfg(windows)]
                清理回退已排队: Arc::new(AtomicBool::new(false)),
                回退完成: Arc::new(Mutex::new(None)),
                job_handle,
                direct_process_handle: Some(direct_process_handle),
            })
        }

        #[cfg(unix)]
        {
            let mut command = command;
            command.process_group(0);
            let child = command.spawn()?;
            let process_id = child.id();
            Ok(Self {
                child,
                process_id,
                cleanup_error: Arc::new(Mutex::new(None)),
                清理流程已推进: Arc::new(AtomicBool::new(false)),
                cleanup_report_in_progress: None,
                cleanup_report: None,
                #[cfg(windows)]
                清理回退已排队: Arc::new(AtomicBool::new(false)),
            })
        }

        #[cfg(not(any(unix, windows)))]
        {
            let child = command.spawn()?;
            let process_id = child.id();
            Ok(Self {
                child,
                process_id,
                cleanup_error: Arc::new(Mutex::new(None)),
                清理流程已推进: Arc::new(AtomicBool::new(false)),
                cleanup_report_in_progress: None,
                cleanup_report: None,
                #[cfg(windows)]
                清理回退已排队: Arc::new(AtomicBool::new(false)),
            })
        }
    }

    pub fn id(&self) -> Option<u32> {
        self.process_id
    }

    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        #[cfg(windows)]
        return self.child.stdin().take();
        #[cfg(not(windows))]
        return self.child.stdin.take();
    }

    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        #[cfg(windows)]
        return self.child.stdout().take();
        #[cfg(not(windows))]
        return self.child.stdout.take();
    }

    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        #[cfg(windows)]
        return self.child.stderr().take();
        #[cfg(not(windows))]
        return self.child.stderr.take();
    }

    pub fn try_wait(&mut self) -> Result<Option<ExitStatus>, ProcessWaitError> {
        let status = self.try_wait_root()?;
        #[cfg(windows)]
        if let Some(status) = status
            && self.清理回退已排队.load(Ordering::Acquire)
            && !self.清理流程已推进.load(Ordering::Acquire)
            && let Some(cleanup_error) = self.cleanup_error()
        {
            return Err(ProcessWaitError::Cleanup {
                status,
                cleanup_error,
            });
        }
        #[cfg(windows)]
        if status.is_some_and(|status| status.success())
            && !self.清理流程已推进.load(Ordering::Acquire)
        {
            if !job_is_empty(self.job_handle.as_handle())? {
                return Ok(None);
            }
            self.清理流程已推进.store(true, Ordering::Release);
        }
        if let Some(status) = status
            && (!status.success() || cfg!(unix))
            && !self.清理流程已推进.load(Ordering::Acquire)
            && !self.process_tree_cleanup_is_queued()
            && let Err(error) = self.start_kill()
        {
            let cleanup_error = error.to_string();
            self.record_cleanup_error(cleanup_error.clone());
            #[cfg(windows)]
            if let Err(schedule_error) = self
                .process_tree_termination_handle()
                .schedule_fallback(cleanup_error.clone())
            {
                self.record_cleanup_error(format!(
                    "{cleanup_error}; scheduling process cleanup failed: {schedule_error}"
                ));
            }
            return Err(ProcessWaitError::Cleanup {
                status,
                cleanup_error,
            });
        }
        #[cfg(windows)]
        if let Some(status) = status
            && self.清理回退已排队.load(Ordering::Acquire)
            && !self.清理流程已推进.load(Ordering::Acquire)
        {
            if let Some(cleanup_error) = self.cleanup_error() {
                return Err(ProcessWaitError::Cleanup {
                    status,
                    cleanup_error,
                });
            }
            return Ok(None);
        }
        Ok(status)
    }

    fn process_tree_cleanup_is_queued(&self) -> bool {
        #[cfg(windows)]
        {
            self.清理回退已排队.load(Ordering::Acquire)
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    /// 仅检查根进程；Windows 下 `try_wait` 还会等待作业对象中的进程。
    pub fn try_wait_root(&mut self) -> io::Result<Option<ExitStatus>> {
        #[cfg(windows)]
        return self.child.inner_mut().try_wait();
        #[cfg(unix)]
        {
            let status = self.child.try_wait()?;
            if status.is_some() && !self.清理流程已推进.load(Ordering::Acquire) {
                self.清理根进程退出后的进程组();
            }
            Ok(status)
        }
        #[cfg(not(any(unix, windows)))]
        return self.child.try_wait();
    }

    pub(crate) async fn wait_root(&mut self) -> io::Result<ExitStatus> {
        #[cfg(windows)]
        return self.child.inner_mut().wait().await;
        #[cfg(unix)]
        {
            let status = self.child.wait().await?;
            if !self.清理流程已推进.load(Ordering::Acquire) {
                self.清理根进程退出后的进程组();
            }
            Ok(status)
        }
        #[cfg(not(any(unix, windows)))]
        return self.child.wait().await;
    }

    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        let 根进程退出状态 = self.wait_root().await?;
        #[cfg(unix)]
        let 需要清理进程树 = !self.清理流程已推进.load(Ordering::Acquire);
        #[cfg(not(unix))]
        let 需要清理进程树 =
            !根进程退出状态.success() && !self.清理流程已推进.load(Ordering::Acquire);
        if 需要清理进程树 && let Err(error) = self.terminate_and_wait().await {
            let cleanup_error = error.to_string();
            self.record_cleanup_error(cleanup_error.clone());
            #[cfg(windows)]
            if let Err(schedule_error) = self
                .process_tree_termination_handle()
                .schedule_fallback(cleanup_error.clone())
            {
                self.record_cleanup_error(format!(
                    "{cleanup_error}; scheduling process cleanup failed: {schedule_error}"
                ));
            }
        }
        #[cfg(windows)]
        if (根进程退出状态.success() || self.cleanup_error().is_none())
            && let Err(error) = self.child.wait().await
        {
            self.record_cleanup_error(format!("waiting for the Job Object failed: {error}"));
        }
        Ok(根进程退出状态)
    }

    fn record_cleanup_error(&self, error: String) {
        if let Ok(mut cleanup_error) = self.cleanup_error.lock() {
            *cleanup_error = Some(error);
        }
    }

    fn clear_cleanup_error(&self) {
        if let Ok(mut cleanup_error) = self.cleanup_error.lock() {
            *cleanup_error = None;
        }
    }

    #[cfg(unix)]
    fn 清理根进程退出后的进程组(&self) {
        match terminate_process_tree(self.process_id) {
            Ok(()) => {
                self.清理流程已推进.store(true, Ordering::Release);
                self.clear_cleanup_error();
            }
            Err(error) => self.record_cleanup_error(error.to_string()),
        }
    }

    #[cfg(all(windows, test))]
    async fn 清理直接子进程回退(&mut self) -> io::Result<bool> {
        if let Some(process) = &self.direct_process_handle {
            return process
                .terminate_and_wait(Duration::from_secs(10))
                .map(|()| false);
        }

        if self.child.try_wait()?.is_none() {
            self.child.start_kill()?;
        }
        tokio::time::timeout(Duration::from_secs(10), self.child.wait())
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "direct child did not exit before the cleanup deadline",
                )
            })??;
        Ok(true)
    }

    /// Returns a process-tree cleanup failure observed while waiting, without losing the root exit status.
    pub fn cleanup_error(&self) -> Option<String> {
        self.cleanup_error
            .lock()
            .ok()
            .and_then(|error| error.clone())
    }

    /// Request cleanup at most once through this API and cache the bounded report.
    /// Cancellation retains the request and its original root-wait deadline for
    /// the next caller. Dropping this process cannot deliver a report.
    pub(crate) fn begin_cleanup(&mut self) {
        if self.cleanup_report.is_none() && self.cleanup_report_in_progress.is_none() {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            #[cfg(all(windows, test))]
            let 采集 = self.测试快照采集.take().unwrap_or_else(|| {
                Box::new(|作业| twinny_win_process::capture_known_job_processes(作业.as_handle()))
            });
            #[cfg(all(windows, not(test)))]
            let 采集 = |作业: JobObjectHandle| {
                twinny_win_process::capture_known_job_processes(作业.as_handle())
            };
            #[cfg(windows)]
            let 生命周期 = 启动_windows_清理(
                self.process_tree_termination_handle(),
                deadline,
                快照额度().clone(),
                采集,
            );
            #[cfg(not(windows))]
            let tree = match self.start_kill() {
                Ok(()) => TreeCleanup::Unknown {
                    reason: "process-tree exit has not been confirmed".to_owned(),
                },
                Err(error) => TreeCleanup::Failed {
                    reason: error.to_string(),
                },
            };
            #[cfg(windows)]
            let tree = TreeCleanup::Unknown {
                reason: "cleanup in progress".to_owned(),
            };
            self.cleanup_report_in_progress = Some(CleanupReportInProgress {
                deadline,
                tree,
                confirmed_snapshot_processes: None,
                snapshot_error: None,
                #[cfg(windows)]
                生命周期: Some(生命周期),
            });
        }
    }

    #[cfg(all(windows, test))]
    pub(crate) fn test_set_cleanup_capture<F>(&mut self, capture: F)
    where
        F: FnOnce(JobObjectHandle) -> io::Result<Vec<DirectProcessHandle>> + Send + 'static,
    {
        assert!(self.cleanup_report_in_progress.is_none());
        self.测试快照采集 = Some(Box::new(capture));
    }

    #[cfg(all(windows, test))]
    pub(crate) fn test_begin_cleanup_with_capture<F>(&mut self, capture: F)
    where
        F: FnOnce(JobObjectHandle) -> io::Result<Vec<DirectProcessHandle>> + Send + 'static,
    {
        assert!(self.cleanup_report_in_progress.is_none());
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let task = 启动_windows_清理(
            self.process_tree_termination_handle(),
            deadline,
            快照额度().clone(),
            capture,
        );
        self.cleanup_report_in_progress = Some(CleanupReportInProgress {
            deadline,
            tree: TreeCleanup::Unknown {
                reason: "cleanup in progress".into(),
            },
            confirmed_snapshot_processes: None,
            snapshot_error: None,
            生命周期: Some(task),
        });
    }

    pub async fn cleanup_report(&mut self) -> CleanupReport {
        if let Some(report) = &self.cleanup_report {
            return report.clone();
        }
        self.begin_cleanup();
        let deadline = self.cleanup_report_in_progress.as_ref().unwrap().deadline;
        #[cfg(windows)]
        if let Some(任务) = self
            .cleanup_report_in_progress
            .as_mut()
            .unwrap()
            .生命周期
            .as_mut()
        {
            let 结果 = (&mut *任务).await;
            let 状态 = self.cleanup_report_in_progress.as_mut().unwrap();
            状态.生命周期 = None;
            match 结果 {
                Ok(结果) => {
                    状态.tree = 结果.tree;
                    状态.snapshot_error = 结果.snapshot_error;
                    状态.confirmed_snapshot_processes = 结果.confirmed_snapshot_processes;
                }
                Err(错误) => {
                    状态.tree = TreeCleanup::Failed {
                        reason: format!("cleanup lifecycle task failed: {错误}"),
                    };
                }
            }
        }
        #[cfg(windows)]
        let 回退已排队 = self.process_tree_cleanup_is_queued();
        #[cfg(windows)]
        let 回退记录 = if 回退已排队 {
            let _ = tokio::time::timeout_at(deadline, async {
                while self
                    .回退完成
                    .try_lock()
                    .map(|记录| 记录.is_none())
                    .unwrap_or(true)
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await;
            self.回退完成.try_lock().ok().and_then(|记录| 记录.clone())
        } else {
            None
        };
        #[cfg(windows)]
        let 回退超时 = 回退已排队 && 回退记录.as_ref().is_none_or(|记录| 记录.时间 > deadline);
        // Wait only for the root here; Unix `wait_root` also starts group cleanup.
        let root_wait = async {
            #[cfg(windows)]
            return self.child.inner_mut().wait().await;
            #[cfg(not(windows))]
            return self.child.wait().await;
        };
        let (root_status, root_wait_error) =
            match tokio::time::timeout_at(deadline, root_wait).await {
                Ok(Ok(status)) => (Some(status), None),
                Ok(Err(error)) => (None, Some(error.to_string())),
                Err(_) => (None, Some("root process wait timed out".to_owned())),
            };
        let state = self.cleanup_report_in_progress.take().unwrap();
        let mut tree = state.tree;
        if let Some(reason) = self.cleanup_error() {
            tree = TreeCleanup::Failed { reason };
        }
        #[cfg(windows)]
        if let Some(错误) = 回退记录
            .as_ref()
            .filter(|记录| 记录.时间 <= deadline)
            .and_then(|记录| 记录.错误.as_ref())
        {
            tree = TreeCleanup::Failed {
                reason: 错误.clone(),
            };
        }
        #[cfg(windows)]
        if 回退超时 {
            let 超时 = "queued process-tree cleanup fallback result unknown at deadline";
            tree = TreeCleanup::Failed {
                reason: match tree {
                    TreeCleanup::Failed { reason } => format!("{reason}; {超时}"),
                    TreeCleanup::Unknown { .. } => 超时.to_owned(),
                },
            };
        }
        let report = CleanupReport {
            root_status,
            root_wait_error,
            prior_root_wait_error: None,
            tree,
            confirmed_snapshot_processes: state.confirmed_snapshot_processes,
            snapshot_error: state.snapshot_error,
        };
        self.cleanup_report = Some(report.clone());
        report
    }

    #[cfg(all(windows, test))]
    fn cleanup_report_request(&mut self, request: io::Result<()>) -> io::Result<()> {
        request.map_err(|error| {
            let fallback = self.process_tree_termination_handle().schedule_fallback(error.to_string());
            let detail = match fallback {
                Ok(()) => "tree fallback scheduled; tree exit is unknown".to_owned(),
                Err(schedule_error) => {
                    let root = self.child.start_kill();
                    format!("tree fallback scheduling failed: {schedule_error}; direct child termination: {root:?}; tree exit is unknown")
                }
            };
            io::Error::other(format!("Job termination failed: {error}; {detail}"))
        })
    }

    pub(crate) fn process_tree_termination_handle(&self) -> ProcessTreeTerminationHandle {
        ProcessTreeTerminationHandle {
            process_id: self.process_id,
            #[cfg(windows)]
            job_handle: Some(self.job_handle.clone()),
            #[cfg(windows)]
            direct_process_handle: self.direct_process_handle.clone(),
            cleanup_error: Arc::clone(&self.cleanup_error),
            清理流程已推进: Arc::clone(&self.清理流程已推进),
            #[cfg(windows)]
            清理回退已排队: Arc::clone(&self.清理回退已排队),
            #[cfg(windows)]
            回退完成: Arc::clone(&self.回退完成),
        }
    }

    pub fn start_kill(&mut self) -> io::Result<()> {
        if self.清理流程已推进.load(Ordering::Acquire) {
            return Ok(());
        }
        #[cfg(windows)]
        {
            let job_result = self.job_handle.terminate(1).map_err(io::Error::other);
            self.finish_start_kill(job_result)
        }
        #[cfg(unix)]
        {
            match terminate_process_tree(self.process_id) {
                Ok(()) => {
                    self.清理流程已推进.store(true, Ordering::Release);
                    self.clear_cleanup_error();
                    Ok(())
                }
                Err(group_error) => {
                    let cleanup_error = match self.child.start_kill() {
                        Ok(()) => format!(
                            "process group termination failed: {group_error}; direct child was terminated but descendant cleanup was not confirmed"
                        ),
                        Err(child_error) => format!(
                            "process group termination failed: {group_error}; direct child termination also failed: {child_error}"
                        ),
                    };
                    self.record_cleanup_error(cleanup_error.clone());
                    Err(io::Error::other(cleanup_error))
                }
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            self.child.start_kill()?;
            self.清理流程已推进.store(true, Ordering::Release);
            self.clear_cleanup_error();
            Ok(())
        }
    }

    #[cfg(windows)]
    fn finish_start_kill(&self, job_result: io::Result<()>) -> io::Result<()> {
        match job_result {
            Ok(()) => {
                self.清理流程已推进.store(true, Ordering::Release);
                self.clear_cleanup_error();
                Ok(())
            }
            Err(job_error) => {
                let process_tree = self.process_tree_termination_handle();
                process_tree
                    .schedule_fallback(job_error.to_string())
                    .map_err(|schedule_error| {
                        let error = format!(
                            "{job_error}; scheduling process cleanup failed: {schedule_error}"
                        );
                        self.record_cleanup_error(error.clone());
                        io::Error::other(error)
                    })
            }
        }
    }

    /// Compatibility root-status view; callers needing tree evidence must use `cleanup_report`.
    pub async fn terminate_and_wait(&mut self) -> Result<ExitStatus, ProcessError> {
        let report = self.cleanup_report().await;
        if let TreeCleanup::Failed { reason } = report.tree {
            return Err(ProcessError::ProcessTreeTermination(reason));
        }
        if let Some(status) = report.root_status {
            return Ok(status);
        }
        #[cfg(windows)]
        let 已观察状态 = self.child.inner_mut().try_wait();
        #[cfg(not(windows))]
        let 已观察状态 = self.child.try_wait();
        if let Ok(Some(status)) = 已观察状态 {
            return Ok(status);
        }
        Err(ProcessError::ProcessTreeTermination(
            已观察状态
                .err()
                .map(|error| error.to_string())
                .unwrap_or_else(|| {
                    report
                        .root_wait_error
                        .unwrap_or_else(|| "root status unavailable".to_owned())
                }),
        ))
    }

    #[cfg(all(windows, test))]
    async fn 清理受管_windows_子进程树(&self) -> io::Result<()> {
        let Some(root_process) = &self.direct_process_handle else {
            return Err(io::Error::other(
                "root process identity is unavailable; skipping PID-based taskkill",
            ));
        };
        if root_process.has_exited()? {
            return Err(io::Error::other(
                "root process exited; skipping PID-based taskkill",
            ));
        }
        if !root_process.is_in_job(self.job_handle.as_handle())? {
            return Err(io::Error::other(
                "root process is no longer in its managed Job Object; skipping PID-based taskkill",
            ));
        }
        清理_windows_子进程树(self.process_id).await
    }
}

#[cfg(all(windows, test))]
async fn 清理_windows_子进程树(进程编号: Option<u32>) -> io::Result<()> {
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let 进程编号 = 获取_windows_进程编号(进程编号)?;
    let mut command = Command::new(windows_taskkill_exe()?);
    command
        .args(["/PID", &进程编号.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = CommandWrap::from(command)
        .wrap(CreationFlags(CREATE_NO_WINDOW))
        .wrap(KillOnDrop)
        .spawn()?;
    match tokio::time::timeout(Duration::from_secs(10), child.wait()).await {
        Ok(Ok(status)) if status.success() => Ok(()),
        Ok(Ok(status)) => Err(io::Error::other(format!(
            "taskkill exited with status {status}"
        ))),
        Ok(Err(error)) => Err(error),
        Err(_) => match child.start_kill() {
            Err(kill_error) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("taskkill exceeded its deadline and could not be stopped: {kill_error}"),
            )),
            Ok(()) => match tokio::time::timeout(Duration::from_secs(1), child.wait()).await {
                Ok(Ok(_)) => Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "taskkill exceeded its 10-second deadline",
                )),
                Ok(Err(回收错误)) => Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("taskkill exceeded its deadline and reaping failed: {回收错误}"),
                )),
                Err(_) => Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "taskkill exceeded its deadline and did not exit after termination",
                )),
            },
        },
    }
}

#[cfg(windows)]
pub(crate) fn 同步清理_windows_子进程树(进程编号: Option<u32>) -> io::Result<()> {
    同步运行_windows_taskkill(进程编号, true)
}

#[cfg(windows)]
#[cfg(test)]
fn 同步清理_windows_根进程(进程编号: Option<u32>) -> io::Result<()> {
    同步运行_windows_taskkill(进程编号, false)
}

#[cfg(windows)]
fn 同步运行_windows_taskkill(
    进程编号: Option<u32>, 包含子进程: bool
) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let 进程编号 = 获取_windows_进程编号(进程编号)?;
    let mut args = vec!["/PID".to_owned(), 进程编号.to_string()];
    if 包含子进程 {
        args.push("/T".to_owned());
    }
    args.push("/F".to_owned());
    let mut child = std::process::Command::new(windows_taskkill_exe()?)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait()? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => {
                return Err(io::Error::other(format!(
                    "taskkill exited with status {status}"
                )));
            }
            None if Instant::now() >= deadline => {
                child.kill().map_err(|error| {
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("taskkill exceeded its deadline and could not be stopped: {error}"),
                    )
                })?;
                let reap_deadline = Instant::now() + Duration::from_secs(1);
                loop {
                    match child.try_wait() {
                        Ok(Some(_)) => {
                            return Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "taskkill exceeded its deadline",
                            ));
                        }
                        Ok(None) if Instant::now() < reap_deadline => {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        Ok(None) => {
                            return Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "taskkill did not exit after termination",
                            ));
                        }
                        Err(error) => {
                            return Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                format!("taskkill termination check failed: {error}"),
                            ));
                        }
                    }
                }
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

#[cfg(windows)]
fn 获取_windows_进程编号(进程编号: Option<u32>) -> io::Result<u32> {
    进程编号.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "managed process has no Windows process ID",
        )
    })
}

#[cfg(windows)]
fn windows_taskkill_exe() -> io::Result<PathBuf> {
    let system_root = std::env::var_os("SystemRoot")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "SystemRoot is not configured"))?;
    Ok(PathBuf::from(system_root)
        .join("System32")
        .join("taskkill.exe"))
}

impl Drop for ManagedProcess {
    fn drop(&mut self) {
        #[cfg(unix)]
        if self.清理流程已推进.load(Ordering::Acquire) {
            return;
        }
        let termination = self.process_tree_termination_handle();
        termination.terminate_or_schedule_fallback();
        #[cfg(unix)]
        if self.cleanup_error().is_some() {
            // Preserve the direct-child fallback if process-group termination fails during Drop.
            let _ = self.child.start_kill();
        }
    }
}

#[cfg(windows)]
fn job_object_handle(child: &WrappedChild) -> Option<JobObjectHandle> {
    use std::any::Any;

    (child.as_ref() as &dyn Any)
        .downcast_ref::<JobObjectChild>()
        .map(|child| child.job_handle().clone())
}

#[cfg(unix)]
pub(crate) fn terminate_process_tree(process_id: Option<u32>) -> io::Result<()> {
    let Some(process_id) = process_id else {
        return Ok(());
    };
    let process_group = i32::try_from(process_id)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "process ID is out of range"))?;
    match kill(Pid::from_raw(-process_group), Some(Signal::SIGKILL)) {
        Ok(()) | Err(nix::errno::Errno::ESRCH) => Ok(()),
        Err(error) => Err(io::Error::from(error)),
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    #[cfg(windows)]
    use tokio::io::AsyncWriteExt;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

    #[cfg(windows)]
    use super::同步清理_windows_根进程;
    use super::{ProcessSpec, ShellCommand, ShellFlavor};
    #[cfg(windows)]
    use std::os::windows::io::AsHandle;
    #[cfg(windows)]
    use twinny_win_process::{DirectProcessHandle, terminate_job_processes};

    fn test_directory() -> PathBuf {
        static 计数: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "Twinny 测试 {}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            计数.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ))
    }

    async fn read_descendant_pid<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R) -> u32 {
        let mut line = String::new();
        let bytes = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
            .await
            .expect("timed out waiting for the descendant process ID")
            .expect("failed to read the descendant process ID");
        assert!(
            bytes > 0,
            "the child closed stdout before writing its process ID"
        );
        line.trim()
            .parse()
            .expect("the child wrote an invalid process ID")
    }

    #[cfg(windows)]
    async fn assert_windows_process_exits(process_id: u32) {
        let script = format!(
            "$deadline = [Diagnostics.Stopwatch]::StartNew(); while ($deadline.Elapsed.TotalSeconds -lt 5) {{ if (-not (Get-Process -Id {process_id} -ErrorAction SilentlyContinue)) {{ exit 0 }}; Start-Sleep -Milliseconds 50 }}; exit 1"
        );
        let mut 后代进程检查 = ShellCommand::new("pwsh.exe", ShellFlavor::PowerShell)
            .spawn(&script, Path::new("."))
            .await
            .unwrap();
        let status = tokio::time::timeout(Duration::from_secs(7), 后代进程检查.wait())
            .await
            .expect("descendant process exit probe timed out")
            .unwrap();
        assert!(
            status.success(),
            "descendant process {process_id} is still running"
        );
    }

    #[cfg(unix)]
    async fn assert_unix_process_exits(process_id: u32) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let status = std::process::Command::new("ps")
                    .args(["-o", "stat=", "-p", &process_id.to_string()])
                    .output()
                    .expect("ps should inspect the descendant process");
                let state = String::from_utf8_lossy(&status.stdout);
                if state.trim().is_empty() || state.trim_start().starts_with('Z') {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("descendant process remained active after root wait cleanup");
    }

    #[test]
    fn builds_native_shell_arguments_without_joining_user_arguments() {
        let cases = [
            (
                ShellFlavor::PowerShell,
                vec!["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"],
            ),
            (ShellFlavor::Cmd, vec!["/D", "/S", "/C"]),
            (ShellFlavor::GitBash, vec!["--noprofile", "--norc", "-c"]),
            (ShellFlavor::Posix, vec!["-lc"]),
        ];

        for (flavor, prefix) in cases {
            let command = ShellCommand::new("shell.exe", flavor);
            let arguments = command.arguments("Write-Output '项目 路径'");
            assert_eq!(
                arguments,
                prefix
                    .into_iter()
                    .map(std::ffi::OsString::from)
                    .chain(std::iter::once(std::ffi::OsString::from(
                        "Write-Output '项目 路径'",
                    )))
                    .collect::<Vec<_>>()
            );
        }
    }

    #[tokio::test]
    async fn process_spec_preserves_arguments_environment_and_unicode_directory() {
        let directory = test_directory();
        std::fs::create_dir_all(&directory).unwrap();

        #[cfg(windows)]
        let process = {
            let script = directory.join("读取 参数.ps1");
            std::fs::write(
                &script,
                "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); [Console]::Out.Write($args[0] + '|' + $env:TWINNY_TEST_VALUE + '|' + [Environment]::CurrentDirectory)",
            )
            .unwrap();
            ProcessSpec::new("pwsh.exe", &directory)
                .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-File"])
                .arg(script.as_os_str())
                .arg("参数 含空格")
                .env("TWINNY_TEST_VALUE", "环境 含 Unicode λ")
                .spawn()
                .unwrap()
        };

        #[cfg(unix)]
        let process = ProcessSpec::new("sh", &directory)
            .args([
                "-c",
                "printf '%s|%s|%s' \"$1\" \"$TWINNY_TEST_VALUE\" \"$PWD\"",
                "twinny-test",
            ])
            .arg("参数 含空格")
            .env("TWINNY_TEST_VALUE", "环境 含 Unicode λ")
            .spawn()
            .unwrap();

        let mut process = process;
        let mut stdout = process.take_stdout().unwrap();
        let mut output = Vec::new();
        stdout.read_to_end(&mut output).await.unwrap();
        let status = process.wait().await.unwrap();
        let output = String::from_utf8(output).unwrap();
        let mut output_fields = output.splitn(3, '|');

        assert!(status.success());
        assert_eq!(output_fields.next(), Some("参数 含空格"));
        assert_eq!(output_fields.next(), Some("环境 含 Unicode λ"));
        let 实际工作目录 = Path::new(output_fields.next().unwrap());
        assert_eq!(
            std::fs::canonicalize(实际工作目录).unwrap(),
            std::fs::canonicalize(&directory).unwrap()
        );
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn shell_process_preserves_output_streams_and_exit_code() {
        #[cfg(windows)]
        let (shell, script) = (
            ShellCommand::new("pwsh.exe", ShellFlavor::PowerShell),
            "[Console]::Out.Write('stdout|' + $env:TWINNY_TEST_VALUE); [Console]::Error.Write('stderr'); exit 17",
        );
        #[cfg(not(windows))]
        let (shell, script) = (
            ShellCommand::new("sh", ShellFlavor::Posix),
            "printf 'stdout|%s' \"$TWINNY_TEST_VALUE\"; printf stderr >&2; exit 17",
        );

        let mut process = shell
            .spawn_with_env(script, Path::new("."), [("TWINNY_TEST_VALUE", "env")])
            .await
            .unwrap();
        let mut stdout = process.take_stdout().unwrap();
        let mut stderr = process.take_stderr().unwrap();
        let mut stdout_bytes = Vec::new();
        let mut stderr_bytes = Vec::new();
        stdout.read_to_end(&mut stdout_bytes).await.unwrap();
        stderr.read_to_end(&mut stderr_bytes).await.unwrap();
        let status = process.wait().await.unwrap();

        assert_eq!(stdout_bytes, b"stdout|env");
        assert_eq!(stderr_bytes, b"stderr");
        assert_eq!(status.code(), Some(17));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn cmd_runs_a_quoted_script_path_with_environment() {
        let directory = test_directory();
        std::fs::create_dir_all(&directory).unwrap();
        let script = directory.join("script with spaces.cmd");
        std::fs::write(
            &script,
            "@if \"%TWINNY_TEST_VALUE%\"==\"present\" exit /b 23\r\n@exit /b 1\r\n",
        )
        .unwrap();
        let command = format!("call \"{}\"", script.display());
        let mut process = ShellCommand::new("cmd.exe", ShellFlavor::Cmd)
            .spawn_with_env(&command, &directory, [("TWINNY_TEST_VALUE", "present")])
            .await
            .unwrap();
        let status = process.wait().await.unwrap();

        assert_eq!(status.code(), Some(23));
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn cmd_runs_a_direct_quoted_script_path_and_quoted_argument() {
        let directory = test_directory();
        std::fs::create_dir_all(&directory).unwrap();
        let script_path = directory.join("direct command with spaces.cmd");
        std::fs::write(
            &script_path,
            "@echo off\r\n@chcp 65001 >NUL\r\necho(%~1\r\n",
        )
        .unwrap();
        let command = format!(
            "\"{}\" \"中文 quoted argument with spaces\"",
            script_path.display()
        );
        let mut process = ShellCommand::new("cmd.exe", ShellFlavor::Cmd)
            .spawn(&command, &directory)
            .await
            .unwrap();
        let mut stdout = process.take_stdout().unwrap();
        let mut output = Vec::new();
        stdout.read_to_end(&mut output).await.unwrap();
        let status = process.wait().await.unwrap();

        assert!(status.success());
        assert_eq!(output, "中文 quoted argument with spaces\r\n".as_bytes());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn git_bash保留环境变量和带空格参数() {
        let git_bash路径 = std::env::var_os("TWINNY_TEST_GIT_BASH")
            .map(PathBuf::from)
            .or_else(|| {
                [
                    std::env::var_os("ProgramFiles").map(PathBuf::from),
                    std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
                ]
                .into_iter()
                .flatten()
                .flat_map(|root| {
                    [
                        root.join("Git/bin/bash.exe"),
                        root.join("Programs/Git/bin/bash.exe"),
                    ]
                })
                .find(|candidate| candidate.is_file())
            })
            .expect("Set TWINNY_TEST_GIT_BASH or install Git for Windows for this test");
        assert!(
            git_bash路径.is_absolute(),
            "Git Bash test path must be absolute"
        );
        assert!(git_bash路径.is_file(), "Git Bash test path must exist");
        let mut 子进程 = ShellCommand::new(git_bash路径, ShellFlavor::GitBash)
            .spawn_with_env(
                "test \"$TWINNY_TEST_VALUE\" = present && printf '%s' \"test value with spaces\"",
                Path::new("."),
                [("TWINNY_TEST_VALUE", "present")],
            )
            .await
            .unwrap();
        let mut stdout = 子进程.take_stdout().unwrap();
        let mut 输出 = Vec::new();
        stdout.read_to_end(&mut 输出).await.unwrap();
        let mut stderr = 子进程.take_stderr().unwrap();
        let mut 错误输出 = Vec::new();
        stderr.read_to_end(&mut 错误输出).await.unwrap();
        let status = 子进程.wait().await.unwrap();

        assert!(
            status.success(),
            "Git Bash exited with {status}; stdout: {}; stderr: {}",
            String::from_utf8_lossy(&输出),
            String::from_utf8_lossy(&错误输出)
        );
        assert_eq!(输出, b"test value with spaces");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows子进程完成执行并保留输出() {
        let mut 子进程 = ShellCommand::new("pwsh.exe", ShellFlavor::PowerShell)
            .spawn(
                "[Console]::Out.Write('started'); ping.exe -n 5 127.0.0.1 > $null; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; [Console]::Out.Write('done')",
                Path::new("."),
            )
            .await
            .unwrap();
        let mut stdout = 子进程.take_stdout().unwrap();
        let mut 输出 = Vec::new();
        stdout.read_to_end(&mut 输出).await.unwrap();
        let status = 子进程.wait().await.unwrap();

        assert!(status.success());
        assert_eq!(输出, b"starteddone");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_shell_读取标准输入并回显到标准输出() {
        let mut 子进程 = ShellCommand::new("pwsh.exe", ShellFlavor::PowerShell)
            .spawn(
                "$line = [Console]::In.ReadLine(); [Console]::Out.Write($line)",
                Path::new("."),
            )
            .await
            .unwrap();
        let mut 标准输入 = 子进程.take_stdin().unwrap();
        标准输入.write_all(b"stdin input\n").await.unwrap();
        标准输入.shutdown().await.unwrap();

        let mut 标准输出 = 子进程.take_stdout().unwrap();
        let mut 输出 = Vec::new();
        标准输出.read_to_end(&mut 输出).await.unwrap();
        assert!(子进程.wait().await.unwrap().success());
        assert_eq!(输出, b"stdin input");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 阻塞快照取消后按原期限终止并忽略迟到结果() {
        let mut 进程 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 60",
            ])
            .spawn()
            .unwrap();
        let 根 = 进程.direct_process_handle.as_ref().unwrap().clone();
        let (开始, 等待开始) = tokio::sync::oneshot::channel();
        let (放行, 等待放行) = std::sync::mpsc::channel();
        let 截止 = tokio::time::Instant::now() + Duration::from_millis(500);
        let 生命周期 = super::启动_windows_清理(
            进程.process_tree_termination_handle(),
            截止,
            std::sync::Arc::new(tokio::sync::Semaphore::new(1)),
            move |作业| {
                let _ = 开始.send(());
                等待放行.recv_timeout(Duration::from_secs(20)).unwrap();
                twinny_win_process::capture_known_job_processes(作业.as_handle())
            },
        );
        进程.cleanup_report_in_progress = Some(super::CleanupReportInProgress {
            deadline: 截止,
            tree: super::TreeCleanup::Unknown {
                reason: "pending".into(),
            },
            confirmed_snapshot_processes: None,
            snapshot_error: None,
            生命周期: Some(生命周期),
        });
        tokio::time::timeout(Duration::from_secs(10), 等待开始)
            .await
            .unwrap()
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(40), 进程.cleanup_report())
                .await
                .is_err()
        );
        assert_eq!(
            进程.cleanup_report_in_progress.as_ref().unwrap().deadline,
            截止
        );
        assert!(!根.has_exited().unwrap());
        tokio::time::timeout(Duration::from_secs(10), async {
            while !根.has_exited().unwrap() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let 报告 = 进程.cleanup_report().await;
        assert!(matches!(报告.tree, super::TreeCleanup::Unknown { .. }));
        assert_eq!(报告.confirmed_snapshot_processes, None);
        assert!(
            报告
                .snapshot_error
                .as_deref()
                .unwrap()
                .contains("snapshot capture timed out")
        );
        放行.send(()).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(进程.cleanup_report().await, 报告);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 迟到采集占用额度时新清理跳过采集并终止() {
        let 额度 = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let 首个 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 60",
            ])
            .spawn()
            .unwrap();
        let 第二个 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 60",
            ])
            .spawn()
            .unwrap();
        let 第二根 = 第二个.direct_process_handle.as_ref().unwrap().clone();
        let (开始, 等待开始) = tokio::sync::oneshot::channel();
        let (放行, 等待放行) = std::sync::mpsc::channel();
        let 首次 = super::启动_windows_清理(
            首个.process_tree_termination_handle(),
            tokio::time::Instant::now() + Duration::from_millis(200),
            额度.clone(),
            move |_作业| {
                let _ = 开始.send(());
                等待放行.recv_timeout(Duration::from_secs(5)).unwrap();
                Err(std::io::Error::other("late capture"))
            },
        );
        等待开始.await.unwrap();
        let 首次结果 = 首次.await.unwrap();
        assert!(首次结果.snapshot_error.unwrap().contains("timed out"));
        assert_eq!(额度.available_permits(), 0);
        let 第二次 = super::启动_windows_清理(
            第二个.process_tree_termination_handle(),
            tokio::time::Instant::now() + Duration::from_secs(2),
            额度.clone(),
            move |_作业| panic!("exhausted capacity must not start a capture"),
        );
        let 结果 = 第二次.await.unwrap();
        assert!(结果.snapshot_error.unwrap().contains("capacity exhausted"));
        assert!(matches!(结果.tree, super::TreeCleanup::Unknown { .. }));
        tokio::time::timeout(Duration::from_secs(2), async {
            while !第二根.has_exited().unwrap() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        放行.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while 额度.available_permits() != 1 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 截止后才恢复轮询不接受已完成的迟到快照() {
        let 进程 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 60",
            ])
            .spawn()
            .unwrap();
        let (开始, 等待开始) = tokio::sync::oneshot::channel();
        let 任务 = super::启动_windows_清理(
            进程.process_tree_termination_handle(),
            tokio::time::Instant::now() + Duration::from_millis(150),
            std::sync::Arc::new(tokio::sync::Semaphore::new(1)),
            move |作业| {
                let _ = 开始.send(());
                std::thread::sleep(Duration::from_millis(30));
                twinny_win_process::capture_known_job_processes(作业.as_handle())
            },
        );
        等待开始.await.unwrap();
        std::thread::sleep(Duration::from_millis(250));
        let 结果 = 任务.await.unwrap();
        assert_eq!(结果.confirmed_snapshot_processes, None);
        assert!(
            结果
                .snapshot_error
                .unwrap()
                .contains("snapshot capture timed out")
        );
        assert!(matches!(结果.tree, super::TreeCleanup::Unknown { .. }));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 快照采集失败仍终止真实作业() {
        let 进程 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 60",
            ])
            .spawn()
            .unwrap();
        let 根 = 进程.direct_process_handle.as_ref().unwrap().clone();
        let 结果 = super::启动_windows_清理(
            进程.process_tree_termination_handle(),
            tokio::time::Instant::now() + Duration::from_secs(2),
            std::sync::Arc::new(tokio::sync::Semaphore::new(1)),
            |_作业| Err(std::io::Error::other("injected capture failure")),
        )
        .await
        .unwrap();
        assert!(
            结果
                .snapshot_error
                .unwrap()
                .contains("injected capture failure")
        );
        assert!(matches!(结果.tree, super::TreeCleanup::Unknown { .. }));
        tokio::time::timeout(Duration::from_secs(2), async {
            while !根.has_exited().unwrap() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 清理任务尚未轮询即被中止也请求终止() {
        let 进程 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 60",
            ])
            .spawn()
            .unwrap();
        let 根 = 进程.direct_process_handle.as_ref().unwrap().clone();
        let 生命周期 = super::启动_windows_清理(
            进程.process_tree_termination_handle(),
            tokio::time::Instant::now() + Duration::from_secs(5),
            std::sync::Arc::new(tokio::sync::Semaphore::new(1)),
            |_作业| panic!("unpolled task must not start capture"),
        );
        生命周期.abort();
        assert!(生命周期.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(3), async {
            while !根.has_exited().unwrap() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 清理生命周期被中止时仍请求终止作业() {
        let 进程 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 60",
            ])
            .spawn()
            .unwrap();
        let 根 = 进程.direct_process_handle.as_ref().unwrap().clone();
        let (开始, 等待开始) = tokio::sync::oneshot::channel();
        let (放行, 等待放行) = std::sync::mpsc::channel();
        let 生命周期 = super::启动_windows_清理(
            进程.process_tree_termination_handle(),
            tokio::time::Instant::now() + Duration::from_secs(5),
            super::快照额度().clone(),
            move |_作业| {
                let _ = 开始.send(());
                等待放行.recv_timeout(Duration::from_secs(5)).unwrap();
                Err(std::io::Error::other("late capture"))
            },
        );
        等待开始.await.unwrap();
        生命周期.abort();
        assert!(生命周期.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(3), async {
            while !根.has_exited().unwrap() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        放行.send(()).unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 作业快照后创建的后代不在已捕获句柄中() {
        let mut 进程 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command",
                "[Console]::Out.WriteLine('ready'); $null=[Console]::In.ReadLine(); $info=[Diagnostics.ProcessStartInfo]::new('pwsh.exe'); $info.UseShellExecute=$false; $info.CreateNoWindow=$true; foreach ($arg in @('-NoLogo','-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 60')) { $info.ArgumentList.Add($arg) }; $child=[Diagnostics.Process]::Start($info); [Console]::Out.WriteLine($child.Id); Start-Sleep -Seconds 60"])
            .spawn().unwrap();
        let mut 输出 = BufReader::new(进程.take_stdout().unwrap());
        let mut 就绪 = String::new();
        tokio::time::timeout(Duration::from_secs(5), 输出.read_line(&mut 就绪))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(就绪.trim(), "ready");
        let 快照 =
            twinny_win_process::capture_known_job_processes(进程.job_handle.as_handle()).unwrap();
        let 根编号 = 进程.id().unwrap();
        let 已捕获编号: Vec<_> = 快照.iter().map(|句柄| 句柄.process_id().unwrap()).collect();
        assert!(已捕获编号.contains(&根编号));
        进程
            .take_stdin()
            .unwrap()
            .write_all(b"start\n")
            .await
            .unwrap();
        let 后代编号 = read_descendant_pid(&mut 输出).await;
        assert!(!已捕获编号.contains(&后代编号));
        let 后代 = DirectProcessHandle::open(后代编号).unwrap();
        assert!(后代.is_in_job(进程.job_handle.as_handle()).unwrap());
        assert!(!后代.has_exited().unwrap());
        let 新快照 =
            twinny_win_process::capture_known_job_processes(进程.job_handle.as_handle()).unwrap();
        assert!(
            新快照
                .iter()
                .any(|句柄| 句柄.process_id().unwrap() == 后代编号)
        );
        let 报告 = 进程.cleanup_report().await;
        assert!(matches!(报告.tree, super::TreeCleanup::Unknown { .. }));
        assert!(后代.has_exited().unwrap());
        twinny_win_process::wait_for_known_processes(&快照, Duration::from_secs(2)).unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 清理报告等待捕获的真实后代句柄但不确认整树() {
        let mut 进程 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command",
                "$info=[Diagnostics.ProcessStartInfo]::new('pwsh.exe'); $info.UseShellExecute=$false; $info.CreateNoWindow=$true; foreach ($arg in @('-NoLogo','-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 60')) { $info.ArgumentList.Add($arg) }; $child=[Diagnostics.Process]::Start($info); [Console]::Out.WriteLine($child.Id); Start-Sleep -Seconds 60"])
            .spawn().unwrap();
        let mut 输出 = BufReader::new(进程.take_stdout().unwrap());
        let 后代 = DirectProcessHandle::open(read_descendant_pid(&mut 输出).await).unwrap();
        assert!(!后代.has_exited().unwrap());
        assert!(后代.is_in_job(进程.job_handle.as_handle()).unwrap());
        let 报告 = 进程.cleanup_report().await;
        assert!(
            报告
                .confirmed_snapshot_processes
                .is_some_and(|数量| 数量 >= 2)
        );
        assert_eq!(报告.snapshot_error, None);
        assert!(报告.root_status.is_some());
        assert!(后代.has_exited().unwrap());
        assert!(matches!(报告.tree, super::TreeCleanup::Unknown { .. }));
        assert_eq!(进程.cleanup_report().await, 报告);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 清理报告的作业终止失败仍发起树回退并保留失败() {
        let mut 进程 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command",
                "$info=[Diagnostics.ProcessStartInfo]::new('pwsh.exe'); $info.UseShellExecute=$false; $info.CreateNoWindow=$true; foreach ($arg in @('-NoLogo','-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 60')) { $info.ArgumentList.Add($arg) }; $child=[Diagnostics.Process]::Start($info); [Console]::Out.WriteLine($child.Id); Start-Sleep -Seconds 60"])
            .spawn().unwrap();
        let mut 输出 = BufReader::new(进程.take_stdout().unwrap());
        let 后代 = DirectProcessHandle::open(read_descendant_pid(&mut 输出).await).unwrap();
        assert!(!后代.has_exited().unwrap());
        let 错误 = 进程
            .cleanup_report_request(Err(std::io::Error::other("injected Job failure")))
            .unwrap_err();
        assert!(错误.to_string().contains("fallback scheduled"));
        进程.cleanup_report_in_progress = Some(super::CleanupReportInProgress {
            deadline: tokio::time::Instant::now() + Duration::from_secs(20),
            tree: super::TreeCleanup::Failed {
                reason: 错误.to_string(),
            },
            confirmed_snapshot_processes: None,
            snapshot_error: None,
            生命周期: None,
        });
        let 报告 = 进程.cleanup_report().await;
        assert!(
            matches!(&报告.tree, super::TreeCleanup::Failed { reason } if reason.contains("injected Job failure"))
        );
        assert!(后代.has_exited().unwrap());
        assert_eq!(进程.cleanup_report().await, 报告);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 清理报告保留真实根状态并缓存未知() {
        let mut 进程 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "exit 7",
            ])
            .spawn()
            .unwrap();
        let 状态 = 进程.wait_root().await.unwrap();
        assert_eq!(状态.code(), Some(7));
        let 报告 = 进程.cleanup_report().await;
        assert_eq!(报告.root_status, Some(状态));
        assert_eq!(报告.root_wait_error, None);
        assert!(matches!(报告.tree, super::TreeCleanup::Unknown { .. }));
        assert_eq!(进程.cleanup_report().await, 报告);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 根进程迟于清理报告退出时兼容入口返回实际状态() {
        let mut 进程 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "exit 7",
            ])
            .spawn()
            .unwrap();
        let 报告 = super::CleanupReport {
            root_status: None,
            root_wait_error: Some("root process wait timed out".to_owned()),
            prior_root_wait_error: None,
            tree: super::TreeCleanup::Unknown {
                reason: "unknown".to_owned(),
            },
            confirmed_snapshot_processes: None,
            snapshot_error: None,
        };
        进程.cleanup_report = Some(报告.clone());
        assert_eq!(进程.wait_root().await.unwrap().code(), Some(7));
        assert_eq!(进程.terminate_and_wait().await.unwrap().code(), Some(7));
        assert_eq!(进程.cleanup_report().await, 报告);
    }

    #[cfg(windows)]
    async fn 限时等待回退测试根进程(
        进程: &mut super::ManagedProcess,
    ) -> std::process::ExitStatus {
        match tokio::time::timeout(Duration::from_secs(10), 进程.wait_root()).await {
            Ok(结果) => 结果.expect("fixture root wait failed"),
            Err(_) => {
                let 终止 = 进程.start_kill();
                let 回收 =
                    tokio::time::timeout(Duration::from_secs(10), 进程.child.inner_mut().wait())
                        .await;
                panic!("fixture root wait timed out; termination: {终止:?}; root reap: {回收:?}");
            }
        }
    }

    #[cfg(windows)]
    async fn 验证回退完成时间(截止前: bool) {
        use std::sync::atomic::Ordering;

        let mut 进程 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "exit 7",
            ])
            .spawn()
            .unwrap();
        let 状态 = 限时等待回退测试根进程(&mut 进程).await;
        进程.清理回退已排队.store(true, Ordering::Release);
        进程.清理流程已推进.store(false, Ordering::Release);
        let 截止 = tokio::time::Instant::now() + Duration::from_millis(350);
        进程.cleanup_report_in_progress = Some(super::CleanupReportInProgress {
            deadline: 截止,
            tree: super::TreeCleanup::Unknown {
                reason: "unconfirmed".into(),
            },
            confirmed_snapshot_processes: None,
            snapshot_error: None,
            生命周期: None,
        });
        let 终止 = 进程.process_tree_termination_handle();
        let (开始, 等待开始) = std::sync::mpsc::channel();
        let 回退 = std::thread::spawn(move || {
            等待开始.recv_timeout(Duration::from_secs(5)).unwrap();
            if !截止前 {
                std::thread::sleep(
                    截止.saturating_duration_since(tokio::time::Instant::now())
                        + Duration::from_millis(30),
                );
            }
            终止.清理流程已推进.store(true, Ordering::Release);
            终止.发布回退完成(None).unwrap()
        });
        let mut 等待 = Box::pin(进程.cleanup_report());
        tokio::select! {
            _ = &mut 等待 => panic!("fallback has not completed"),
            _ = tokio::time::sleep(Duration::from_millis(20)) => {}
        }
        开始.send(()).unwrap();
        let 时间 = 回退.join().unwrap();
        assert_eq!(时间 <= 截止, 截止前);
        if 截止前 {
            std::thread::sleep(
                截止.saturating_duration_since(tokio::time::Instant::now())
                    + Duration::from_millis(30),
            );
        }
        let 报告 = 等待.await;
        assert_eq!(报告.root_status, Some(状态));
        if 截止前 {
            assert!(matches!(报告.tree, super::TreeCleanup::Unknown { .. }));
            assert_eq!(进程.terminate_and_wait().await.unwrap(), 状态);
        } else {
            assert!(
                matches!(&报告.tree, super::TreeCleanup::Failed { reason } if reason.contains("fallback result unknown at deadline"))
            );
            assert!(进程.terminate_and_wait().await.is_err());
        }
        assert_eq!(进程.cleanup_report().await, 报告);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 截止时发布锁被占用则结果未知且迟到发布不改变报告() {
        use std::sync::atomic::Ordering;
        let mut 进程 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "exit 7",
            ])
            .spawn()
            .unwrap();
        let 状态 = 限时等待回退测试根进程(&mut 进程).await;
        进程.清理回退已排队.store(true, Ordering::Release);
        let 截止 = tokio::time::Instant::now() + Duration::from_millis(200);
        进程.cleanup_report_in_progress = Some(super::CleanupReportInProgress {
            deadline: 截止,
            tree: super::TreeCleanup::Unknown {
                reason: "unconfirmed".into(),
            },
            confirmed_snapshot_processes: None,
            snapshot_error: None,
            生命周期: None,
        });
        let 共享 = 进程.回退完成.clone();
        let (进入, 已进入) = tokio::sync::oneshot::channel();
        let (放行, 等待) = std::sync::mpsc::channel();
        let 线程 = std::thread::spawn(move || {
            let mut 锁 = 共享.lock().unwrap();
            let _ = 进入.send(());
            等待.recv_timeout(Duration::from_secs(5)).unwrap();
            *锁 = Some(super::回退完成记录 {
                时间: tokio::time::Instant::now(),
                错误: None,
            });
        });
        已进入.await.unwrap();
        let 报告 = tokio::time::timeout(Duration::from_secs(2), 进程.cleanup_report())
            .await
            .unwrap();
        assert_eq!(报告.root_status, Some(状态));
        assert!(
            matches!(&报告.tree, super::TreeCleanup::Failed { reason } if reason.contains("result unknown at deadline"))
        );
        放行.send(()).unwrap();
        线程.join().unwrap();
        assert_eq!(进程.cleanup_report().await, 报告);
        assert!(进程.terminate_and_wait().await.is_err());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 截止前回退完成即使轮询跨过截止也不误报() {
        验证回退完成时间(true).await;
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 截止后回退完成仍报告超时() {
        验证回退完成时间(false).await;
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 截止前回退失败保留失败而不是超时() {
        use std::sync::atomic::Ordering;

        let mut 进程 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "exit 7",
            ])
            .spawn()
            .unwrap();
        let 状态 = 限时等待回退测试根进程(&mut 进程).await;
        进程.清理回退已排队.store(true, Ordering::Release);
        let 时间 = tokio::time::Instant::now();
        let 截止 = 时间 + Duration::from_secs(1);
        进程
            .process_tree_termination_handle()
            .发布回退完成(Some("injected fallback failure".into()));
        进程.cleanup_report_in_progress = Some(super::CleanupReportInProgress {
            deadline: 截止,
            tree: super::TreeCleanup::Unknown {
                reason: "unconfirmed".into(),
            },
            confirmed_snapshot_processes: None,
            snapshot_error: None,
            生命周期: None,
        });
        let 报告 = 进程.cleanup_report().await;
        assert_eq!(报告.root_status, Some(状态));
        assert!(
            matches!(&报告.tree, super::TreeCleanup::Failed { reason } if reason == "injected fallback failure")
        );
        assert!(进程.terminate_and_wait().await.is_err());
        assert_eq!(进程.cleanup_report().await, 报告);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 排队回退超时保留根状态并拒绝兼容成功() {
        use std::sync::atomic::Ordering;

        let mut 进程 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "exit 7",
            ])
            .spawn()
            .unwrap();
        let 状态 = 限时等待回退测试根进程(&mut 进程).await;
        进程.清理回退已排队.store(true, Ordering::Release);
        进程.清理流程已推进.store(false, Ordering::Release);
        let 截止 = tokio::time::Instant::now() + Duration::from_millis(300);
        进程.cleanup_report_in_progress = Some(super::CleanupReportInProgress {
            deadline: 截止,
            tree: super::TreeCleanup::Failed {
                reason: "earlier failure".to_owned(),
            },
            confirmed_snapshot_processes: None,
            snapshot_error: None,
            生命周期: None,
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(30), 进程.cleanup_report())
                .await
                .is_err()
        );
        assert_eq!(
            进程.cleanup_report_in_progress.as_ref().unwrap().deadline,
            截止
        );
        let 报告 = 进程.cleanup_report().await;
        assert_eq!(报告.root_status, Some(状态));
        assert_eq!(状态.code(), Some(7));
        assert!(
            matches!(&报告.tree, super::TreeCleanup::Failed { reason } if reason.contains("earlier failure") && reason.contains("fallback result unknown at deadline"))
        );
        assert!(
            进程
                .terminate_and_wait()
                .await
                .unwrap_err()
                .to_string()
                .contains("fallback result unknown at deadline")
        );
        进程.清理流程已推进.store(true, Ordering::Release);
        assert_eq!(进程.cleanup_report().await, 报告);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 排队回退超时将未知清理转为失败() {
        use std::sync::atomic::Ordering;

        let mut 进程 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "exit 0",
            ])
            .spawn()
            .unwrap();
        let 状态 = 限时等待回退测试根进程(&mut 进程).await;
        进程.清理回退已排队.store(true, Ordering::Release);
        进程.清理流程已推进.store(false, Ordering::Release);
        进程.cleanup_report_in_progress = Some(super::CleanupReportInProgress {
            deadline: tokio::time::Instant::now() + Duration::from_millis(30),
            tree: super::TreeCleanup::Unknown {
                reason: "unconfirmed".to_owned(),
            },
            confirmed_snapshot_processes: None,
            snapshot_error: None,
            生命周期: None,
        });
        let 报告 = 进程.cleanup_report().await;
        assert_eq!(报告.root_status, Some(状态));
        assert!(
            matches!(&报告.tree, super::TreeCleanup::Failed { reason } if reason.contains("fallback result unknown at deadline"))
        );
        assert!(进程.terminate_and_wait().await.is_err());
        进程.清理流程已推进.store(true, Ordering::Release);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 清理报告取消后复用请求并保留清理失败() {
        let mut 进程 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 60",
            ])
            .spawn()
            .unwrap();
        // 模拟先前清理请求已登记但根进程尚未退出，令等待可确定地被取消。
        进程.cleanup_report_in_progress = Some(super::CleanupReportInProgress {
            deadline: tokio::time::Instant::now() + Duration::from_secs(10),
            tree: super::TreeCleanup::Unknown {
                reason: "injected pending request".to_owned(),
            },
            confirmed_snapshot_processes: None,
            snapshot_error: None,
            生命周期: None,
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(50), 进程.cleanup_report())
                .await
                .is_err()
        );
        let 截止 = 进程.cleanup_report_in_progress.as_ref().unwrap().deadline;
        assert!(
            tokio::time::timeout(Duration::from_millis(50), 进程.cleanup_report())
                .await
                .is_err()
        );
        assert_eq!(
            进程.cleanup_report_in_progress.as_ref().unwrap().deadline,
            截止
        );
        进程.record_cleanup_error("injected cleanup failure".to_owned());
        进程.child.start_kill().unwrap();
        let 报告 = 进程.cleanup_report().await;
        assert_eq!(报告.root_wait_error, None);
        assert!(报告.root_status.is_some());
        assert!(
            matches!(&报告.tree, super::TreeCleanup::Failed { reason } if reason == "injected cleanup failure")
        );
        assert_eq!(进程.cleanup_report().await, 报告);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn auxiliary_process_handle_can_be_duplicated_from_the_child_wrapper() {
        let mut process = ShellCommand::new("pwsh.exe", ShellFlavor::PowerShell)
            .spawn("Start-Sleep -Seconds 60", Path::new("."))
            .await
            .unwrap();
        let owned_handle =
            DirectProcessHandle::duplicate(process.child.process_handle().unwrap()).unwrap();

        assert!(!owned_handle.has_exited().unwrap());
        process.start_kill().unwrap();
        process.wait().await.unwrap();
        assert!(owned_handle.has_exited().unwrap());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn explicit_cleanup_uses_original_child_when_auxiliary_handle_is_unavailable() {
        let mut process = ShellCommand::new("pwsh.exe", ShellFlavor::PowerShell)
            .spawn("Start-Sleep -Seconds 60", Path::new("."))
            .await
            .unwrap();
        process.direct_process_handle = None;

        assert!(process.清理直接子进程回退().await.unwrap());
        assert!(process.child.try_wait().unwrap().is_some());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn taskkill回退会终止直接子进程并确认退出() {
        let mut 子进程 = ShellCommand::new("pwsh.exe", ShellFlavor::PowerShell)
            .spawn(
                "[Console]::Out.WriteLine('ready'); Start-Sleep -Seconds 60",
                Path::new("."),
            )
            .await
            .unwrap();
        let mut 标准输出 = 子进程.take_stdout().unwrap();
        let mut 启动确认 = [0; 7];
        tokio::time::timeout(Duration::from_secs(30), 标准输出.read_exact(&mut 启动确认))
            .await
            .expect("child should report readiness before taskkill")
            .unwrap();
        assert_eq!(&启动确认, b"ready\r\n");
        同步清理_windows_根进程(子进程.id()).unwrap();
        let 状态 = tokio::time::timeout(Duration::from_secs(5), 子进程.wait())
            .await
            .expect("direct child did not exit after taskkill")
            .unwrap();

        assert!(!状态.success());
    }

    #[tokio::test]
    #[cfg(windows)]
    async fn taskkill失败后使用直接子进程句柄终止并等待回收() {
        let mut 子进程 = ShellCommand::new("pwsh.exe", ShellFlavor::PowerShell)
            .spawn("Start-Sleep -Seconds 60", Path::new("."))
            .await
            .unwrap();
        let 进程树 = 子进程.process_tree_termination_handle();
        let 回退错误 = 进程树
            .cleanup_after_injected_tree_failure(
                "simulated job termination failure",
                std::io::Error::new(std::io::ErrorKind::NotFound, "simulated taskkill missing"),
            )
            .unwrap_err();
        assert!(
            回退错误
                .to_string()
                .contains("direct child was terminated and reaped")
        );

        let 状态 = tokio::time::timeout(Duration::from_secs(5), 子进程.wait())
            .await
            .expect("direct child should already be reaped")
            .unwrap();
        assert!(!状态.success());
    }

    #[tokio::test]
    #[cfg(windows)]
    async fn 公开取消入口在作业对象失败时异步回退并回收整个进程树() {
        let mut 子进程 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$info = [Diagnostics.ProcessStartInfo]::new('pwsh.exe'); $info.UseShellExecute = $false; $info.CreateNoWindow = $true; foreach ($arg in @('-NoLogo','-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 60')) { $info.ArgumentList.Add($arg) }; $descendant = [Diagnostics.Process]::Start($info); [Console]::Out.WriteLine($descendant.Id); Start-Sleep -Seconds 60",
            ])
            .spawn()
            .unwrap();
        let stdout = 子进程.take_stdout().unwrap();
        let mut reader = BufReader::new(stdout);
        let descendant_id = read_descendant_pid(&mut reader).await;

        let 开始时间 = std::time::Instant::now();
        子进程
            .finish_start_kill(Err(std::io::Error::other(
                "simulated Job Object termination failure",
            )))
            .unwrap();
        assert!(开始时间.elapsed() < Duration::from_millis(250));

        // wait() reports root status, not completion of the background fallback.
        // Check its published result before waiting for the root status.
        let 回退 = tokio::time::timeout(Duration::from_secs(25), async {
            loop {
                if let Some(记录) = 子进程.回退完成.lock().unwrap().clone() {
                    break 记录;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("background process-tree fallback did not publish its result");
        assert!(回退.错误.is_none(), "fallback failed: {:?}", 回退.错误);
        assert!(
            子进程
                .清理流程已推进
                .load(std::sync::atomic::Ordering::Acquire)
        );
        let 状态 = tokio::time::timeout(Duration::from_secs(10), 子进程.wait())
            .await
            .expect("root process was not reaped after fallback")
            .unwrap();
        assert!(!状态.success());
        assert!(
            子进程.cleanup_error().is_none(),
            "cleanup error: {:?}",
            子进程.cleanup_error()
        );
        assert_windows_process_exits(descendant_id).await;
    }

    #[tokio::test]
    #[cfg(windows)]
    async fn 等待根状态不证明排队回退已经完成() {
        use std::sync::atomic::Ordering;

        let mut 进程 = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "exit 0",
            ])
            .spawn()
            .unwrap();
        // Simulate a queued fallback whose worker has not yet published.
        进程.清理回退已排队.store(true, Ordering::Release);
        let 状态 = tokio::time::timeout(Duration::from_secs(10), 进程.wait())
            .await
            .expect("root wait timed out")
            .unwrap();
        assert!(状态.success());
        assert!(!进程.清理流程已推进.load(Ordering::Acquire));
        assert!(进程.回退完成.lock().unwrap().is_none());
    }

    #[tokio::test]
    #[cfg(windows)]
    async fn 根进程退出后仍可从作业对象枚举并回收后代() {
        let mut process = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$info = [Diagnostics.ProcessStartInfo]::new('pwsh.exe'); $info.UseShellExecute = $false; $info.CreateNoWindow = $true; foreach ($arg in @('-NoLogo','-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 60')) { $info.ArgumentList.Add($arg) }; $descendant = [Diagnostics.Process]::Start($info); [Console]::Out.WriteLine($descendant.Id); exit 0",
            ])
            .spawn()
            .unwrap();
        let job_handle = process.job_handle.clone();
        let stdout = process.take_stdout().unwrap();
        let mut reader = BufReader::new(stdout);
        let descendant_id = read_descendant_pid(&mut reader).await;

        assert_eq!(process.wait_root().await.unwrap().code(), Some(0));
        assert!(process.try_wait().unwrap().is_none());
        let cleanup = tokio::task::spawn_blocking(move || {
            terminate_job_processes(job_handle.as_handle(), Duration::from_secs(5))
        })
        .await
        .unwrap();
        cleanup.expect("Job Object fallback should terminate descendants after root exit");
        assert_windows_process_exits(descendant_id).await;
    }

    #[tokio::test]
    #[cfg(windows)]
    async fn try_wait在后台进程树回退完成前不报告根进程退出() {
        let mut process = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$info = [Diagnostics.ProcessStartInfo]::new('pwsh.exe'); $info.UseShellExecute = $false; $info.CreateNoWindow = $true; foreach ($arg in @('-NoLogo','-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 60')) { $info.ArgumentList.Add($arg) }; $descendant = [Diagnostics.Process]::Start($info); [Console]::Out.WriteLine($descendant.Id); exit 23",
            ])
            .spawn()
            .unwrap();
        let stdout = process.take_stdout().unwrap();
        let mut reader = BufReader::new(stdout);
        let descendant_id = read_descendant_pid(&mut reader).await;

        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if process.try_wait_root().unwrap().is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("root process did not exit");

        let taskkill_guard = process.清理受管_windows_子进程树().await.unwrap_err();
        assert!(taskkill_guard.to_string().contains("root process exited"));
        process
            .finish_start_kill(Err(std::io::Error::other(
                "simulated Job Object termination failure",
            )))
            .unwrap();
        let root_status = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                match process.try_wait() {
                    Ok(Some(status)) => break status,
                    Ok(None) => tokio::time::sleep(Duration::from_millis(20)).await,
                    Err(error) => panic!("process cleanup failed: {error}"),
                }
            }
        })
        .await
        .expect("try_wait did not report exit after process cleanup");
        assert_eq!(root_status.code(), Some(23));
        let descendant_exited = match twinny_win_process::DirectProcessHandle::open(descendant_id) {
            Ok(process) => process.has_exited().unwrap(),
            Err(error) if error.raw_os_error() == Some(87) => true,
            Err(error) => panic!("could not verify descendant state: {error}"),
        };
        assert!(
            descendant_exited,
            "try_wait reported root exit while the descendant was still running"
        );
        assert_windows_process_exits(descendant_id).await;
    }

    #[tokio::test]
    async fn termination_kills_descendants_after_the_root_exits() {
        #[cfg(windows)]
        let mut process = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$info = [Diagnostics.ProcessStartInfo]::new('pwsh.exe'); $info.UseShellExecute = $false; $info.CreateNoWindow = $true; foreach ($arg in @('-NoLogo','-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 60')) { $info.ArgumentList.Add($arg) }; $descendant = [Diagnostics.Process]::Start($info); [Console]::Out.WriteLine($descendant.Id); exit 23",
            ])
            .spawn()
            .unwrap();

        #[cfg(unix)]
        let mut process = ProcessSpec::new("sh", Path::new("."))
            .args(["-c", "sleep 60 & printf '%s\\n' \"$!\"; exit 23"])
            .spawn()
            .unwrap();

        let stdout = process.take_stdout().unwrap();
        let mut reader = BufReader::new(stdout);
        let descendant_id = read_descendant_pid(&mut reader).await;
        #[cfg(unix)]
        let _ = descendant_id;

        let root_status = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(status) = process.try_wait_root().unwrap() {
                    break status;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("root process did not exit while its descendant remained active");

        let status = tokio::time::timeout(Duration::from_secs(10), process.terminate_and_wait())
            .await
            .expect("process tree termination timed out")
            .unwrap();
        assert_eq!(root_status.code(), Some(23));
        assert_eq!(status.code(), Some(23));

        #[cfg(windows)]
        assert_windows_process_exits(descendant_id).await;

        #[cfg(unix)]
        {
            assert!(
                process
                    .清理流程已推进
                    .load(std::sync::atomic::Ordering::Acquire)
            );
            process.start_kill().unwrap();
        }

        #[cfg(unix)]
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut remaining = Vec::new();
            reader.read_to_end(&mut remaining).await.unwrap();
        })
        .await
        .expect("descendant kept the process output pipe open after tree termination");
    }

    #[tokio::test]
    async fn dropping_process_kills_descendants_after_the_root_exits() {
        #[cfg(windows)]
        let mut process = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$info = [Diagnostics.ProcessStartInfo]::new('pwsh.exe'); $info.UseShellExecute = $false; $info.CreateNoWindow = $true; foreach ($arg in @('-NoLogo','-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 60')) { $info.ArgumentList.Add($arg) }; $descendant = [Diagnostics.Process]::Start($info); [Console]::Out.WriteLine($descendant.Id); exit 23",
            ])
            .spawn()
            .unwrap();

        #[cfg(unix)]
        let mut process = ProcessSpec::new("sh", Path::new("."))
            .args(["-c", "sleep 60 & printf '%s\\n' \"$!\"; exit 23"])
            .spawn()
            .unwrap();

        let stdout = process.take_stdout().unwrap();
        let mut reader = BufReader::new(stdout);
        let descendant_id = read_descendant_pid(&mut reader).await;
        #[cfg(unix)]
        let _ = descendant_id;

        let root_status = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(status) = process.try_wait_root().unwrap() {
                    break status;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("root process did not exit while its descendant remained active");
        assert_eq!(root_status.code(), Some(23));

        drop(process);

        #[cfg(unix)]
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut remaining = Vec::new();
            reader.read_to_end(&mut remaining).await.unwrap();
        })
        .await
        .expect("descendant kept the process output pipe open after process drop");

        #[cfg(windows)]
        assert_windows_process_exits(descendant_id).await;
    }

    #[tokio::test]
    async fn termination_reaps_a_running_shell_process() {
        #[cfg(windows)]
        let shell = ShellCommand::new("pwsh.exe", ShellFlavor::PowerShell);
        #[cfg(not(windows))]
        let shell = ShellCommand::new("sh", ShellFlavor::Posix);
        #[cfg(windows)]
        let script = "Start-Sleep -Seconds 60";
        #[cfg(not(windows))]
        let script = "sleep 60";

        let mut process = shell.spawn(script, Path::new(".")).await.unwrap();
        let status = process.terminate_and_wait().await.unwrap();

        assert!(!status.success());
    }

    #[tokio::test]
    async fn 等待异常退出后清理后代并保留根进程退出码() {
        #[cfg(windows)]
        let mut process = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$info = [Diagnostics.ProcessStartInfo]::new('pwsh.exe'); $info.UseShellExecute = $false; $info.CreateNoWindow = $true; foreach ($arg in @('-NoLogo','-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 60')) { $info.ArgumentList.Add($arg) }; $descendant = [Diagnostics.Process]::Start($info); [Console]::Out.WriteLine($descendant.Id); exit 23",
            ])
            .spawn()
            .unwrap();

        #[cfg(unix)]
        let mut process = ProcessSpec::new("sh", Path::new("."))
            .args(["-c", "sleep 60 & printf '%s\\n' \"$!\"; exit 23"])
            .spawn()
            .unwrap();

        let stdout = process.take_stdout().unwrap();
        let mut reader = BufReader::new(stdout);
        let descendant_id = read_descendant_pid(&mut reader).await;

        let status = tokio::time::timeout(Duration::from_secs(10), process.wait())
            .await
            .expect("waiting for the failed root and its descendants timed out")
            .unwrap();
        assert_eq!(status.code(), Some(23));
        assert_eq!(process.cleanup_error(), None);

        #[cfg(windows)]
        assert_windows_process_exits(descendant_id).await;

        #[cfg(unix)]
        assert_unix_process_exits(descendant_id).await;
    }

    #[tokio::test]
    async fn 轮询发现异常退出后清理后代并保留根进程退出码() {
        #[cfg(windows)]
        let mut process = ProcessSpec::new("pwsh.exe", Path::new("."))
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$info = [Diagnostics.ProcessStartInfo]::new('pwsh.exe'); $info.UseShellExecute = $false; $info.CreateNoWindow = $true; foreach ($arg in @('-NoLogo','-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 60')) { $info.ArgumentList.Add($arg) }; $descendant = [Diagnostics.Process]::Start($info); [Console]::Out.WriteLine($descendant.Id); exit 23",
            ])
            .spawn()
            .unwrap();

        #[cfg(unix)]
        let mut process = ProcessSpec::new("sh", Path::new("."))
            .args(["-c", "sleep 60 & printf '%s\\n' \"$!\"; exit 23"])
            .spawn()
            .unwrap();

        let stdout = process.take_stdout().unwrap();
        let mut reader = BufReader::new(stdout);
        let descendant_id = read_descendant_pid(&mut reader).await;

        let status = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(status) = process.try_wait().unwrap() {
                    break status;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("polling the failed root and its descendants timed out");
        assert_eq!(status.code(), Some(23));
        assert_eq!(process.cleanup_error(), None);

        #[cfg(windows)]
        assert_windows_process_exits(descendant_id).await;

        #[cfg(unix)]
        assert_unix_process_exits(descendant_id).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_group_termination_failure_still_reaps_the_root_process() {
        let mut 子进程 = ShellCommand::new("sh", ShellFlavor::Posix)
            .spawn("sleep 60", Path::new("."))
            .await
            .unwrap();
        子进程.process_id = Some(u32::MAX);

        let error = 子进程.terminate_and_wait().await.unwrap_err();

        assert!(matches!(
            error,
            super::ProcessError::ProcessTreeTermination(_)
        ));
        assert!(子进程.child.try_wait().unwrap().is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_start_kill_failure_still_terminates_and_reaps_the_direct_child() {
        let mut child = ShellCommand::new("sh", ShellFlavor::Posix)
            .spawn("sleep 60", Path::new("."))
            .await
            .unwrap();
        child.process_id = Some(u32::MAX);

        let error = child.start_kill().unwrap_err();
        assert!(error.to_string().contains("direct child was terminated"));
        assert!(
            child
                .cleanup_error()
                .unwrap()
                .contains("descendant cleanup was not confirmed")
        );

        let status = tokio::time::timeout(Duration::from_secs(5), child.wait_root())
            .await
            .expect("direct child did not exit after the fallback kill")
            .unwrap();
        assert!(!status.success());
        assert!(child.child.try_wait().unwrap().is_some());
    }
}
