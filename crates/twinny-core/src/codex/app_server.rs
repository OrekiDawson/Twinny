use std::path::Path;
use std::process::{ExitStatus, Stdio};

use serde_json::Value;
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

#[derive(Debug, Error)]
pub enum AppServerError {
    #[error("failed to start Codex App Server: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("Codex App Server I/O failed: {0}")]
    Io(#[source] std::io::Error),
    #[error("Codex App Server sent invalid JSONL: {0}")]
    Protocol(#[from] serde_json::Error),
}

#[derive(Debug, PartialEq)]
pub enum AppServerEvent {
    Message(Value),
    Stderr(String),
    StdoutClosed,
    StderrClosed,
    Exited(ExitStatus),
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
    exit_reported: bool,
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
            exit_reported: false,
        })
    }

    pub async fn send(&mut self, message: &Value) -> Result<(), AppServerError> {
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
        loop {
            if !self.stdout_open && !self.stderr_open && !self.exit_reported {
                self.exit_reported = true;
                return self
                    .child
                    .wait()
                    .await
                    .map(AppServerEvent::Exited)
                    .map_err(AppServerError::Io);
            }

            tokio::select! {
                line = self.stdout.next_line(), if self.stdout_open => match line {
                    Ok(Some(line)) => return Ok(AppServerEvent::Message(serde_json::from_str(&line)?)),
                    Ok(None) => {
                        self.stdout_open = false;
                        return Ok(AppServerEvent::StdoutClosed);
                    }
                    Err(error) => return Err(AppServerError::Io(error)),
                },
                line = self.stderr.next_line(), if self.stderr_open => match line {
                    Ok(Some(line)) => return Ok(AppServerEvent::Stderr(line)),
                    Ok(None) => {
                        self.stderr_open = false;
                        return Ok(AppServerEvent::StderrClosed);
                    }
                    Err(error) => return Err(AppServerError::Io(error)),
                },
            }
        }
    }

    pub async fn try_wait(&mut self) -> Result<Option<ExitStatus>, AppServerError> {
        self.child.try_wait().map_err(AppServerError::Io)
    }

    pub async fn terminate_and_wait(&mut self) -> Result<ExitStatus, AppServerError> {
        if self.child.try_wait().map_err(AppServerError::Io)?.is_none() {
            self.child.start_kill().map_err(AppServerError::Io)?;
        }
        self.child.wait().await.map_err(AppServerError::Io)
    }

    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }
}

impl Drop for AppServerProcess {
    fn drop(&mut self) {
        // Async callers should use terminate_and_wait so the exit status is reaped.
        // This synchronous fallback prevents an abandoned direct child from continuing work.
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

#[cfg(test)]
mod tests {
    use super::app_server_args;

    #[test]
    fn launches_the_official_stdio_app_server_entrypoint() {
        assert_eq!(app_server_args(), ["app-server", "--listen", "stdio://"]);
    }
}
