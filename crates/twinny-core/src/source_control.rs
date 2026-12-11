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
    #[serde(rename = "worktreeUnconfirmed")]
    工作区待核实: bool,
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
    CreateBranch { name: String },
    SwitchBranch { name: String },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct 本地仓库导航 {
    branches: Vec<本地分支>,
    worktrees: Vec<工作树>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct 本地分支 {
    name: String,
    current: bool,
    worktree: Option<PathBuf>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct 工作树 {
    directory: PathBuf,
    branch: Option<String>,
    current: bool,
    unavailable: bool,
}

pub async fn 核验关联工作树(项目: &Path, 目标: &Path) -> Result<PathBuf, &'static str> {
    let (导航, 根, 项目共同目录, 目标共同目录) = tokio::try_join!(
        查询本地仓库导航(项目),
        查询工作树根(目标),
        查询共同仓库目录(项目),
        查询共同仓库目录(目标),
    )?;
    if 根 != 目标 {
        return Err("worktree_unavailable");
    }
    let 已登记 = tokio::task::spawn_blocking(move || {
        let 同仓库 = 项目共同目录 == 目标共同目录
            || same_file::is_same_file(&项目共同目录, &目标共同目录).unwrap_or(false);
        let 匹配 = 同仓库
            && 导航
                .worktrees
                .into_iter()
                .filter(|工作树| !工作树.unavailable)
                .any(|工作树| {
                    工作树.directory == 根
                        || same_file::is_same_file(&工作树.directory, &根).unwrap_or(false)
                });
        匹配.then_some(根)
    })
    .await
    .map_err(|_| "worktree_unavailable")?;
    已登记.ok_or("worktree_unavailable")
}

async fn 查询共同仓库目录(目录: &Path) -> Result<PathBuf, &'static str> {
    let git = resolve("git", 目录).await.ok_or("git_missing")?;
    let 输出 = text(
        &git,
        目录,
        ["rev-parse", "--path-format=absolute", "--git-common-dir"],
        64 * 1024,
    )
    .await?;
    let 路径 = PathBuf::from(输出.trim_end_matches(['\r', '\n']));
    if !路径.is_absolute() {
        return Err("invalid_status");
    }
    Ok(路径)
}

pub async fn 查询工作树根(目录: &Path) -> Result<PathBuf, &'static str> {
    let git = resolve("git", 目录).await.ok_or("git_missing")?;
    let 根 = repository_root(&git, 目录)
        .await?
        .ok_or("not_a_repository")?;
    tokio::task::spawn_blocking(move || 根.canonicalize())
        .await
        .map_err(|_| "repository_unavailable")?
        .map_err(|_| "repository_unavailable")
}

