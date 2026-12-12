import { invoke } from "@tauri-apps/api/core";
import { useContext, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { Icon } from "./Icon";
import { SettingsSelect } from "./SettingsSelect";
import { projectName } from "./ProjectPicker";
import { PlatformUX } from "./DialogActions";
import { 项目路径显示 } from "./platformUx";
import { containsComposingInput } from "./composition";
import { use上下文菜单, 复制上下文文本 } from "./上下文菜单";
import type messages from "./messages.json";

type Labels = typeof messages["en-US"]["sourceControl"];
type Tool = { version: string; path: string };
type FileChange = { path: string; from: string | null; index: string; worktree: string; worktreeUnconfirmed: boolean };
type Snapshot = {
  git: Tool | null;
  repository: { branch: string | null; files: FileChange[] } | null;
  repositoryError: string | null;
};
type GitHubState = { gh: Tool | null; authenticated: boolean | null };
type Action = { kind: "stage" | "unstage"; path: string } | { kind: "commit"; message: string }
  | { kind: "createBranch" | "switchBranch"; name: string };
type 本地导航 = {
  branches: { name: string; current: boolean; worktree: string | null }[];
  worktrees: { directory: string; branch: string | null; current: boolean; unavailable: boolean }[];
};

function FileListRow({ path, diffLabel, showDiff, children }: {
  path: string; diffLabel: string; showDiff?: () => Promise<void>; children: ReactNode;
}) {
  const menu = use上下文菜单<HTMLLIElement>((_, text) => [
    { label: text.copyPath, run: () => 复制上下文文本(path) },
    ...(showDiff ? [{ label: diffLabel, run: showDiff }] : []),
  ]);
  return <li tabIndex={-1} onContextMenu={menu.onContextMenu} onKeyDown={menu.onKeyDown}>{children}</li>;
}

export function SourceControl({ directory, labels, 项目执行中, 打开工作树, 分支变更回调 }: {
  directory: string | null; labels: Labels; 项目执行中: boolean;
  打开工作树: (工作树目录: string) => void; 分支变更回调: () => void;
}) {
  const 平台 = useContext(PlatformUX);
  const [data, setData] = useState<Snapshot | null>(null);
  const [github, setGitHub] = useState<GitHubState | "unknown" | null>(null);
  const [toolsOpen, setToolsOpen] = useState(false);
  const [显示本地导航, 切换本地导航] = useState(false);
  const [仓库导航, 设置仓库导航] = useState<本地导航 | "loading" | "failed">("loading");
  const [新分支名称, 设置新分支名称] = useState("");
  const [failure, setFailure] = useState<"unavailable" | "actionFailed" | "diffFailed" | "branchInvalid" | "branchNeedsCommit" | "branchMissing" | "branchRunning" | "worktreeUnavailable" | null>(null);
  const [busy, setBusy] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const [message, setMessage] = useState("");
  const [diff, setDiff] = useState<{ path: string; text: string } | null>(null);
  const pending = useRef(false);
  const 工作台选择 = useRef<{ 目录: string | null } | null>(null);
  useLayoutEffect(() => {
    工作台选择.current = { 目录: directory };
    return () => { 工作台选择.current = null; };
  }, [directory]);

  useEffect(() => {
    if (!directory) return;
    let active = true;
    setBusy(true);
    void invoke<Snapshot>("source_snapshot", { directory }).then(snapshot => {
      if (active) setData(snapshot);
    }, () => {
      if (active) setFailure("unavailable");
    }).finally(() => { if (active) setBusy(false); });
    return () => { active = false; };
  }, [directory, refresh]);

  useEffect(() => {
    if (!directory || !toolsOpen) return;
    let active = true;
    setGitHub(null);
    void invoke<GitHubState>("source_github", { directory }).then(snapshot => {
      if (active) setGitHub(snapshot);
    }, () => {
      if (active) setGitHub("unknown");
    });
    return () => { active = false; };
  }, [directory, refresh, toolsOpen]);

  useEffect(() => {
    if (!directory || !显示本地导航) return;
    let 活动 = true;
    设置仓库导航("loading");
    void invoke<本地导航>("source_local_navigation", { directory }).then(
      结果 => { if (活动) 设置仓库导航(结果); },
      () => { if (活动) 设置仓库导航("failed"); },
    );
    return () => { 活动 = false; };
  }, [directory, refresh, 显示本地导航]);

  async function 核验并打开工作树(目标目录: string) {
    const 当前选择 = 工作台选择.current;
    if (!当前选择?.目录 || pending.current) return;
    pending.current = true;
    setBusy(true);
    setFailure(null);
    try {
      const 路径 = await invoke<string>("source_open_worktree", { directory: 当前选择.目录, target: 目标目录 });
      if (工作台选择.current === 当前选择) 打开工作树(路径);
    } catch {
      if (工作台选择.current === 当前选择) {
        setFailure("worktreeUnavailable");
        setRefresh(版本 => 版本 + 1);
      }
    } finally {
      pending.current = false;
      if (工作台选择.current) setBusy(false);
    }
  }

  async function showDiff(path: string, staged: boolean) {
    if (!directory || pending.current) return;
    pending.current = true;
    setBusy(true);
    setFailure(null);
    try {
      const text = await invoke<string>("source_diff", { directory, path, staged });
      setDiff({ path, text });
    } catch {
      setFailure("diffFailed");
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }

  async function change(action: Action) {
    const 切换分支 = action.kind === "switchBranch" || action.kind === "createBranch";
    if (!directory || pending.current || (切换分支 && 项目执行中)) return;
    pending.current = true;
    setBusy(true);
    setFailure(null);
    try {
      await invoke("source_change", { directory, action });
      if (action.kind === "commit") setMessage(草稿 => 草稿 === action.message ? "" : 草稿);
      if (action.kind === "createBranch") 设置新分支名称("");
      if (切换分支 || action.kind === "commit") 分支变更回调();
      setDiff(null);
    } catch (故障) {
      setFailure(故障 === "invalid_branch" ? "branchInvalid" : 故障 === "branch_needs_commit" ? "branchNeedsCommit"
        : 故障 === "branch_missing" ? "branchMissing" : 故障 === "project_in_use" ? "branchRunning" : "actionFailed");
    } finally {
      pending.current = false;
      setRefresh(value => value + 1);
    }
  }

  const files = data?.repository?.files ?? [];
  const groups = [
    { title: labels.staged, staged: true, files: files.filter(file => file.index !== " " && file.index !== "?") },
    { title: labels.working, staged: false, files: files.filter(file => file.worktree !== " " && !file.worktreeUnconfirmed) },
    { title: labels.unverifiedChanges, staged: false, files: files.filter(file => file.worktreeUnconfirmed) },
  ];
  return <section className="conversation source-control" aria-label={labels.title}>
    <div className="conversation-content">
      <div className="conversation-stream">
        <div className="workspace-heading">
          <h1 className="conversation-title">{labels.title}</h1>
          {directory && <button type="button" className="quiet-button" disabled={busy}
            onClick={() => { setFailure(null); setRefresh(value => value + 1); }}>{labels.refresh}</button>}
        </div>
        {!directory && <p>{labels.chooseProject}</p>}
        {busy && <p role="status">{labels.loading}</p>}
        {failure && <p role="alert">{labels[failure]}</p>}
        {data && <>
          {!data.git && <p role="status">{labels.gitMissing}</p>}
          {data.git && data.repositoryError && <p role="alert">{labels.repositoryError}</p>}
          {data.git && !data.repository && !data.repositoryError && <p>{labels.noRepository}</p>}
          {data.repository && <>
            <p className="settings-path" dir="auto">{data.repository.branch ?? labels.detachedHead}</p>
            <details onToggle={event => 切换本地导航(event.currentTarget.open)}>
              <summary>{labels.localBranchesAndWorktrees}</summary>
              {仓库导航 === "loading" ? <p role="status">{labels.branchLoading}</p>
                : 仓库导航 === "failed" ? <p role="alert">{labels.branchAndWorktreeFailed}</p> : <>
                  <div className="setting-row">
                    <label htmlFor="local-git-branch">{labels.branch}</label>
                    <SettingsSelect id="local-git-branch" label={labels.branch}
                      value={data.repository.branch ?? ""} disabled={busy || 项目执行中 || !仓库导航.branches.length}
                      options={[
                        ...(!仓库导航.branches.some(item => item.current)
                          ? [{ value: data.repository.branch ?? "", label: data.repository.branch ?? labels.detachedHead }]
                          : []),
                        ...仓库导航.branches.map(item => ({ value: item.name, label: item.worktree && !item.current
                          ? labels.branchInOtherWorktree.replace("{branch}", item.name) : item.name,
                          disabled: !!item.worktree && !item.current })),
                      ]}
                      onChange={name => void change({ kind: "switchBranch", name })} />
                  </div>
                  <form className="network-actions" onSubmit={event => {
                    event.preventDefault();
                    if (!busy && !项目执行中 && 新分支名称.trim() && !containsComposingInput(event.currentTarget)) {
                      void change({ kind: "createBranch", name: 新分支名称.trim() });
                    }
                  }}>
                    <label>{labels.branchName} <input value={新分支名称} maxLength={240}
                      onChange={event => 设置新分支名称(event.target.value)} disabled={busy || 项目执行中} /></label>
                    <button className="primary-button" disabled={busy || 项目执行中 || !新分支名称.trim()}>{labels.createBranch}</button>
                  </form>
                  {项目执行中 && <p role="status">{labels.branchRunning}</p>}
                  <h2>{labels.worktrees}</h2>
                  <ul className="source-file-list" aria-label={labels.worktrees}>{仓库导航.worktrees.map(工作树 => <li key={工作树.directory}>
                    <span dir="auto" title={项目路径显示(工作树.directory, 平台)}>{projectName(工作树.directory)}{工作树.branch && <> · {工作树.branch}</>}</span>
                    {工作树.current ? <span>{labels.currentWorktree}</span>
                      : 工作树.unavailable ? <span>{labels.worktreeUnavailable}</span>
                      : <button type="button" className="quiet-button" disabled={busy}
                        onClick={() => void 核验并打开工作树(工作树.directory)}>{labels.openWorktree}</button>}
                  </li>)}</ul>
                </>}
            </details>
            {!files.length && <p>{labels.clean}</p>}
            {groups.filter(group => group.files.length > 0).map(group => <section key={group.title}>
              <h2>{group.title}</h2>
              {group.title === labels.unverifiedChanges && <p className="settings-path">{labels.unverifiedChangesHint}</p>}
              <ul className="source-file-list">{group.files.map(file => <FileListRow key={file.path} path={file.path}
                diffLabel={labels.diff} showDiff={!busy && !file.path.endsWith("/") ? () => showDiff(file.path, group.staged) : undefined}>
                <span dir="auto">{file.from ? file.from + " → " : ""}{file.path}</span>
                <div className="network-actions">
                  {!file.path.endsWith("/") && <button type="button" className="quiet-button" disabled={busy}
                    aria-label={labels.diff + " " + file.path}
                    onClick={() => void showDiff(file.path, group.staged)}>{labels.diff}</button>}
                  <button type="button" className="quiet-button" disabled={busy}
                    aria-label={(group.staged ? labels.unstage : labels.stage) + " " + file.path}
                    onClick={() => void change({ kind: group.staged ? "unstage" : "stage", path: file.path })}>
                    {group.staged ? labels.unstage : labels.stage}
                  </button>
                </div>
              </FileListRow>)}</ul>
            </section>)}
            {groups[0].files.length > 0 && <form className="composer" onSubmit={event => {
              event.preventDefault();
              if (!busy && message.trim() && !containsComposingInput(event.currentTarget))
                void change({ kind: "commit", message });
            }}>
              <textarea aria-label={labels.commitMessage} placeholder={labels.commitMessage}
                value={message} onChange={event => setMessage(event.target.value)} />
              <button className="primary-button" disabled={busy || !message.trim()}>{labels.commit}</button>
            </form>}
            {diff && <section>
              <h2 dir="auto">{diff.path}</h2>
              {diff.text ? <pre className="source-diff" dir="auto">{diff.text}</pre> : <p>{labels.noDiff}</p>}
            </section>}
          </>}
          <details onToggle={event => setToolsOpen(event.currentTarget.open)}>
            <summary>{labels.tools}</summary>
            <p>Git · <span dir="auto">{data.git?.version ?? labels.notInstalled}</span></p>
            <p className="icon-label"><Icon name="github" /><span>GitHub CLI ·</span><span dir="auto">{github === "unknown" ? labels.authUnknown
              : github ? github.gh?.version ?? labels.notInstalled : labels.checkingAuth}</span></p>
            {github && github !== "unknown" && github.gh && <p role="status">{github.authenticated === null ? labels.authUnknown
              : github.authenticated ? labels.authenticated : labels.notAuthenticated}</p>}
          </details>
        </>}
      </div>
    </div>
  </section>;
}
