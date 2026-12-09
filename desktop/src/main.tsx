import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { formatShortcut } from "./keyboard";
import { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import messages from "./messages.json";
import { updateLive, type LiveEvent } from "./live";
import { coverageForResults, reviewField, sameSnapshot } from "./review";
import { ProviderPresets } from "./ProviderPresets";
import { RetrySettings } from "./RetrySettings";
import "./style.css";

const locale = /^zh(-Hans)?(-CN|-SG|-MY)?$/i.test(navigator.language) ? "zh-CN" : "en-US";
const t = messages[locale];
document.documentElement.lang = locale;
type ChatScope = { mode: "personalAssistant" } | { mode: "project"; directory: string };
type ChatSummary = { id: string; preview: string; status: string | null };
type ChatPage = { sessions: ChatSummary[]; next_cursor: string | null };
type History = { id: string; status: string | null; recovered_turn_status: string | null; entries: { kind: string; text: string }[] };
type ReviewRecord = { status?: string; reviewedCommitSha?: string | null; createdAt?: string | null };
type ReviewStatus = { repository: string; coverage: string; historyTruncated: boolean; localHeadSha: string; activeReview: ReviewRecord | null; recentReviews: ReviewRecord[]; currentEvidence: ReviewRecord | null; pullRequest: { number: number; headSha: string } };
type Finding = { id: string; kind?: string; threadId?: string | null; commitSha?: string | null; originalLine?: number | null; body?: string; bodyOmitted?: boolean; url?: string | null; author: string | null; path?: string | null; line?: number | null; status: string; severity: string };
type Findings = { repository: string; pullRequest: { number: number }; snapshot: string; headSha: string; findings: Finding[]; count: number; nextPage: string | null };

function coverageLabel(coverage: ReturnType<typeof coverageForResults>): string {
  switch (coverage) {
    case "current": return t.reviewCoverageCurrent;
    case "running": return t.reviewCoverageRunning;
    case "failed": return t.reviewCoverageFailed;
    case "stale": return t.reviewCoverageStale;
    case "inconsistent": return t.reviewCoverageInconsistent;
    default: return t.reviewCoverageUnknown;
  }
}

function ReviewPanel({ workspace }: { workspace: string }) {
  const [repositories, setRepositories] = useState<[string, string][] | null>(null);
  const [repositoryError, setRepositoryError] = useState(false);
  const [repository, setRepository] = useState("");
  useEffect(() => {
    let active = true;
    invoke<[string, string][]>("project_repositories", { workspace }).then(items => {
      if (!active) return;
      setRepositories(items);
      if (items.length === 1) setRepository(items[0][1]);
    }, () => { if (active) setRepositoryError(true); });
    return () => { active = false; };
  }, [workspace]);
  const [pr, setPr] = useState("");
  const [status, setStatus] = useState<ReviewStatus | null>(null);
  const [findings, setFindings] = useState<Findings | null>(null);
  const [statusError, setStatusError] = useState(false);
  const [findingsError, setFindingsError] = useState(false);
  const [loading, setLoading] = useState(false);
  const [target, setTarget] = useState<{workspace: string; repository: string; pr: number} | null>(null);
  async function refresh(event: React.FormEvent) {
    event.preventDefault();
    const number = Number(pr);
    if (!repository || !Number.isSafeInteger(number) || number < 1) return;
    const selected = { workspace, repository, pr: number };
    setTarget(selected); setStatus(null); setFindings(null); setStatusError(false); setFindingsError(false); setLoading(true);
    const [review, opinions] = await Promise.allSettled([
      invoke<ReviewStatus>("read_kody", { ...selected, kind: "status", next: null }),
      invoke<Findings>("read_kody", { ...selected, kind: "findings", next: null })
    ]);
    if (review.status === "fulfilled") setStatus(review.value); else setStatusError(true);
    if (opinions.status === "fulfilled") setFindings(opinions.value); else setFindingsError(true);
    setLoading(false);
  }
  async function more() {
    if (!target || !findings?.nextPage) return;
    setLoading(true); setFindingsError(false);
    try {
      const page = await invoke<Findings>("read_kody", { ...target, kind: "findings", next: findings.nextPage });
      if (!sameSnapshot(page, findings)) throw new Error("snapshot changed");
      setFindings({ ...page, findings: [...findings.findings, ...page.findings] });
    } catch { setFindingsError(true); }
    finally { setLoading(false); }
  }
  return <><h2>{t.review}</h2>
    {repositoryError && <p role="alert">{t.reviewRepositoryUnavailable}</p>}
    {repositories?.length === 0 && <p>{t.reviewRepositoryNone}</p>}
    {repositories && repositories.length > 0 && <form onSubmit={refresh}>
      <label>{t.reviewRepository}
        <select value={repository} disabled={loading} onChange={event => {
          setRepository(event.target.value);
          setStatus(null); setFindings(null); setTarget(null); setStatusError(false); setFindingsError(false);
        }}>
          <option value="">{t.reviewRepositoryChoose}</option>
          {repositories.map(([remote, name]) => <option key={remote} value={name}>{remote} · {name}</option>)}
        </select>
      </label>
      <label htmlFor="review-pr">{t.reviewPr}</label>
      <input id="review-pr" type="number" min="1" step="1" value={pr} disabled={loading} required
        onChange={event => { setPr(event.target.value); setTarget(null); setStatus(null); setFindings(null); }} />
      <button disabled={loading || !repository || !pr}>{t.reviewRefresh}</button>
    </form>}
    {loading && <p role="status">{t.reviewLoading}</p>}
    {statusError && <p role="alert">{t.reviewStatusUnavailable}</p>}
    {status && <><p>{status.repository} #{status.pullRequest.number}</p><p>{t.reviewCoverage}: {coverageLabel(coverageForResults(status.coverage, status, findings))}</p><p>{t.reviewCoverageNotice}</p><p>{t.reviewHead}: {status.pullRequest.headSha}</p><p>{t.reviewLocalHead}: {status.localHeadSha}</p><p>{t.reviewReviewedHead}: {status.currentEvidence?.reviewedCommitSha || t.reviewUnknown}</p>{status.activeReview && <p>{t.reviewActive}: {reviewField(status.activeReview.status, locale)} · {status.activeReview.reviewedCommitSha || t.reviewUnknown}</p>}{status.recentReviews?.length > 0 && <><p>{t.reviewRecent}</p><ul>{status.recentReviews.map((record, index) => <li key={index}><small>{reviewField(record.status, locale)} · {record.reviewedCommitSha || t.reviewUnknown}{record.createdAt ? ` · ${record.createdAt}` : ""}</small></li>)}</ul></>}{status.historyTruncated && <p role="status">{t.reviewHistoryTruncated}</p>}</>}
    {findingsError && <p role="alert">{t.reviewFindingsUnavailable}</p>}
    {findings && <><p>{t.reviewFindings}: {findings.findings.length} / {findings.count}</p><p>{findings.repository} #{findings.pullRequest.number}</p><p>{t.reviewHead}: {findings.headSha}</p>{status && (status.repository !== findings.repository || status.pullRequest.number !== findings.pullRequest.number || status.pullRequest.headSha !== findings.headSha) && <p role="alert">{t.reviewHeadChanged}</p>}<ul>{findings.findings.map(item => <li key={item.id}><strong>{item.author || t.reviewUnknown}</strong><small>{reviewField(item.kind, locale)} · {reviewField(item.status, locale)} · {reviewField(item.severity, locale)}{item.path ? ` · ${item.path}${item.line != null ? `:${item.line}` : item.originalLine != null ? `:${item.originalLine}` : ""}` : ""}</small><p className="message">{t.reviewFindingId}: {item.id}</p>{item.threadId && <p className="message">{t.reviewThreadId}: {item.threadId}</p>}<p className="message">{t.reviewFindingCommit}: {item.commitSha || t.reviewUnknown}</p><p className="message">{item.bodyOmitted ? t.reviewBodyOmitted : item.body}</p>{item.url && <p className="message">{item.url}</p>}</li>)}</ul>{findings.nextPage && <button disabled={loading} onClick={more}>{t.reviewMore}</button>}</>}
    {!repositories && !repositoryError && <p role="status">{t.reviewLoading}</p>}
  </>;
}

function App() {
  const [host, setHost] = useState<{ version: string; platform: string } | null>(null);
  const [menuFailed, setMenuFailed] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const settingsSummary = useRef<HTMLElement>(null);
  const [failed, setFailed] = useState(false);
  const [sessions, setSessions] = useState<ChatSummary[] | null>(null);
  const [loadingSessions, setLoadingSessions] = useState(false);
  const [sessionError, setSessionError] = useState("");
  const [mode, setMode] = useState<ChatScope["mode"]>("project");
  const [projectPath, setProjectPath] = useState("");
  const [scope, setScope] = useState<ChatScope | null>(null);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [history, setHistory] = useState<History | null>(null);
  const [historyError, setHistoryError] = useState(false);
  const [opening, setOpening] = useState(false);
  const [prompt, setPrompt] = useState("");
  const [turnError, setTurnError] = useState("");
  const [live, setLive] = useState<{status: string; items: Record<string, string>}>({ status: "", items: {} });
  const [goal, setGoal] = useState<{objective: string; status: string} | null>(null);
  const [goalState, setGoalState] = useState<"idle" | "loading" | "loaded" | "error">("idle");
  const goalRequest = useRef(0);
  async function refreshGoal(id: string) {
    const request = ++goalRequest.current;
    setGoal(null); setGoalState("loading");
    try {
      const value = await invoke<{objective: string; status: string} | null>("read_goal", { id });
      if (request === goalRequest.current) { setGoal(value); setGoalState("loaded"); }
    } catch { if (request === goalRequest.current) setGoalState("error"); }
  }
  async function recoverTurn() {
    if (!history || opening) return;
    setOpening(true);
    try { setHistory(await invoke<History>("recover_turn", { id: history.id })); setPrompt(""); setTurnError(""); }
    catch { setTurnError(t.turnUnknown); }
    finally { setOpening(false); }
  }
  async function sendTurn() {
    if (!history || !prompt.trim() || opening) return;
    const text = prompt;
    setOpening(true);
    setTurnError("");
    setLive({ status: "", items: {} });
    const onEvent = new Channel<LiveEvent>();
    let activeTurn = "";
    onEvent.onmessage = (event) => {
      if (event.thread_id !== history.id) return;
      if (event.kind === "running") activeTurn = event.turn_id;
      if (!activeTurn || event.turn_id !== activeTurn) return;
      setLive(previous => updateLive(previous, event, { running: t.turnRunning, approval: t.approvalUnhandled, completed: t.turnCompleted, failed: t.turnExecutionFailed, interrupted: t.turnInterrupted }));
    };
    try { setHistory(await invoke<History>("send_turn", { id: history.id, text, onEvent })); setPrompt(""); setLive(previous => ({ ...previous, items: {} })); }
    catch (error) { setLive(previous => ({ ...previous, status: "" })); setTurnError(error === "resume_guard_unavailable" ? t.sendUnavailable : error === "approval_unhandled" ? t.approvalUnhandled : error === "result_unknown" || error === "cleanup_failed" ? t.turnUnknown : t.turnFailed); }
    finally { setOpening(false); }
  }
  async function openSession(id: string) {
    goalRequest.current++; setGoal(null); setGoalState("idle");
    if (history?.id !== id) setPrompt("");
    setHistory(null);
    setHistoryError(false);
    setTurnError("");
    setLive({ status: "", items: {} });
    setOpening(true);
    try {
      const state = await invoke<string>("turn_state", { id });
      if (state === "ready") setHistory(await invoke<History>("resume_session", { id }));
      else {
        setHistory({ id, status: null, recovered_turn_status: null, entries: [] });
        setTurnError(state === "unknown" ? t.turnUnknown : t.turnBusy);
      }
    }
    catch { setHistoryError(true); }
    finally { setOpening(false); }
  }
  function clearChat() {
    ++goalRequest.current;
    setHistory(null);
    setHistoryError(false);
    setPrompt("");
    setTurnError("");
    setLive({ status: "", items: {} });
    setGoal(null);
    setGoalState("idle");
  }

  function chatError(error: unknown, fallback: string) {
    switch (error) {
      case "directory_missing": return t.directoryMissing;
      case "directory_denied": return t.directoryDenied;
      case "directory_invalid": return t.directoryInvalid;
      case "working_directory_unavailable": return t.directoryUnavailable;
      default: return fallback;
    }
  }

  async function refreshSessions(target: ChatScope, cursor: string | null = null) {
    if (loadingSessions || opening) return;
    setLoadingSessions(true);
    setSessionError("");
    if (!cursor) { setSessions(null); setNextCursor(null); }
    try {
      const page = await invoke<ChatPage>("scoped_chats", { scope: target, cursor });
      setSessions(previous => cursor ? [...(previous ?? []), ...page.sessions.filter(item => !previous?.some(existing => existing.id === item.id))] : page.sessions);
      setNextCursor(page.next_cursor === cursor ? null : page.next_cursor);
    } catch (error) {
      setSessionError(chatError(error, t.sessionFailed));
    } finally {
      setLoadingSessions(false);
    }
  }

  function openScope(target: ChatScope) {
    if (opening || loadingSessions) return;
    clearChat();
    setMode(target.mode);
    setScope(target);
    void refreshSessions(target);
  }

  async function createAssistantChat() {
    if (opening || loadingSessions || mode !== "personalAssistant") return;
    clearChat();
    setSessionError("");
    setOpening(true);
    try {
      setHistory(await invoke<History>("new_assistant_chat"));
    } catch (error) {
      setSessionError(chatError(error, t.createChatFailed));
    } finally {
      setOpening(false);
    }
  }
  useEffect(() => {
    let active = true;
    invoke<{ version: string; platform: string }>("desktop_info").then(
      (value) => { if (active) setHost(value); },
      () => { if (active) setFailed(true); },
    );
    return () => { active = false; };
  }, []);

  useEffect(() => {
    if (host?.platform !== "macos") return;
    let active = true;
    const subscription = listen<string>("twinny:native-menu", event => {
      if (!active) return;
      if (event.payload === "settings") {
        setSettingsOpen(true);
        settingsSummary.current?.focus();
      }
    });
    void subscription.then(() => active ? invoke("configure_native_menu", { locale }) : undefined)
      .catch(() => { if (active) setMenuFailed(true); });
    return () => {
      active = false;
      void subscription.then(unlisten => unlisten(), () => undefined);
    };
  }, [host?.platform]);

  const submitShortcut = host && formatShortcut(["Enter"], host.platform);

  return <div className="app">
    <header><strong>Twinny</strong><span>{t.workspace}</span><small role="status">{host ? `${t.version} ${host.version}` : failed ? t.hostUnavailable : t.loading}</small></header>
    {menuFailed && <p role="status">{t.nativeMenuUnavailable}</p>}
    <main className={mode === "personalAssistant" ? "personal-assistant" : undefined}>
      <aside>
        <nav aria-label={t.workspace}>
          <button aria-pressed={mode === "project"} disabled={opening || loadingSessions} onClick={() => {
            if (mode === "project") return;
            if (projectPath.trim()) {
              openScope({ mode: "project", directory: projectPath.trim() });
            } else {
              clearChat();
              setMode("project");
              setScope(null);
              setSessions(null);
              setSessionError("");
              setNextCursor(null);
            }
          }}>{t.projectMode}</button>
          <button aria-pressed={mode === "personalAssistant"} disabled={opening || loadingSessions}
            onClick={() => openScope({ mode: "personalAssistant" })}>{t.personalAssistant}</button>
        </nav>
        {mode === "project" ? <form onSubmit={event => {
          event.preventDefault();
          const directory = projectPath.trim();
          if (directory) openScope({ mode: "project", directory });
        }}>
          <label htmlFor="project-directory">{t.workingDirectory}</label>
          <input id="project-directory" value={projectPath} onChange={event => setProjectPath(event.target.value)}
            required disabled={opening || loadingSessions} />
          <button disabled={opening || loadingSessions || !projectPath.trim()} title={submitShortcut?.accessible}>
            {t.openProject}{submitShortcut && <kbd className="key-hint" aria-hidden="true">{submitShortcut.visible}</kbd>}
          </button>
        </form> : <button disabled={opening || loadingSessions} onClick={() => void createAssistantChat()}>{t.newChat}</button>}
        <h2>{t.sessions}</h2>
        {scope && <button disabled={opening || loadingSessions} onClick={() => void refreshSessions(scope)}>{t.refresh}</button>}
        {sessions?.length === 0 && <p>{t.sessionEmpty}</p>}
        {sessions && sessions.length > 0 && <ul>{sessions.map(chat => <li key={chat.id}><button className="session"
          disabled={opening || loadingSessions} onClick={() => openSession(chat.id)}><span>{chat.preview || t.sessionUntitled}</span>
          <small>{reviewField(chat.status, locale)}</small></button></li>)}</ul>}
        {loadingSessions && <p role="status">{t.sessionLoading}</p>}
        {sessionError && <p role="alert">{sessionError}</p>}
        {scope && nextCursor && <button disabled={opening || loadingSessions}
          onClick={() => void refreshSessions(scope, nextCursor)}>{t.loadMore}</button>}
      </aside>
      <section><h1>{t.activity}</h1><details open={settingsOpen} onToggle={event => setSettingsOpen(event.currentTarget.open)}>
        <summary ref={settingsSummary}>{t.settings}</summary>
        <ProviderPresets labels={t.providers} /><RetrySettings labels={t.retry} />
      </details>{history && <div><h2>{t.goal}</h2><button disabled={goalState === "loading"} onClick={() => void refreshGoal(history.id)}>{t.goalRefresh}</button>{goalState === "loading" ? <p role="status">{t.goalLoading}</p> : goalState === "error" ? <p role="alert">{t.goalFailed}</p> : goalState === "loaded" ? goal ? <><p>{reviewField(goal.status, locale)}</p><p className="message">{goal.objective}</p></> : <p>{t.goalEmpty}</p> : <p>{t.goalNotLoaded}</p>}</div>}{opening && !live.status && <p role="status">{t.historyLoading}</p>}{historyError ? <p role="alert">{t.historyFailed}</p> : history ? <><p>{reviewField(history.status, locale)}</p>{history.recovered_turn_status && <p role="status">{t.recoveredStatus} · {reviewField(history.recovered_turn_status, locale)}</p>}{history.entries.length ? <ol>{history.entries.map((entry, i) => <li key={i}><strong>{entry.kind === "userMessage" ? t.user : entry.kind === "agentMessage" ? t.assistant : t.error}</strong><p className="message">{entry.kind === "error" ? t.turnExecutionFailed : entry.text}</p></li>)}</ol> : <p>{t.historyEmpty}</p>}{live.status && <p role="status">{live.status}</p>}{Object.entries(live.items).map(([id, text]) => <p className="message" key={id}>{text}</p>)}<form onSubmit={event => { event.preventDefault(); if (!turnError) void sendTurn(); }}><label htmlFor="prompt">{t.prompt}</label><textarea id="prompt" value={prompt} onChange={event => setPrompt(event.target.value)} disabled={opening || mode === "personalAssistant"} maxLength={65536} /><button type="submit" disabled={opening || mode === "personalAssistant" || !!turnError || !prompt.trim()}>{t.send}</button></form>{turnError && <p role="alert">{turnError}</p>}{mode === "personalAssistant" && <p>{t.sendUnavailable}</p>}{(turnError === t.turnUnknown || turnError === t.approvalUnhandled) && <button onClick={recoverTurn} disabled={opening}>{t.checkTurn}</button>}</> : !opening && mode === "project" && scope && <p>{t.activityUnavailable}</p>}</section>
      {mode === "project" && <aside>{scope?.mode === "project"
        ? <ReviewPanel key={scope.directory} workspace={scope.directory} />
        : <><h2>{t.review}</h2><p>{t.reviewOpenProject}</p></>}<h2>{t.release}</h2><p>{t.releaseUnavailable}</p></aside>}
    </main>
  </div>;
}

createRoot(document.getElementById("root")!).render(<App />);
