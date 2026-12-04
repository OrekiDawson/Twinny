use std::collections::VecDeque;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use serde_json::{Value, json};
use thiserror::Error;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

const MAX_QUEUED_EVENTS: usize = 1024;
const MAX_QUEUED_EVENT_BYTES: usize = 8 * 1024 * 1024;
const MAX_STREAM_LINE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum AppServerError {
    #[error("failed to start Codex App Server: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("Codex App Server I/O failed: {0}")]
    Io(#[source] std::io::Error),
    #[error("Codex App Server sent invalid JSONL: {0}")]
    Protocol(#[from] serde_json::Error),
    #[error("Codex App Server rejected a request")]
    Remote { 错误: Value },
    #[error(
        "Codex App Server returned an invalid response envelope for request {请求编号} (termination error: {终止错误:?})"
    )]
    响应信封无效 {
        请求编号: u64,
        终止错误: Option<String>,
    },
    #[error(
        "Codex App Server event handling failed; the session is unusable and termination was attempted: {source} (termination error: {termination_error:?})"
    )]
    EventHandler {
        #[source]
        source: Box<AppServerError>,
        termination_error: Option<String>,
    },
    #[error("failed to terminate Codex App Server process tree: {0}")]
    ProcessTreeTermination(String),
    #[error("Codex App Server session is unusable after an earlier failure")]
    SessionUnusable,
    #[error("event handler returned a response for a non-request App Server event")]
    InvalidEventResponse,
    #[error("Codex App Server exited before replying (code: {0:?})")]
    ProcessExited(Option<i32>),
    #[error(
        "Codex App Server stdout closed before an RPC response; termination error: {termination_error:?}"
    )]
    StdoutClosed { termination_error: Option<String> },
    #[error(
        "Codex App Server initiated a request during a plain RPC; the session was terminated (termination error: {终止错误:?})"
    )]
    服务端请求缺少处理器 { 终止错误: Option<String> },
    #[error(
        "Codex App Server stream line exceeded the 8 MiB limit; termination error: {termination_error:?}"
    )]
    StreamLineTooLarge { termination_error: Option<String> },
    #[error(
        "Codex App Server event buffer exceeded its safe limit; this RPC was cancelled, process termination was attempted, and it must not be retried (termination error: {termination_error:?})"
    )]
    EventBufferLimit { termination_error: Option<String> },
}

#[derive(Debug, PartialEq)]
pub enum AppServerEvent {
    Notification(Value),
    ServerRequest(Value),
    Response(Value),
    Message(Value),
    Stderr(String),
    StdoutClosed,
    StderrClosed,
    Exited(ExitStatus),
}

struct StreamEvent {
    event: AppServerEvent,
    encoded_bytes: usize,
}

#[derive(Debug)]
enum LimitedLineError {
    Io(std::io::Error),
    TooLarge,
}

async fn read_limited_line<R>(
    reader: &mut R,
    line: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<Option<String>, LimitedLineError>
where
    R: AsyncBufRead + Unpin,
{
    loop {
        let available = reader.fill_buf().await.map_err(LimitedLineError::Io)?;
        if available.is_empty() {
            if line.is_empty() {
                return Ok(None);
            }
            break;
        }

        let consumed = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        if line.len().saturating_add(consumed) > max_bytes {
            return Err(LimitedLineError::TooLarge);
        }
        let has_newline = available[consumed - 1] == b'\n';
        line.extend_from_slice(&available[..consumed]);
        reader.consume(consumed);
        if has_newline {
            break;
        }
    }

    if line.last() == Some(&b'\n') {
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
    }

    String::from_utf8(std::mem::take(line))
        .map(Some)
        .map_err(|error| {
            LimitedLineError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, error))
        })
}

/// Owns one official `codex app-server --listen stdio://` child and its JSONL streams.
/// Each Twinny session owns a separate instance; Codex protocol semantics remain upstream.
pub struct AppServerProcess {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr: BufReader<ChildStderr>,
    stdout_line_buffer: Vec<u8>,
    stderr_line_buffer: Vec<u8>,
    stdout_open: bool,
    stderr_open: bool,
    queued_events: VecDeque<StreamEvent>,
    queued_event_bytes: usize,
    unusable: Arc<AtomicBool>,
    标准错误可排空: bool,
    terminated: bool,
}

struct ResponseDeliveryGuard {
    unusable: Arc<AtomicBool>,
    process_id: Option<u32>,
    armed: bool,
}

impl ResponseDeliveryGuard {
    fn new(unusable: Arc<AtomicBool>, process_id: Option<u32>) -> Self {
        Self {
            unusable,
            process_id,
            armed: true,
        }
    }