pub async fn 查询本地仓库导航(目录: &Path) -> Result<本地仓库导航, &'static str> {
    let git = resolve("git", 目录).await.ok_or("git_missing")?;
    let 工作树根 = repository_root(&git, 目录)
        .await?
        .ok_or("not_a_repository")?;
    let (分支, 工作树列表) = tokio::try_join!(
        text(
            &git,
            &工作树根,
            [
                "for-each-ref",
                "--sort=refname",
                "--format=%(refname)%00%(HEAD)%00%(worktreepath)%00",
                "refs/heads"
            ],
            2 * 1024 * 1024
        ),
        text(
            &git,
            &工作树根,
            ["worktree", "list", "--porcelain", "-z"],
            2 * 1024 * 1024
        ),
    )?;
    let branches = 分支
        .split_terminator("\0\n")
        .map(|记录| {
            let mut 字段 = 记录.split('\0');
            let 名称 = 字段
                .next()
                .and_then(|名称| 名称.strip_prefix("refs/heads/"))
                .ok_or("invalid_status")?;
            let 当前 = 字段.next().ok_or("invalid_status")? == "*";
            let 检出位置 = 字段
                .next()
                .filter(|路径| !路径.is_empty())
                .map(PathBuf::from);
            Ok(本地分支 {
                name: 名称.into(),
                current: 当前,
                worktree: 检出位置,
            })
        })
        .collect::<Result<Vec<_>, &'static str>>()?;
    let mut worktrees = 工作树列表
        .split_terminator("\0\0")
        .map(|记录| {
            let mut 字段 = 记录.split_terminator('\0');
            let directory = 字段
                .next()
                .and_then(|行| 行.strip_prefix("worktree "))
                .map(PathBuf::from)
                .filter(|路径| 路径.is_absolute())
                .ok_or("invalid_status")?;
            let mut branch = None;
            let mut unavailable = false;
            for 行 in 字段 {
                if let Some(名称) = 行.strip_prefix("branch refs/heads/") {
                    branch = Some(名称.to_owned());
                } else if 行 == "bare" || 行 == "prunable" || 行.starts_with("prunable ") {
                    unavailable = true;
                }
            }
            let current = directory == 工作树根;
            Ok(工作树 {
                directory,
                branch,
                current,
                unavailable,
            })
        })
        .collect::<Result<Vec<_>, &'static str>>()?;
    if !worktrees.iter().any(|项目| 项目.current) {
        worktrees = tokio::task::spawn_blocking(move || {
            if let Some(当前) = worktrees.iter_mut().find(|项目| {
                !项目.unavailable
                    && same_file::is_same_file(&项目.directory, &工作树根).unwrap_or(false)
            }) {
                当前.current = true;
            }
            worktrees
        })
        .await
        .map_err(|_| "repository_unavailable")?;
    }
    Ok(本地仓库导航 {
        branches,
        worktrees,
    })
}

pub async fn diff(directory: &Path, path: &str, staged: bool) -> Result<String, &'static str> {
    let path = relative_path(path)?;
    let git = resolve("git", directory).await.ok_or("git_missing")?;
    let root = repository_root(&git, directory)
        .await?
        .ok_or("not_a_repository")?;
    let (预览参数, _) = 只读预览参数(&git, &root).await?;
    let mut arguments = vec![
        "--literal-pathspecs",
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--ignore-submodules=dirty",
        "--submodule=short",
    ];
    if staged {
        arguments.push("--cached");
    }
    let files = 读取变更(&git, &root, &预览参数).await?.files;
    let file = files
        .iter()
        .find(|file| file.path == path)
        .ok_or("invalid_path")?;
    if !staged && file.worktree == '?' && !path.ends_with('/') {
        let (exit, bytes) = run(
            &git,
            &root,
            预览参数.iter().map(String::as_str).chain([
                "diff",
                "--no-index",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--",
                "/dev/null",
                path,
            ]),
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
    text(
        &git,
        &root,
        预览参数.iter().map(String::as_str).chain(arguments),
        2 * 1024 * 1024,
    )
    .await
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
                    vec![
                        "--literal-pathspecs",
                        "rm",
                        "--cached",
                        "--force",
                        "--",
                        path,
                    ]
                }
            };
            if let Some(old) = file.from.as_deref()
                && (!matches!(action, ChangeAction::Stage { .. }) || file.worktree == 'R')
            {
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
        ChangeAction::CreateBranch { name } | ChangeAction::SwitchBranch { name } => {
            let 引用 = format!("refs/heads/{name}");
            if name.is_empty()
                || name.len() > 1024
                || name.starts_with('-')
                || name.contains('\0')
                || text(&git, &root, ["check-ref-format", 引用.as_str()], 4096)
                    .await
                    .is_err()
            {
                return Err("invalid_branch");
            }
            if matches!(action, ChangeAction::CreateBranch { .. }) {
                text(&git, &root, ["rev-parse", "--verify", "HEAD"], 4096)
                    .await
                    .map_err(|_| "branch_needs_commit")?;
                vec!["switch", "--no-recurse-submodules", "--create", name]
            } else {
                text(
                    &git,
                    &root,
                    ["show-ref", "--verify", "--", 引用.as_str()],
                    4096,
                )
                .await
                .map_err(|_| "branch_missing")?;
                vec![
                    "switch",
                    "--no-guess",
                    "--no-recurse-submodules",
                    "--",
                    name,
                ]
            }
        }
    };
    text(&git, &root, arguments, 64 * 1024).await.map(|_| ())
}

