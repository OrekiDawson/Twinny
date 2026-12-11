use std::{
    ffi::OsString,
    path::{Component, Path, PathBuf},
    process::ExitStatus,
    time::Duration,
};

use serde::Serialize;
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    time::timeout,
};

use crate::process::ProcessSpec;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    git: Option<Tool>,
    repository: Option<Repository>,
    repository_error: Option<&'static str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHubState {
    gh: Option<Tool>,
    authenticated: Option<bool>,
}

#[derive(Serialize)]
struct Tool {
    path: PathBuf,
    version: String,
}

#[derive(Serialize)]
struct Repository {
    branch: Option<String>,
    files: Vec<Change>,
}

#[derive(Serialize)]
struct Change {
    path: String,
    from: Option<String>,
    index: char,
    worktree: char,
}

pub async fn snapshot(directory: &Path) -> Snapshot {
    let git = tool("git", directory).await;
    let result = match &git {
        Some(git) => repository(&git.path, directory).await,
        None => Ok(None),
    };
    let (repository, repository_error) = match result {
        Ok(value) => (value, None),
        Err(error) => (None, Some(error)),
    };
    Snapshot {
        git,
        repository,
        repository_error,
    }
}

pub async fn github_state(directory: &Path) -> GitHubState {
    let gh = tool("gh", directory).await;
    let authenticated = match &gh {
        Some(gh) => run(
            &gh.path,
            directory,
            ["auth", "status", "--hostname", "github.com"],
            64 * 1024,
        )
        .await
        .ok()
        .map(|(exit, _)| exit.success()),
        None => None,
    };
    GitHubState { gh, authenticated }
}

#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ChangeAction {
    Stage { path: String },
    Unstage { path: String },
    Commit { message: String },
}

pub async fn diff(directory: &Path, path: &str, staged: bool) -> Result<String, &'static str> {
    let path = relative_path(path)?;
    let git = resolve("git", directory).await.ok_or("git_missing")?;
    let root = repository_root(&git, directory)
        .await?
        .ok_or("not_a_repository")?;
    let mut arguments = vec![
        "--literal-pathspecs",
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
    ];
    if staged {
        arguments.push("--cached");
    }
    let files = changes(&git, &root).await?.files;
    let file = files
        .iter()
        .find(|file| file.path == path)
        .ok_or("invalid_path")?;
    if !staged && file.worktree == '?' && !path.ends_with('/') {
        let (exit, bytes) = run(
            &git,
            &root,
            [
                "diff",
                "--no-index",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--",
                "/dev/null",
                path,
            ],
            2 * 1024 * 1024,
        )
        .await?;
        return if matches!(exit.code(), Some(0 | 1)) {
            String::from_utf8(bytes).map_err(|_| "unsupported_paths")
        } else {
            Err("command_failed")
        };
    }
    arguments.extend(["--", path]);
    if let Some(old) = file.from.as_deref() {
        arguments.push(relative_path(old)?);
    }
    text(&git, &root, arguments, 2 * 1024 * 1024).await
}

pub async fn change(directory: &Path, action: ChangeAction) -> Result<(), &'static str> {
    let git = resolve("git", directory).await.ok_or("git_missing")?;
    let root = repository_root(&git, directory)
        .await?
        .ok_or("not_a_repository")?;
    let files;
    let arguments = match &action {
        ChangeAction::Stage { path } | ChangeAction::Unstage { path } => {
            let path = relative_path(path)?;
            files = changes(&git, &root).await?.files;
            let file = files
                .iter()
                .find(|file| file.path == path)
                .ok_or("invalid_path")?;
            let mut arguments = if matches!(action, ChangeAction::Stage { .. }) {
                vec!["--literal-pathspecs", "add", "--", path]
            } else {
                let (head, _) = run(&git, &root, ["rev-parse", "--verify", "HEAD"], 4096).await?;
                if head.success() {
                    vec!["--literal-pathspecs", "restore", "--staged", "--", path]
                } else {
                    // An unborn branch has no tree to restore the index from.
                    vec!["--literal-pathspecs", "rm", "--cached", "--", path]
                }
            };
            if let Some(old) = file.from.as_deref() {
                arguments.push(relative_path(old)?);
            }
            arguments
        }
        ChangeAction::Commit { message } => {
            let message = message.trim();
            if message.is_empty() || message.len() > 8192 || message.contains('\0') {
                return Err("invalid_message");
            }
            vec!["commit", "-m", message]
        }
    };
    text(&git, &root, arguments, 64 * 1024).await.map(|_| ())
}