    fn complete(&mut self) {
        self.armed = false;
    }
}

impl Drop for ResponseDeliveryGuard {
    fn drop(&mut self) {
        if self.armed {
            self.unusable.store(true, Ordering::Release);
            if let Some(process_id) = self.process_id {
                terminate_process_tree_in_background(process_id);
            }
        }
    }
}

impl AppServerProcess {
    pub async fn spawn(
        binary: impl AsRef<Path>,
        working_directory: impl AsRef<Path>,
        codex_home: Option<&Path>,
    ) -> Result<Self, AppServerError> {
        let mut command = Command::new(binary.as_ref());
        command
            .args(app_server_args())
            .current_dir(working_directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(unix)]
        command.process_group(0);

        if let Some(home) = codex_home {
            command.env("CODEX_HOME", home);
        }

        hide_console_window(&mut command);
        let mut child = command.spawn().map_err(AppServerError::Spawn)?;
        let stdin = child.stdin.take().expect("piped stdin must be present");
        let stdout = child.stdout.take().expect("piped stdout must be present");
        let stderr = child.stderr.take().expect("piped stderr must be present");

        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            stderr: BufReader::new(stderr),
            stdout_line_buffer: Vec::new(),
            stderr_line_buffer: Vec::new(),
            stdout_open: true,
            stderr_open: true,
            queued_events: VecDeque::new(),
            queued_event_bytes: 0,
            unusable: Arc::new(AtomicBool::new(false)),
            标准错误可排空: false,
            terminated: false,
        })
    }

    pub async fn send(&mut self, message: &Value) -> Result<(), AppServerError> {
        self.ensure_usable()?;
        let encoded = serde_json::to_vec(message)?;
        let mut guard = ResponseDeliveryGuard::new(Arc::clone(&self.unusable), self.child.id());
        self.stdin
            .write_all(&encoded)
            .await
            .map_err(AppServerError::Io)?;
        self.stdin
            .write_all(b"\n")
            .await
            .map_err(AppServerError::Io)?;
        self.stdin.flush().await.map_err(AppServerError::Io)?;
        guard.complete();
        Ok(())
    }

    pub async fn next_event(&mut self) -> Result<AppServerEvent, AppServerError> {
        if let Some(event) = pop_queued_event(&mut self.queued_events, &mut self.queued_event_bytes)
        {
            return Ok(event);
        }
        if self.unusable.load(Ordering::Acquire) && !self.标准错误可排空 {
            return Err(AppServerError::SessionUnusable);
        }
        let event = self.read_stream_event().await?;
        if matches!(
            &event.event,
            AppServerEvent::StderrClosed | AppServerEvent::Exited(_)
        ) {
            self.标准错误可排空 = false;
        }
        Ok(event.event)
    }

    /// Sends one JSON-RPC request and retains unrelated notifications for the caller.
    /// Callers serialize access to a process; independent sessions use independent processes.
    pub async fn request(
        &mut self,
        id: u64,
        method: &str,
        params: Value,
    ) -> Result<Value, AppServerError> {
        self.send(&request_envelope(id, method, params)).await?;
        let mut rpc_response_guard =
            ResponseDeliveryGuard::new(Arc::clone(&self.unusable), self.child.id());

        loop {
            match self.read_stream_event().await? {
                StreamEvent {
                    event: AppServerEvent::Response(message),
                    ..
                } if 是否为指定请求消息(&message, id) => {
                    if !响应信封有效(&message) {
                        return Err(self.fail_invalid_response(id).await);
                    }
                    rpc_response_guard.complete();
                    let mut message = message;
                    return match message
                        .as_object_mut()
                        .and_then(|object| object.remove("error"))
                    {
                        Some(错误) => Err(AppServerError::Remote { 错误 }),
                        None => Ok(message),
                    };
                }
                StreamEvent {
                    event: AppServerEvent::Exited(status),
                    ..
                } => {
                    return Err(AppServerError::ProcessExited(status.code()));
                }
                StreamEvent {
                    event: AppServerEvent::StdoutClosed,
                    ..
                } => return Err(self.fail_stdout_closed().await),
                流事件 => {
                    if matches!(&流事件.event, AppServerEvent::ServerRequest(_)) {
                        return Err(self.fail_server_request_requires_handler().await);
                    }
                    if let Err(AppServerError::EventBufferLimit { .. }) = self.queue_event(流事件)
                    {
                        return Err(self.fail_event_buffer_limit().await);
                    }
                }
            }
        }
    }

    /// Sends one RPC while delivering unrelated notifications and server requests
    /// directly to the caller instead of buffering them. For a server request, a
    /// returned JSON value is wrapped as the JSON-RPC `result`; responses returned
    /// for notifications or other events are rejected and terminate the session.
    pub async fn request_with_event_handler<F>(
        &mut self,
        id: u64,
        method: &str,
        params: Value,
        mut on_event: F,
    ) -> Result<Value, AppServerError>
    where
        F: FnMut(AppServerEvent) -> Result<Option<Value>, AppServerError>,
    {
        self.ensure_usable()?;
        // A previous RPC may have buffered notifications or server requests while
        // waiting for its own response. Deliver them before issuing another RPC so a
        // request which Codex is waiting on cannot be stranded in the queue.
        while let Some(流事件) =
            pop_queued_event(&mut self.queued_events, &mut self.queued_event_bytes)
        {
            if let AppServerEvent::Exited(status) = 流事件 {
                return Err(AppServerError::ProcessExited(status.code()));
            }
            self.deliver_event(流事件, &mut on_event).await?;
        }

        self.send(&request_envelope(id, method, params)).await?;
        let mut rpc_response_guard =
            ResponseDeliveryGuard::new(Arc::clone(&self.unusable), self.child.id());
        loop {
            match self.read_stream_event().await? {
                StreamEvent {
                    event: AppServerEvent::Response(message),
                    ..
                } if 是否为指定请求消息(&message, id) => {
                    if !响应信封有效(&message) {
                        return Err(self.fail_invalid_response(id).await);
                    }
                    rpc_response_guard.complete();
                    let mut message = message;
                    return match message
                        .as_object_mut()
                        .and_then(|object| object.remove("error"))
                    {
                        Some(错误) => Err(AppServerError::Remote { 错误 }),
                        None => Ok(message),
                    };
                }
                StreamEvent {
                    event: AppServerEvent::Exited(status),
                    ..
                } => return Err(AppServerError::ProcessExited(status.code())),
                StreamEvent {
                    event: AppServerEvent::StdoutClosed,
                    ..
                } => return Err(self.fail_stdout_closed().await),
                event => {
                    self.deliver_event(event.event, &mut on_event).await?;
                }
            }
        }
    }

    async fn deliver_event<F>(
        &mut self,
        event: AppServerEvent,
        on_event: &mut F,
    ) -> Result<(), AppServerError>
    where
        F: FnMut(AppServerEvent) -> Result<Option<Value>, AppServerError>,
    {
        let request_id = match &event {
            AppServerEvent::ServerRequest(message) => message.get("id").and_then(Value::as_u64),
            _ => None,
        };
        let response = match on_event(event) {
            Ok(response) => response,
            Err(error) => return Err(self.fail_event_handling(error).await),
        };

        if let Some(response) = response {
            let Some(request_id) = request_id else {
                return Err(self
                    .fail_event_handling(AppServerError::InvalidEventResponse)
                    .await);
            };
            let mut guard = ResponseDeliveryGuard::new(Arc::clone(&self.unusable), self.child.id());
            if let Err(error) = self
                .send(&json!({ "id": request_id, "result": response }))
                .await
            {
                return Err(self.fail_event_handling(error).await);
            }
            guard.complete();
        }
        Ok(())
    }

    async fn fail_event_handling(&mut self, source: AppServerError) -> AppServerError {
        self.unusable.store(true, Ordering::Release);
        let termination_error = self
            .terminate_and_wait()
            .await
            .err()
            .map(|error| error.to_string());
        AppServerError::EventHandler {
            source: Box::new(source),
            termination_error,
        }
    }

    async fn fail_invalid_response(&mut self, id: u64) -> AppServerError {
        self.unusable.store(true, Ordering::Release);
        let termination_error = self
            .terminate_and_wait()
            .await
            .err()
            .map(|error| error.to_string());
        AppServerError::响应信封无效 {
            请求编号: id,
            终止错误: termination_error,
        }
    }

    async fn fail_stdout_closed(&mut self) -> AppServerError {
        self.标准错误可排空 = true;
        self.unusable.store(true, Ordering::Release);
        let termination_error = self
            .terminate_and_wait()
            .await
            .err()
            .map(|error| error.to_string());
        AppServerError::StdoutClosed { termination_error }
    }

    async fn fail_server_request_requires_handler(&mut self) -> AppServerError {
        self.unusable.store(true, Ordering::Release);
        let termination_error = self
            .terminate_and_wait()
            .await
            .err()
            .map(|error| error.to_string());
        AppServerError::服务端请求缺少处理器 {
            终止错误: termination_error,
        }
    }

    async fn fail_event_buffer_limit(&mut self) -> AppServerError {
        self.queued_events.clear();
        self.queued_event_bytes = 0;
        self.unusable.store(true, Ordering::Release);
        let termination_error = self
            .terminate_and_wait()
            .await
            .err()
            .map(|error| error.to_string());
        AppServerError::EventBufferLimit { termination_error }
    }

    async fn fail_stream_line_too_large(&mut self) -> AppServerError {
        self.stdout_line_buffer = Vec::new();
        self.stderr_line_buffer = Vec::new();
        self.unusable.store(true, Ordering::Release);
        let termination_error = self
            .terminate_and_wait()
            .await
            .err()
            .map(|error| error.to_string());
        AppServerError::StreamLineTooLarge { termination_error }
    }

    fn ensure_usable(&self) -> Result<(), AppServerError> {
        if self.unusable.load(Ordering::Acquire) || self.terminated {
            Err(AppServerError::SessionUnusable)
        } else {
            Ok(())
        }
    }

    fn queue_event(&mut self, event: StreamEvent) -> Result<(), AppServerError> {
        let size = event.encoded_bytes;
        if event_queue_over_limit(self.queued_events.len(), self.queued_event_bytes, size) {
            return Err(AppServerError::EventBufferLimit {
                termination_error: None,
            });
        }
        self.queued_event_bytes += size;
        self.queued_events.push_back(event);
        Ok(())
    }

    /// Reads the model catalog exposed by the official Codex App Server.
    /// Codex selects and refreshes the catalog for its active provider.
    async fn read_stream_event(&mut self) -> Result<StreamEvent, AppServerError> {
        if !self.stdout_open && !self.stderr_open {
            return self
                .child
                .wait()
                .await
                .map(|status| StreamEvent {
                    event: AppServerEvent::Exited(status),
                    encoded_bytes: 0,
                })
                .map_err(AppServerError::Io);
        }

        enum ReadResult {
            Stdout(Result<Option<String>, LimitedLineError>),
            Stderr(Result<Option<String>, LimitedLineError>),
        }

        let read = tokio::select! {
            line = read_limited_line(&mut self.stdout, &mut self.stdout_line_buffer, MAX_STREAM_LINE_BYTES), if self.stdout_open => ReadResult::Stdout(line),
            line = read_limited_line(&mut self.stderr, &mut self.stderr_line_buffer, MAX_STREAM_LINE_BYTES), if self.stderr_open => ReadResult::Stderr(line),
        };
        match read {
            ReadResult::Stdout(Ok(Some(line))) => {
                let encoded_bytes = line.len();
                Ok(StreamEvent {
                    event: classify_message(serde_json::from_str(&line)?),
                    encoded_bytes,
                })
            }
            ReadResult::Stdout(Ok(None)) => {
                self.stdout_open = false;
                Ok(StreamEvent {
                    event: AppServerEvent::StdoutClosed,
                    encoded_bytes: 0,
                })
            }
            ReadResult::Stdout(Err(LimitedLineError::TooLarge)) => {
                Err(self.fail_stream_line_too_large().await)
            }
            ReadResult::Stdout(Err(LimitedLineError::Io(error))) => Err(AppServerError::Io(error)),
            ReadResult::Stderr(Ok(Some(line))) => {
                let encoded_bytes = line.len();
                Ok(StreamEvent {
                    event: AppServerEvent::Stderr(line),
                    encoded_bytes,
                })
            }
            ReadResult::Stderr(Ok(None)) => {
                self.stderr_open = false;
                Ok(StreamEvent {
                    event: AppServerEvent::StderrClosed,
                    encoded_bytes: 0,
                })
            }
            ReadResult::Stderr(Err(LimitedLineError::TooLarge)) => {
                Err(self.fail_stream_line_too_large().await)
            }
            ReadResult::Stderr(Err(LimitedLineError::Io(error))) => Err(AppServerError::Io(error)),
        }
    }

    pub async fn try_wait(&mut self) -> Result<Option<ExitStatus>, AppServerError> {
        self.child.try_wait().map_err(AppServerError::Io)
    }

    pub async fn terminate_and_wait(&mut self) -> Result<ExitStatus, AppServerError> {
        self.terminated = true;
        #[cfg(windows)]
        let mut tree_termination_error = None;
        #[cfg(not(windows))]
        let mut tree_termination_error: Option<String> = None;
        if self.child.try_wait().map_err(AppServerError::Io)?.is_none() {
            #[cfg(windows)]
            if let Some(pid) = self.child.id()
                && let Err(error) = terminate_windows_process_tree(pid).await
            {
                tree_termination_error = Some(error.to_string());
                if self.child.try_wait().map_err(AppServerError::Io)?.is_none() {
                    self.child.start_kill().map_err(AppServerError::Io)?;
                }
            }

            #[cfg(not(windows))]
            if let Some(pid) = self.child.id()
                && let Err(error) = terminate_process_tree(pid)
            {
                tree_termination_error = Some(error.to_string());
                if self.child.try_wait().map_err(AppServerError::Io)?.is_none() {
                    self.child.start_kill().map_err(AppServerError::Io)?;
                }
            }
        }
        let status = self.child.wait().await.map_err(AppServerError::Io)?;
        if let Some(error) = tree_termination_error {
            return Err(AppServerError::ProcessTreeTermination(error));
        }
        Ok(status)
    }

    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }
}