async fn repository(git: &Path, directory: &Path) -> Result<Option<Repository>, &'static str> {
    let Some(root) = repository_root(git, directory).await? else {
        return Ok(None);
    };
    let (预览参数, 已配置过滤器) = 只读预览参数(git, &root).await?;
    let mut 状态 = 读取变更(git, &root, &预览参数).await?;
    if 已配置过滤器.is_empty() {
        return Ok(Some(状态));
    }
    let 候选 = 状态
        .files
        .iter()
        .filter(|文件| 文件.worktree == 'M')
        .collect::<Vec<_>>();
    if 候选.is_empty() {
        return Ok(Some(状态));
    }
    let mut 输入 = Vec::new();
    for 文件 in &候选 {
        输入.extend_from_slice(文件.path.as_bytes());
        输入.push(0);
    }
    let 属性 = run_with_input(
        git,
        &root,
        ["check-attr", "-z", "--stdin", "filter"],
        4 * 1024 * 1024,
        输入,
    )
    .await
    .ok()
    .filter(|(退出, _)| 退出.success())
    .and_then(|(_, 属性)| String::from_utf8(属性).ok());
    let 待核实 = 属性.as_deref().and_then(|属性| {
        let mut 字段 = 属性.split_terminator('\0');
        let mut 待核实 = std::collections::BTreeSet::new();
        for 文件 in &候选 {
            if 字段.next() != Some(文件.path.as_str()) || 字段.next() != Some("filter") {
                return None;
            }
            let 值 = 字段.next()?;
            if !matches!(值, "unspecified" | "unset") && 已配置过滤器.contains(值) {
                待核实.insert(文件.path.clone());
            }
        }
        字段.next().is_none().then_some(待核实)
    });
    for 文件 in &mut 状态.files {
        if 文件.worktree == 'M' {
            文件.工作区待核实 = 待核实.as_ref().is_none_or(|名单| 名单.contains(&文件.path));
        }
    }
    Ok(Some(状态))
}

async fn changes(git: &Path, root: &Path) -> Result<Repository, &'static str> {
    let (预览参数, _) = 只读预览参数(git, root).await?;
    读取变更(git, root, &预览参数).await
}

async fn 只读预览参数(
    git可执行文件路径: &Path,
    工作树根目录: &Path,
) -> Result<(Vec<String>, std::collections::BTreeSet<String>), &'static str> {
    let (状态, 输出) = run(
        git可执行文件路径,
        工作树根目录,
        [
            "config",
            "--null",
            "--get-regexp",
            "^filter[.].+[.](clean|smudge|process|required)$",
        ],
        128 * 1024,
    )
    .await?;
    if !matches!(状态.code(), Some(0 | 1)) {
        return Err("repository_unavailable");
    }
    let 配置项 = String::from_utf8(输出).map_err(|_| "invalid_status")?;
    let mut 参数 = vec![
        "--no-optional-locks".to_owned(),
        "-c".to_owned(),
        "core.fsmonitor=false".to_owned(),
    ];
    let mut 已处理 = std::collections::BTreeSet::new();
    let mut 有清理设置 = std::collections::BTreeMap::new();
    for 配置项 in 配置项.split_terminator('\0') {
        let (键, 值) = 配置项.split_once('\n').unwrap_or((配置项, ""));
        let (过滤器, 项) = 键.rsplit_once('.').ok_or("invalid_status")?;
        if matches!(项, "clean" | "process") {
            有清理设置.insert((过滤器, 项), !值.is_empty());
        }
        if 过滤器.contains(['=', '\n', '\r']) {
            return Err("invalid_status");
        }
        if 已处理.insert(过滤器) {
            for 项 in ["clean=", "smudge=", "process=", "required=false"] {
                参数.extend(["-c".to_owned(), format!("{过滤器}.{项}")]);
            }
        }
    }
    let 已配置过滤器 = 有清理设置
        .into_iter()
        .filter(|(_, 存在)| *存在)
        .map(|((过滤器, _), _)| 过滤器["filter.".len()..].to_owned())
        .collect();
    Ok((参数, 已配置过滤器))
}