async fn repository(git: &Path, directory: &Path) -> Result<Option<Repository>, &'static str> {
    let Some(root) = repository_root(git, directory).await? else {
        return Ok(None);
    };
    changes(git, &root).await.map(Some)
}

async fn changes(git: &Path, root: &Path) -> Result<Repository, &'static str> {
    let status = text(
        git,
        root,
        [
            "-c",
            "core.fsmonitor=false",
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "-b",
        ],
        2 * 1024 * 1024,
    )
    .await?;
    parse_status(&status)
}

async fn repository_root(git: &Path, directory: &Path) -> Result<Option<PathBuf>, &'static str> {
    let (exit, output) = run(git, directory, ["rev-parse", "--show-toplevel"], 64 * 1024).await?;
    if !exit.success() {
        let directory = directory.to_owned();
        let metadata = tokio::task::spawn_blocking(move || {
            for parent in directory.ancestors() {
                match parent.join(".git").symlink_metadata() {
                    Ok(_) => return Ok(true),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => return Err("repository_unavailable"),
                }
            }
            Ok(false)
        })
        .await
        .map_err(|_| "repository_unavailable")??;
        return if metadata {
            Err("repository_unavailable")
        } else {
            Ok(None)
        };
    }
    let output = String::from_utf8(output).map_err(|_| "unsupported_paths")?;
    let root = PathBuf::from(output.trim_end_matches(['\r', '\n']));
    root.is_absolute()
        .then_some(Some(root))
        .ok_or("invalid_status")
}

fn parse_status(status: &str) -> Result<Repository, &'static str> {
    let mut fields = status.split_terminator('\0');
    let branch = fields
        .next()
        .and_then(|line| line.strip_prefix("## "))
        .ok_or("invalid_status")?;
    let mut files = Vec::new();
    while let Some(field) = fields.next() {
        let Some(prefix) = field.get(..3) else {
            return Err("invalid_status");
        };
        let [index, worktree, b' '] = prefix.as_bytes() else {
            return Err("invalid_status");
        };
        let path = field[3..].to_owned();
        let from = if matches!(index, b'R' | b'C') || matches!(worktree, b'R' | b'C') {
            Some(fields.next().ok_or("invalid_status")?.to_owned())
        } else {
            None
        };
        files.push(Change {
            path,
            from,
            index: char::from(*index),
            worktree: char::from(*worktree),
        });
    }
    let 分支 = branch
        .strip_prefix("No commits yet on ")
        .unwrap_or(branch)
        .split("...")
        .next()
        .filter(|名称| *名称 != "HEAD (no branch)");
    Ok(Repository {
        branch: 分支.map(str::to_owned),
        files,
    })
}

fn relative_path(path: &str) -> Result<&str, &'static str> {
    if path.is_empty()
        || path.contains('\0')
        || path.len() > 16_384
        || !Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err("invalid_path");
    }
    Ok(path)
}

async fn tool(name: &'static str, directory: &Path) -> Option<Tool> {
    let path = resolve(name, directory).await?;
    let output = text(&path, directory, ["--version"], 4096).await.ok()?;
    Some(Tool {
        path,
        version: output.lines().next()?.trim().to_owned(),
    })
}

async fn resolve(name: &'static str, directory: &Path) -> Option<PathBuf> {
    let directory = directory.to_owned();
    tokio::task::spawn_blocking(move || {
        let executable = if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_owned()
        };
        let path = std::env::var_os("PATH")?;
        let directory = directory.canonicalize().ok()?;
        std::env::split_paths(&path)
            .filter(|path| path.is_absolute())
            .filter_map(|path| path.join(&executable).canonicalize().ok())
            .find(|path| !path.starts_with(&directory) && path.is_file())
    })
    .await
    .ok()
    .flatten()
}

