use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};

use thiserror::Error;
use tokio::process::{Child, Command};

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
    ) -> Result<Child, ProcessError> {
        let mut command = Command::new(&self.executable);
        command
            .args(self.arguments(script))
            .current_dir(working_directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        spawn_hidden(&mut command).map_err(ProcessError::Io)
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

#[derive(Debug, Error)]
pub enum ProcessError {
    #[error("failed to manage child process: {0}")]
    Io(#[from] io::Error),
    #[error("failed to terminate child process tree: {0}")]
    ProcessTreeTermination(String),
}

pub fn spawn_hidden(command: &mut Command) -> io::Result<Child> {
    hide_console_window(command);
    command.spawn()
}

pub async fn terminate_and_wait(child: &mut Child) -> Result<ExitStatus, ProcessError> {
    #[cfg(windows)]
    let mut tree_termination_error = None;
    #[cfg(not(windows))]
    let tree_termination_error: Option<String> = None;
    if child.try_wait()?.is_none() {
        #[cfg(windows)]
        if let Some(pid) = child.id()
            && let Err(error) = terminate_windows_process_tree(pid).await
        {
            tree_termination_error = Some(error.to_string());
            if child.try_wait()?.is_none() {
                child.start_kill()?;
            }
        }

        #[cfg(not(windows))]
        child.start_kill()?;
    }

    let status = child.wait().await?;
    if let Some(error) = tree_termination_error {
        return Err(ProcessError::ProcessTreeTermination(error));
    }
    Ok(status)
}

#[cfg(windows)]
async fn terminate_windows_process_tree(pid: u32) -> Result<(), ProcessError> {
    let mut command = Command::new("taskkill.exe");
    command
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let output = spawn_hidden(&mut command)?.wait_with_output().await?;
    if output.status.success() {
        Ok(())
    } else {
        Err(ProcessError::ProcessTreeTermination(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ))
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use tokio::io::AsyncReadExt;

    use super::{ShellCommand, ShellFlavor, terminate_and_wait};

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
    async fn shell_process_preserves_output_streams_and_exit_code() {
        #[cfg(windows)]
        let (shell, script) = (
            ShellCommand::new("pwsh.exe", ShellFlavor::PowerShell),
            "[Console]::Out.Write('stdout'); [Console]::Error.Write('stderr'); exit 17",
        );
        #[cfg(not(windows))]
        let (shell, script) = (
            ShellCommand::new("sh", ShellFlavor::Posix),
            "printf stdout; printf stderr >&2; exit 17",
        );

        let mut child = shell.spawn(script, Path::new(".")).await.unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let mut stdout_bytes = Vec::new();
        let mut stderr_bytes = Vec::new();
        stdout.read_to_end(&mut stdout_bytes).await.unwrap();
        stderr.read_to_end(&mut stderr_bytes).await.unwrap();
        let status = child.wait().await.unwrap();

        assert_eq!(stdout_bytes, b"stdout");
        assert_eq!(stderr_bytes, b"stderr");
        assert_eq!(status.code(), Some(17));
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

        let mut child = shell.spawn(script, Path::new(".")).await.unwrap();
        let status = terminate_and_wait(&mut child).await.unwrap();

        assert!(status.code().is_some());
    }
}
