use std::collections::VecDeque;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use serde_json::{Value, json};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

const MAX_QUEUED_EVENTS: usize = 1024;
const MAX_QUEUED_EVENT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum AppServerError {
    #[error("failed to start Codex App Server: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("Codex App Server I/O failed: {0}")]
    Io(#[source] std::io::Error),
    #[error("Codex App Server sent invalid JSONL: {0}")]
    Protocol(#[from] serde_json::Error),
    #[error("Codex App Server rejected a request")]
    Remote,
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
    #[error("Codex App Server exited before replying (code: {0:?})")]
    ProcessExited(Option<i32>),
    #[error(
        "Codex App Server event buffer exceeded its safe limit; this RPC was cancelled, process termination was attempted, and it must not be retried (termination error: {termination_error:?})"
    )]
    EventBufferLimit { termination_error: Option<String> },
}

#[derive(Debug, PartialEq)]
pub enum AppServerEvent {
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

/// Owns one official `codex app-server --listen stdio://` child and its JSONL streams.
/// Each Twinny session owns a separate instance; Codex protocol semantics remain upstream.
pub struct AppServerProcess {
    child: Child,
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
    stderr: Lines<BufReader<ChildStderr>>,
    stdout_open: bool,
    stderr_open: bool,
    queued_events: VecDeque<StreamEvent>,
    queued_event_bytes: usize,
    unusable: Arc<AtomicBool>,
    terminated: bool,
}

struct ResponseDeliveryGuard {
    unusable: Arc<AtomicBool>,
    armed: bool,
}

impl ResponseDeliveryGuard {
    fn new(unusable: Arc<AtomicBool>) -> Self {
        Self {
            unusable,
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
            stdout: BufReader::new(stdout).lines(),
            stderr: BufReader::new(stderr).lines(),
            stdout_open: true,
            stderr_open: true,
            queued_events: VecDeque::new(),
            queued_event_bytes: 0,
            unusable: Arc::new(AtomicBool::new(false)),
            terminated: false,
        })
    }

    pub async fn send(&mut self, message: &Value) -> Result<(), AppServerError> {
        self.ensure_usable()?;
        let encoded = serde_json::to_vec(message)?;
        self.stdin
            .write_all(&encoded)
            .await
            .map_err(AppServerError::Io)?;
        self.stdin
            .write_all(b"\n")
            .await
            .map_err(AppServerError::Io)?;
        self.stdin.flush().await.map_err(AppServerError::Io)
    }

    pub async fn next_event(&mut self) -> Result<AppServerEvent, AppServerError> {
        if self.unusable.load(Ordering::Acquire) {
            return Err(AppServerError::SessionUnusable);
        }
        if let Some(event) = pop_queued_event(&mut self.queued_events, &mut self.queued_event_bytes)
        {
            return Ok(event);
        }
        self.read_stream_event().await.map(|event| event.event)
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

        loop {
            match self.read_stream_event().await? {
                StreamEvent {
                    event: AppServerEvent::Message(message),
                    ..
                } if is_response_to(&message, id) => {
                    return if message.get("error").is_some() {
                        Err(AppServerError::Remote)
                    } else {
                        Ok(message)
                    };
                }
                StreamEvent {
                    event: AppServerEvent::Exited(status),
                    ..
                } => {
                    return Err(AppServerError::ProcessExited(status.code()));
                }
                event => {
                    if let Err(AppServerError::EventBufferLimit { .. }) = self.queue_event(event) {
                        self.queued_events.clear();
                        self.queued_event_bytes = 0;
                        self.unusable.store(true, Ordering::Release);
                        let termination_error = self
                            .terminate_and_wait()
                            .await
                            .err()
                            .map(|error| error.to_string());
                        return Err(AppServerError::EventBufferLimit { termination_error });
                    }
                }
            }
        }
    }

    /// Sends one RPC while delivering unrelated notifications and server requests
    /// directly to the caller instead of buffering them. A returned JSON value is
    /// sent back to Codex as the response to that server request.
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
        while let Some(event) =
            pop_queued_event(&mut self.queued_events, &mut self.queued_event_bytes)
        {
            if let AppServerEvent::Exited(status) = event {
                return Err(AppServerError::ProcessExited(status.code()));
            }
            self.deliver_event(event, &mut on_event).await?;
        }