async fn text<I>(tool: &Path, directory: &Path, args: I, cap: u64) -> Result<String, &'static str>
where
    I: IntoIterator,
    I::Item: Into<OsString>,
{
    let (exit, bytes) = run(tool, directory, args, cap).await?;
    if !exit.success() {
        return Err("command_failed");
    }
    String::from_utf8(bytes).map_err(|_| "unsupported_paths")
}

async fn run<I>(
    tool: &Path,
    directory: &Path,
    args: I,
    cap: u64,
) -> Result<(ExitStatus, Vec<u8>), &'static str>
where
    I: IntoIterator,
    I::Item: Into<OsString>,
{
    let mut child = ProcessSpec::new(tool, directory)
        .args(args)
        .env("NO_COLOR", "1")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .spawn()
        .map_err(|_| "tool_unavailable")?;
    drop(child.take_stdin());
    let stdout = child.take_stdout().ok_or("tool_unavailable")?;
    let stderr = child.take_stderr().ok_or("tool_unavailable")?;
    let result = timeout(Duration::from_secs(20), async {
        let (exit, output, _) = tokio::try_join!(
            async { child.wait().await.map_err(|_| "command_failed") },
            bounded(stdout, cap),
            bounded(stderr, 128 * 1024),
        )?;
        Ok((exit, output))
    })
    .await
    .unwrap_or(Err("command_timed_out"));
    if result.is_err() {
        let _ = child.terminate_and_wait().await;
    }
    result
}

async fn bounded(stream: impl AsyncRead + Unpin, cap: u64) -> Result<Vec<u8>, &'static str> {
    let mut output = Vec::new();
    stream
        .take(cap + 1)
        .read_to_end(&mut output)
        .await
        .map_err(|_| "command_failed")?;
    if output.len() as u64 > cap {
        return Err("output_too_large");
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retains_rename_edges_and_staged_state() {
        let status =
            parse_status("## topic\0R  new path\0old path\0?? new\0 M edited.rs\0").unwrap();
        assert_eq!(status.branch.as_deref(), Some("topic"));
        assert_eq!(status.files.len(), 3);
        assert_eq!(status.files[0].from.as_deref(), Some("old path"));
        assert_eq!(status.files[0].index, 'R');
        assert_eq!(status.files[1].path, "new");
        assert_eq!(status.files[2].worktree, 'M');
        assert!(relative_path("../elsewhere").is_err());
    }

    #[tokio::test]
    async fn stages_and_unstages_on_unborn_branch_then_commits() {
        let mut random = [0; 8];
        getrandom::fill(&mut random).unwrap();
        let directory = std::env::temp_dir().join(format!(
            "twinny-source-control-{:016x}",
            u64::from_le_bytes(random)
        ));
        std::fs::create_dir(&directory).unwrap();
        let git = resolve("git", &directory)
            .await
            .expect("Git available in test environment");
        text(&git, &directory, ["init", "-q"], 4096).await.unwrap();
        for (key, value) in [
            ("user.name", "Twinny"),
            ("user.email", "twinny@example.invalid"),
        ] {
            text(&git, &directory, ["config", "--local", key, value], 4096)
                .await
                .unwrap();
        }
        let path = "changed file.txt";
        std::fs::write(directory.join(path), "working content\n").unwrap();
        assert!(
            diff(&directory, path, false)
                .await
                .unwrap()
                .contains("+working content")
        );
        change(&directory, ChangeAction::Stage { path: path.into() })
            .await
            .unwrap();
        assert!(
            diff(&directory, path, true)
                .await
                .unwrap()
                .contains("+working content")
        );
        change(&directory, ChangeAction::Unstage { path: path.into() })
            .await
            .unwrap();
        let repository = repository(&git, &directory).await.unwrap().unwrap();
        assert_eq!(repository.files[0].index, '?');
        assert_eq!(
            std::fs::read_to_string(directory.join(path)).unwrap(),
            "working content\n"
        );
        change(&directory, ChangeAction::Stage { path: path.into() })
            .await
            .unwrap();
        change(
            &directory,
            ChangeAction::Commit {
                message: "测试：保存工作区内容".into(),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            text(&git, &directory, ["log", "-1", "--format=%s"], 4096)
                .await
                .unwrap()
                .trim(),
            "测试：保存工作区内容"
        );
        std::fs::remove_dir_all(directory).unwrap();
    }
}
