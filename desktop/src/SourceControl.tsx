import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { Icon } from "./Icon";
import { containsComposingInput } from "./composition";
import type messages from "./messages.json";

type Labels = typeof messages["en-US"]["sourceControl"];
type Tool = { version: string; path: string };
type FileChange = { path: string; from: string | null; index: string; worktree: string };
type Snapshot = {
  git: Tool | null;
  repository: { branch: string | null; files: FileChange[] } | null;
  repositoryError: string | null;
};
type GitHubState = { gh: Tool | null; authenticated: boolean | null };
type Action = { kind: "stage" | "unstage"; path: string } | { kind: "commit"; message: string };

export function SourceControl({ directory, labels }: { directory: string | null; labels: Labels }) {
  const [data, setData] = useState<Snapshot | null>(null);
  const [github, setGitHub] = useState<GitHubState | "unknown" | null>(null);
  const [toolsOpen, setToolsOpen] = useState(false);
  const [failure, setFailure] = useState<"unavailable" | "actionFailed" | "diffFailed" | null>(null);
  const [busy, setBusy] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const [message, setMessage] = useState("");
  const [diff, setDiff] = useState<{ path: string; text: string } | null>(null);
  const pending = useRef(false);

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
    if (!directory || pending.current) return;
    pending.current = true;
    setBusy(true);
    setFailure(null);
    try {
      await invoke("source_change", { directory, action });
      if (action.kind === "commit") setMessage("");
      setDiff(null);
    } catch {
      setFailure("actionFailed");
    } finally {
      pending.current = false;
      setRefresh(value => value + 1);
    }
  }

  const files = data?.repository?.files ?? [];
  const groups = [
    { title: labels.staged, staged: true, files: files.filter(file => file.index !== " " && file.index !== "?") },
    { title: labels.working, staged: false, files: files.filter(file => file.worktree !== " ") },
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
            {!files.length && <p>{labels.clean}</p>}
            {groups.filter(group => group.files.length > 0).map(group => <section key={group.title}>
              <h2>{group.title}</h2>
              <ul className="source-file-list">{group.files.map(file => <li key={file.path}>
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
              </li>)}</ul>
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
            <p>{labels.localAvailable}</p>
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