fn 是否为指定请求消息(message: &Value, id: u64) -> bool {
    message.get("id") == Some(&Value::from(id)) && message.get("method").is_none()
}

fn 响应信封有效(message: &Value) -> bool {
    message.get("result").is_some() ^ message.get("error").is_some()
}

fn 是否为服务端请求(message: &Value) -> bool {
    message.get("method").is_some() && message.get("id").is_some_and(|id| !id.is_null())
}

fn classify_message(message: Value) -> AppServerEvent {
    if message.get("method").is_some() {
        if 是否为服务端请求(&message) {
            AppServerEvent::ServerRequest(message)
        } else {
            AppServerEvent::Notification(message)
        }
    } else if message.get("id").is_some() {
        AppServerEvent::Response(message)
    } else {
        AppServerEvent::Message(message)
    }
}

fn event_queue_over_limit(queue_len: usize, queued_bytes: usize, event_bytes: usize) -> bool {
    queue_len >= MAX_QUEUED_EVENTS
        || queued_bytes.saturating_add(event_bytes) > MAX_QUEUED_EVENT_BYTES
}

#[cfg(unix)]
fn terminate_process_tree(process_id: u32) -> std::io::Result<()> {
    let process_group = i32::try_from(process_id).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "process ID is out of range",
        )
    })?;
    // App Server children are placed in a dedicated process group before exec.
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(-process_group),
        nix::sys::signal::Signal::SIGKILL,
    )
    .map_err(std::io::Error::from)
}