async fn 读取变更(
    git: &Path,
    root: &Path,
    预览参数: &[String],
) -> Result<Repository, &'static str> {
    let status = text(
        git,
        root,
        预览参数.iter().map(String::as_str).chain([
            "status",
            "--porcelain=v1",
            "--ignore-submodules=dirty",
            "-z",
            "-b",
        ]),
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
            工作区待核实: false,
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
    run_with_input(tool, directory, args, cap, Vec::new()).await
}

async fn run_with_input<I>(
    tool: &Path,
    directory: &Path,
    args: I,
    cap: u64,
    输入: Vec<u8>,
) -> Result<(ExitStatus, Vec<u8>), &'static str>
where
    I: IntoIterator,
    I::Item: Into<OsString>,
{
    use tokio::io::AsyncWriteExt;

    let mut child = ProcessSpec::new(tool, directory)
        .args(args)
        .env("NO_COLOR", "1")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .spawn()
        .map_err(|_| "tool_unavailable")?;
    let mut stdin = child.take_stdin().ok_or("tool_unavailable")?;
    let stdout = child.take_stdout().ok_or("tool_unavailable")?;
    let stderr = child.take_stderr().ok_or("tool_unavailable")?;
    let result = timeout(Duration::from_secs(20), async {
        let (exit, _, output, _) = tokio::try_join!(
            async { child.wait().await.map_err(|_| "command_failed") },
            async move { stdin.write_all(&输入).await.map_err(|_| "command_failed") },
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
        std::fs::write(directory.join(path), "updated after staging\n").unwrap();
        change(&directory, ChangeAction::Unstage { path: path.into() })
            .await
            .unwrap();
        let 未暂存 = repository(&git, &directory).await.unwrap().unwrap();
        assert_eq!(未暂存.files[0].index, '?');
        assert_eq!(
            std::fs::read_to_string(directory.join(path)).unwrap(),
            "updated after staging\n"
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
        // 已暂存重命名时，后续编辑只更新新路径。
        let 新路径 = "renamed file.txt";
        text(&git, &directory, ["mv", "--", path, 新路径], 4096)
            .await
            .unwrap();
        std::fs::write(directory.join(新路径), "changed after rename\n").unwrap();
        change(
            &directory,
            ChangeAction::Stage {
                path: 新路径.into(),
            },
        )
        .await
        .unwrap();
        assert!(
            diff(&directory, 新路径, true)
                .await
                .unwrap()
                .contains("+changed after rename")
        );

        // 普通状态和 Diff 应从工作区读取文本，不依赖配置的外部过滤器。
        std::fs::write(directory.join(".gitattributes"), "*.txt filter=preview\n").unwrap();
        for (键, 值) in [
            ("filter.preview.clean", "twinny-nonexistent-preview-filter"),
            (
                "filter.preview.process",
                "twinny-nonexistent-preview-filter",
            ),
        ] {
            text(&git, &directory, ["config", "--local", 键, 值], 4096)
                .await
                .unwrap();
        }
        use std::io::Write;
        let mut 配置 = std::fs::OpenOptions::new()
            .append(true)
            .open(directory.join(".git/config"))
            .unwrap();
        配置
            .write_all(b"\n[filter \"preview\"]\n required\n")
            .unwrap();
        drop(配置);
        std::fs::write(directory.join(新路径), "visible raw text\n").unwrap();
        let 状态 = repository(&git, &directory).await.unwrap().unwrap();
        assert!(
            状态
                .files
                .iter()
                .any(|文件| 文件.path == 新路径 && 文件.工作区待核实)
        );
        assert!(
            diff(&directory, 新路径, false)
                .await
                .unwrap()
                .contains("+visible raw text")
        );
        std::fs::remove_dir_all(directory).unwrap();
    }
    #[tokio::test]
    async fn 本地分支和工作树与真实仓库一致() {
        let mut 随机 = [0; 8];
        getrandom::fill(&mut 随机).unwrap();
        let 目录 =
            std::env::temp_dir().join(format!("twinny-branches-{:016x}", u64::from_le_bytes(随机)));
        let 主工作树 = 目录.join("main");
        let 附加工作树 = 目录.join("linked worktree");
        std::fs::create_dir_all(&主工作树).unwrap();
        let git = resolve("git", &主工作树)
            .await
            .expect("Git available in test environment");
        text(
            &git,
            &主工作树,
            ["init", "-q", "--initial-branch=main"],
            4096,
        )
        .await
        .unwrap();
        assert_eq!(
            change(
                &主工作树,
                ChangeAction::CreateBranch {
                    name: "local".into()
                }
            )
            .await,
            Err("branch_needs_commit")
        );
        assert!(
            查询本地仓库导航(&主工作树)
                .await
                .unwrap()
                .branches
                .is_empty()
        );
        for (键, 值) in [
            ("user.name", "Twinny"),
            ("user.email", "twinny@example.invalid"),
        ] {
            text(&git, &主工作树, ["config", "--local", 键, 值], 4096)
                .await
                .unwrap();
        }
        text(
            &git,
            &主工作树,
            ["commit", "--allow-empty", "-m", "验收基线"],
            4096,
        )
        .await
        .unwrap();
        change(
            &主工作树,
            ChangeAction::CreateBranch {
                name: "local".into(),
            },
        )
        .await
        .unwrap();
        assert!(
            查询本地仓库导航(&主工作树)
                .await
                .unwrap()
                .branches
                .iter()
                .any(|分支| 分支.name == "local" && 分支.current)
        );
        change(
            &主工作树,
            ChangeAction::SwitchBranch {
                name: "main".into(),
            },
        )
        .await
        .unwrap();
        text(
            &git,
            &主工作树,
            [
                OsString::from("worktree"),
                OsString::from("add"),
                附加工作树.as_os_str().into(),
                OsString::from("local"),
            ],
            4096,
        )
        .await
        .unwrap();
        let 导航 = 查询本地仓库导航(&主工作树).await.unwrap();
        assert_eq!(导航.worktrees.len(), 2);
        let 实际工作树 = 附加工作树.canonicalize().unwrap();
        assert_eq!(
            核验关联工作树(&主工作树, &实际工作树).await.unwrap(),
            实际工作树
        );
        assert!(
            核验关联工作树(&主工作树, &目录.join("已移除"))
                .await
                .is_err()
        );

        assert!(
            导航
                .worktrees
                .iter()
                .any(|项| 项.current && 项.branch.as_deref() == Some("main"))
        );
        assert!(
            导航
                .worktrees
                .iter()
                .any(|项| !项.current && 项.branch.as_deref() == Some("local"))
        );
        assert!(
            导航
                .branches
                .iter()
                .any(|项| 项.name == "local" && 项.worktree.is_some())
        );
        assert!(
            change(
                &主工作树,
                ChangeAction::SwitchBranch {
                    name: "local".into()
                }
            )
            .await
            .is_err()
        );
        assert_eq!(
            change(
                &主工作树,
                ChangeAction::SwitchBranch {
                    name: "@{-1}".into()
                }
            )
            .await,
            Err("invalid_branch")
        );
        assert_eq!(
            changes(&git, &主工作树).await.unwrap().branch.as_deref(),
            Some("main")
        );
        std::fs::remove_dir_all(目录).unwrap();
    }
}