        self.send(&request_envelope(id, method, params)).await?;
        loop {
            match self.read_stream_event().await? {
                StreamEvent {
                    event: AppServerEvent::Message(message),
                    ..
                } if is_response_to(&message, id) => {
                    return if message.get("error").is_some() {
                        Err(AppServerError::Remote)
                    } else {
                        Ok(message)
                    };
                }
                StreamEvent {
                    event: AppServerEvent::Exited(status),
                    ..
                } => return Err(AppServerError::ProcessExited(status.code())),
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
        let response = match on_event(event) {
            Ok(response) => response,
            Err(error) => return Err(self.fail_event_handling(error).await),
        };

        if let Some(response) = response {
            let mut guard = ResponseDeliveryGuard::new(Arc::clone(&self.unusable));
            if let Err(error) = self.send(&response).await {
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
    pub async fn list_models(
        &mut self,
        request_id: u64,
        provider_id: Option<&str>,
    ) -> Result<Value, AppServerError> {
        let request = model_list_request(request_id, provider_id);
        self.request(request_id, "model/list", request["params"].clone())
            .await
    }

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

        tokio::select! {
            line = self.stdout.next_line(), if self.stdout_open => match line {
                Ok(Some(line)) => {
                    let encoded_bytes = line.len();
                    Ok(StreamEvent { event: AppServerEvent::Message(serde_json::from_str(&line)?), encoded_bytes })
                },
                Ok(None) => {
                    self.stdout_open = false;
                    Ok(StreamEvent { event: AppServerEvent::StdoutClosed, encoded_bytes: 0 })
                }
                Err(error) => Err(AppServerError::Io(error)),
            },
            line = self.stderr.next_line(), if self.stderr_open => match line {
                Ok(Some(line)) => {
                    let encoded_bytes = line.len();
                    Ok(StreamEvent { event: AppServerEvent::Stderr(line), encoded_bytes })
                },
                Ok(None) => {
                    self.stderr_open = false;
                    Ok(StreamEvent { event: AppServerEvent::StderrClosed, encoded_bytes: 0 })
                }
                Err(error) => Err(AppServerError::Io(error)),
            },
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
        let tree_termination_error: Option<String> = None;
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
            self.child.start_kill().map_err(AppServerError::Io)?;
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

fn is_response_to(message: &Value, id: u64) -> bool {
    message.get("id") == Some(&Value::from(id))
        && message.get("method").is_none()
        && (message.get("result").is_some() || message.get("error").is_some())
}

fn event_queue_over_limit(queue_len: usize, queued_bytes: usize, event_bytes: usize) -> bool {
    queue_len >= MAX_QUEUED_EVENTS
        || queued_bytes.saturating_add(event_bytes) > MAX_QUEUED_EVENT_BYTES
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
        #[cfg(windows)]
        if let Some(pid) = self.child.id() {
            use std::os::windows::process::CommandExt;
            let mut command = std::process::Command::new("taskkill.exe");
            command
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
            if command.spawn().is_err() {
                let _ = self.child.start_kill();
            }
        }
        let _ = self.child.start_kill();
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

pub fn model_list_request(request_id: u64, provider_id: Option<&str>) -> Value {
    let params = provider_id
        .map(|provider_id| json!({ "modelProvider": provider_id }))
        .unwrap_or_else(|| json!({}));
    request_envelope(request_id, "model/list", params)
}

#[cfg(test)]
mod tests {
    use super::{
        AppServerEvent, ResponseDeliveryGuard, StreamEvent, app_server_args,
        event_queue_over_limit, is_response_to, model_list_request, pop_queued_event,
    };
    use serde_json::json;
    use std::collections::VecDeque;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    #[test]
    fn launches_the_official_stdio_app_server_entrypoint() {
        assert_eq!(app_server_args(), ["app-server", "--listen", "stdio://"]);
    }

    #[test]
    fn delegates_dynamic_model_discovery_to_the_official_app_server() {
        assert_eq!(
            model_list_request(17, Some("deepseek")),
            json!({ "id": 17, "method": "model/list", "params": { "modelProvider": "deepseek" } })
        );
        assert_eq!(
            model_list_request(18, None),
            json!({ "id": 18, "method": "model/list", "params": {} })
        );
    }

    #[test]
    fn does_not_consume_a_server_request_as_an_rpc_response_with_the_same_id() {
        assert!(!is_response_to(
            &json!({ "id": 17, "method": "item/tool/call", "params": {} }),
            17
        ));
        assert!(is_response_to(&json!({ "id": 17, "result": {} }), 17));
        assert!(is_response_to(
            &json!({ "id": 17, "error": { "code": -1 } }),
            17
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
                event: AppServerEvent::Message(json!({"method":"first"})),
                encoded_bytes: 5,
            },
            StreamEvent {
                event: AppServerEvent::Message(json!({"method":"second"})),
                encoded_bytes: 7,
            },
        ]);
        let mut queued_bytes = 12;

        assert_eq!(
            pop_queued_event(&mut queued, &mut queued_bytes),
            Some(AppServerEvent::Message(json!({"method":"first"})))
        );
        assert_eq!(queued_bytes, 7);
        assert_eq!(
            pop_queued_event(&mut queued, &mut queued_bytes),
            Some(AppServerEvent::Message(json!({"method":"second"})))
        );
        assert_eq!(queued_bytes, 0);
        assert!(queued.is_empty());
    }

    #[test]
    fn an_interrupted_server_response_marks_the_session_unusable() {
        let unusable = Arc::new(AtomicBool::new(false));
        drop(ResponseDeliveryGuard::new(Arc::clone(&unusable)));
        assert!(unusable.load(Ordering::Acquire));
    }

    #[test]
    fn a_fully_written_server_response_keeps_the_session_usable() {
        let unusable = Arc::new(AtomicBool::new(false));
        let mut guard = ResponseDeliveryGuard::new(Arc::clone(&unusable));
        guard.complete();
        drop(guard);
        assert!(!unusable.load(Ordering::Acquire));
    }
}