#[cfg(windows)]
fn terminate_process_tree(process_id: u32) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    let output = std::process::Command::new("taskkill.exe")
        .args(["/PID", &process_id.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
        .status()?;
    if output.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(
            "taskkill failed to terminate the process tree",
        ))
    }
}

fn terminate_process_tree_in_background(process_id: u32) {
    #[cfg(unix)]
    let _ = terminate_process_tree(process_id);

    #[cfg(windows)]
    if std::thread::Builder::new()
        .name("twinny-process-tree-cleanup".into())
        .spawn(move || {
            let _ = terminate_process_tree(process_id);
        })
        .is_err()
    {
        // Thread creation failure is exceptionally rare. The caller's Child is
        // still killed during AppServerProcess::drop as a best-effort fallback.
    }
}

fn pop_queued_event(
    queued_events: &mut VecDeque<StreamEvent>,
    queued_event_bytes: &mut usize,
) -> Option<AppServerEvent> {
    queued_events.pop_front().map(|event| {
        *queued_event_bytes = queued_event_bytes.saturating_sub(event.encoded_bytes);
        event.event
    })
}

#[cfg(windows)]
async fn terminate_windows_process_tree(pid: u32) -> Result<(), AppServerError> {
    let mut command = Command::new("taskkill.exe");
    command
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    hide_console_window(&mut command);
    let output = command.output().await.map_err(AppServerError::Io)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(AppServerError::ProcessTreeTermination(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ))
    }
}

impl Drop for AppServerProcess {
    fn drop(&mut self) {
        // Async callers should use terminate_and_wait so the exit status is reaped.
        // Synchronous fallback prevents a dropped App Server and its descendants from
        // continuing work when cancellation prevents an async cleanup path.
        if let Some(pid) = self.child.id() {
            if terminate_process_tree(pid).is_err() {
                let _ = self.child.start_kill();
            }
        } else {
            let _ = self.child.start_kill();
        }
    }
}

#[cfg(windows)]
fn hide_console_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    command.as_std_mut().creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console_window(_command: &mut Command) {}

pub fn app_server_args() -> [&'static str; 3] {
    ["app-server", "--listen", "stdio://"]
}

fn request_envelope(id: u64, method: &str, params: Value) -> Value {
    json!({ "id": id, "method": method, "params": params })
}

#[cfg(test)]
mod tests {
    use super::{
        AppServerError, AppServerEvent, AppServerProcess, LimitedLineError, ResponseDeliveryGuard,
        StreamEvent, app_server_args, classify_message, event_queue_over_limit, pop_queued_event,
        read_limited_line, 响应信封有效, 是否为指定请求消息, 是否为服务端请求,
    };
    use serde_json::json;
    use std::collections::VecDeque;
    use std::process::Stdio;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::Duration;
    use tokio::io::{AsyncWriteExt, BufReader};
    use tokio::process::Command;

    fn spawn_test_child(command: &mut Command) -> std::io::Result<tokio::process::Child> {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command
                .as_std_mut()
                .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }

        #[cfg(unix)]
        command.process_group(0);

        command.spawn()
    }

    async fn test_app_server(windows_script: &str, unix_script: &str) -> AppServerProcess {
        let mut command = if cfg!(windows) {
            let mut command = Command::new("powershell.exe");
            command.args(["-NoProfile", "-NonInteractive", "-Command", windows_script]);
            command
        } else {
            let mut command = Command::new("sh");
            command.args(["-c", unix_script]);
            command
        };
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = spawn_test_child(&mut command).expect("test App Server should start");
        let stdin = child.stdin.take().expect("test stdin should be piped");
        let stdout = child.stdout.take().expect("test stdout should be piped");
        let stderr = child.stderr.take().expect("test stderr should be piped");
        AppServerProcess {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            stderr: BufReader::new(stderr),
            stdout_line_buffer: Vec::new(),
            stderr_line_buffer: Vec::new(),
            stdout_open: true,
            stderr_open: true,
            queued_events: VecDeque::new(),
            queued_event_bytes: 0,
            unusable: Arc::new(AtomicBool::new(false)),
            标准错误可排空: false,
            terminated: false,
        }
    }

    async fn malformed_response_server() -> AppServerProcess {
        test_app_server(
            r#"$null = [Console]::In.ReadLine(); [Console]::Out.WriteLine('{"id":17}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; printf '%s\n' '{"id":17}'; exec sleep 60"#,
        )
        .await
    }

    async fn remote_error_server() -> AppServerProcess {
        test_app_server(
            r#"$null = [Console]::In.ReadLine(); [Console]::Out.WriteLine('{"id":17,"error":{"code":-32000,"message":"denied"}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; printf '%s\n' '{"id":17,"error":{"code":-32000,"message":"denied"}}'; exec sleep 60"#,
        )
        .await
    }

    async fn same_id_server_request_server() -> AppServerProcess {
        test_app_server(
            r#"$null = [Console]::In.ReadLine(); [Console]::Out.WriteLine('{"id":17,"method":"item/tool/call","params":{}}'); $reply = [Console]::In.ReadLine(); if ($reply -ne '{"id":17,"result":{"accepted":true}}') { exit 2 }; [Console]::Out.WriteLine('{"id":17,"result":{"ok":true}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; printf '%s\n' '{"id":17,"method":"item/tool/call","params":{}}'; IFS= read -r reply; [ "$reply" = '{"id":17,"result":{"accepted":true}}' ] || exit 2; printf '%s\n' '{"id":17,"result":{"ok":true}}'; exec sleep 60"#,
        )
        .await
    }

    async fn notification_server() -> AppServerProcess {
        test_app_server(
            r#"$null = [Console]::In.ReadLine(); [Console]::Out.WriteLine('{"method":"turn/started"}'); [Console]::Out.WriteLine('{"id":17,"result":{"ok":true}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; printf '%s\n' '{"method":"turn/started"}'; printf '%s\n' '{"id":17,"result":{"ok":true}}'; exec sleep 60"#,
        )
        .await
    }

    #[test]
    fn launches_the_official_stdio_app_server_entrypoint() {
        assert_eq!(app_server_args(), ["app-server", "--listen", "stdio://"]);
    }

    #[test]
    fn does_not_consume_a_server_request_as_an_rpc_response_with_the_same_id() {
        assert!(!是否为指定请求消息(
            &json!({ "id": 17, "method": "item/tool/call", "params": {} }),
            17
        ));
        assert!(是否为指定请求消息(
            &json!({ "id": 17, "result": {} }),
            17
        ));
        assert!(响应信封有效(&json!({ "id": 17, "result": {} })));
        assert!(是否为指定请求消息(
            &json!({ "id": 17, "error": { "code": -1 } }),
            17
        ));
        assert!(响应信封有效(
            &json!({ "id": 17, "error": { "code": -1 } })
        ));
        assert!(是否为指定请求消息(&json!({ "id": 17 }), 17));
        assert!(!响应信封有效(&json!({ "id": 17 })));
        assert!(!响应信封有效(
            &json!({ "id": 17, "result": {}, "error": { "code": -1 } })
        ));
    }

    #[test]
    fn distinguishes_server_requests_from_notifications() {
        assert!(是否为服务端请求(
            &json!({ "id": 22, "method": "item/tool/call", "params": {} })
        ));
        assert!(!是否为服务端请求(
            &json!({ "method": "turn/started", "params": {} })
        ));
        assert!(matches!(
            classify_message(json!({ "id": 22, "method": "item/tool/call" })),
            AppServerEvent::ServerRequest(_)
        ));
        assert!(matches!(
            classify_message(json!({ "method": "turn/started" })),
            AppServerEvent::Notification(_)
        ));
        assert!(matches!(
            classify_message(json!({ "id": 22, "result": {} })),
            AppServerEvent::Response(_)
        ));
    }

    #[test]
    fn bounds_events_retained_while_waiting_for_an_rpc_response() {
        assert!(!event_queue_over_limit(0, 0, 1024));
        assert!(event_queue_over_limit(1024, 0, 1));
        assert!(event_queue_over_limit(0, 8 * 1024 * 1024, 1));
        assert!(event_queue_over_limit(0, usize::MAX, 1));
    }

    #[test]
    fn queued_events_are_drained_in_fifo_order_and_release_their_byte_budget() {
        let mut queued = VecDeque::from([
            StreamEvent {
                event: AppServerEvent::Notification(json!({"method":"first"})),
                encoded_bytes: 5,
            },
            StreamEvent {
                event: AppServerEvent::Notification(json!({"method":"second"})),
                encoded_bytes: 7,
            },
        ]);
        let mut queued_bytes = 12;

        assert_eq!(
            pop_queued_event(&mut queued, &mut queued_bytes),
            Some(AppServerEvent::Notification(json!({"method":"first"})))
        );
        assert_eq!(queued_bytes, 7);
        assert_eq!(
            pop_queued_event(&mut queued, &mut queued_bytes),
            Some(AppServerEvent::Notification(json!({"method":"second"})))
        );
        assert_eq!(queued_bytes, 0);
        assert!(queued.is_empty());
    }

    #[test]
    fn an_interrupted_server_response_marks_the_session_unusable() {
        let unusable = Arc::new(AtomicBool::new(false));
        drop(ResponseDeliveryGuard::new(Arc::clone(&unusable), None));
        assert!(unusable.load(Ordering::Acquire));
    }

    #[test]
    fn a_fully_written_server_response_keeps_the_session_usable() {
        let unusable = Arc::new(AtomicBool::new(false));
        let mut guard = ResponseDeliveryGuard::new(Arc::clone(&unusable), None);
        guard.complete();
        drop(guard);
        assert!(!unusable.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn bounded_line_reader_accepts_a_line_at_limit_and_rejects_longer_frames() {
        let input = b"abc\r\n12345\n";
        let mut reader = BufReader::new(&input[..]);
        let mut line = Vec::new();
        assert_eq!(
            read_limited_line(&mut reader, &mut line, 5).await.unwrap(),
            Some("abc".into())
        );
        assert!(matches!(
            read_limited_line(&mut reader, &mut line, 5).await,
            Err(LimitedLineError::TooLarge)
        ));
    }

    #[tokio::test]
    async fn cancelled_line_reads_preserve_bytes_consumed_before_the_next_stream_wakes() {
        let (mut 写入端, 读取端) = tokio::io::duplex(16);
        写入端.write_all(b"abc").await.unwrap();
        let mut 缓冲读取器 = BufReader::new(读取端);
        let mut line = Vec::new();
        {
            let mut read = Box::pin(read_limited_line(&mut 缓冲读取器, &mut line, 16));
            tokio::select! {
                result = &mut read => panic!("incomplete line unexpectedly completed: {result:?}"),
                _ = tokio::task::yield_now() => {}
            }
        }
        assert_eq!(line, b"abc");
        写入端.write_all(b"def\n").await.unwrap();
        assert_eq!(
            read_limited_line(&mut 缓冲读取器, &mut line, 16)
                .await
                .unwrap(),
            Some("abcdef".into())
        );
    }

    #[tokio::test]
    async fn malformed_rpc_responses_terminate_the_app_server_process() {
        let mut process = malformed_response_server().await;
        let response = process.request(17, "test/request", json!({})).await;
        assert!(
            matches!(
                &response,
                Err(AppServerError::响应信封无效 {
                    请求编号: 17,
                    终止错误: None
                })
            ),
            "unexpected RPC result: {response:?}"
        );
        assert!(process.try_wait().await.unwrap().is_some());

        let mut process = malformed_response_server().await;
        assert!(matches!(
            process
                .request_with_event_handler(17, "test/request", json!({}), |_| Ok(None))
                .await,
            Err(AppServerError::响应信封无效 {
                请求编号: 17,
                终止错误: None
            })
        ));
        assert!(process.try_wait().await.unwrap().is_some());
    }

    #[tokio::test]
    async fn remote_rpc_errors_preserve_the_codex_error_object() {
        let expected = json!({ "code": -32000, "message": "denied" });

        let mut process = remote_error_server().await;
        let response = process.request(17, "test/request", json!({})).await;
        assert!(matches!(
            &response,
            Err(AppServerError::Remote { 错误 }) if 错误 == &expected
        ));
        assert!(!response.unwrap_err().to_string().contains("denied"));
        process.terminate_and_wait().await.unwrap();

        let mut process = remote_error_server().await;
        let response = process
            .request_with_event_handler(17, "test/request", json!({}), |_| Ok(None))
            .await;
        assert!(matches!(
            &response,
            Err(AppServerError::Remote { 错误 }) if 错误 == &expected
        ));
        assert!(!response.unwrap_err().to_string().contains("denied"));
        process.terminate_and_wait().await.unwrap();
    }

    #[tokio::test]
    async fn same_id_server_request_is_answered_before_its_rpc_response() {
        let mut process = same_id_server_request_server().await;
        let mut observed_requests = 0;
        let response = process
            .request_with_event_handler(17, "test/request", json!({}), |event| match event {
                AppServerEvent::ServerRequest(request) => {
                    observed_requests += 1;
                    assert_eq!(request["id"], 17);
                    Ok(Some(json!({ "accepted": true })))
                }
                other => panic!("unexpected event: {other:?}"),
            })
            .await
            .unwrap();
        assert_eq!(observed_requests, 1);
        assert_eq!(response["result"]["ok"], true);
        process.terminate_and_wait().await.unwrap();
    }

    #[tokio::test]
    async fn notification_handler_cannot_write_a_json_rpc_response() {
        let mut process = notification_server().await;
        let response = process
            .request_with_event_handler(17, "test/request", json!({}), |event| match event {
                AppServerEvent::Notification(message) => {
                    assert_eq!(message["method"], "turn/started");
                    Ok(Some(json!({ "should_not_be_sent": true })))
                }
                other => panic!("unexpected event: {other:?}"),
            })
            .await;
        assert!(matches!(
            response,
            Err(AppServerError::EventHandler { source, .. })
                if matches!(*source, AppServerError::InvalidEventResponse)
        ));
        assert!(process.try_wait().await.unwrap().is_some());
    }

    #[tokio::test]
    async fn cancelling_an_in_flight_rpc_makes_the_session_unusable() {
        let mut process = test_app_server(
            "$null = [Console]::In.ReadLine(); Start-Sleep -Seconds 60",
            "IFS= read -r request; exec sleep 60",
        )
        .await;
        let cancelled = tokio::time::timeout(
            Duration::from_secs(2),
            process.request(17, "test/request", json!({})),
        )
        .await;
        assert!(
            cancelled.is_err(),
            "RPC unexpectedly completed: {cancelled:?}"
        );
        let next = tokio::time::timeout(
            Duration::from_secs(2),
            process.request(18, "test/request", json!({})),
        )
        .await;
        assert!(matches!(next, Ok(Err(AppServerError::SessionUnusable))));
        assert!(
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    if process.try_wait().await.unwrap().is_some() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .is_ok(),
            "cancelled RPC left its process tree running"
        );
        process.terminate_and_wait().await.unwrap();

        let mut process = test_app_server(
            "$null = [Console]::In.ReadLine(); Start-Sleep -Seconds 60",
            "IFS= read -r request; exec sleep 60",
        )
        .await;
        let cancelled = tokio::time::timeout(
            Duration::from_secs(2),
            process.request_with_event_handler(17, "test/request", json!({}), |_| Ok(None)),
        )
        .await;
        assert!(
            cancelled.is_err(),
            "RPC unexpectedly completed: {cancelled:?}"
        );
        let next = tokio::time::timeout(
            Duration::from_secs(2),
            process.request_with_event_handler(18, "test/request", json!({}), |_| Ok(None)),
        )
        .await;
        assert!(matches!(next, Ok(Err(AppServerError::SessionUnusable))));
        assert!(
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    if process.try_wait().await.unwrap().is_some() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .is_ok(),
            "cancelled RPC left its process tree running"
        );
        process.terminate_and_wait().await.unwrap();
    }
}
