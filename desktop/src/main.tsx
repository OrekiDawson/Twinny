import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import messages from "./messages.json";
import { updateLive, type LiveEvent } from "./live";
import { coverageForResults, reviewField, sameSnapshot } from "./review";
import { SettingsWindow } from "./SettingsWindow";
import { Icon } from "./Icon";
import { useAppearance, useShowReadyWindow, type Locale } from "./theme";
import "./style.css";

type Labels = typeof messages["en-US"];
type ChatScope = { mode: "personalAssistant" } | { mode: "project"; directory: string };
type ChatSummary = { id: string; preview: string; status: string | null };
type ChatPage = { sessions: ChatSummary[]; next_cursor: string | null };
type History = { id: string; status: string | null; recovered_turn_status: string | null; entries: { kind: string; text: string }[] };
type ReviewRecord = { status?: string; reviewedCommitSha?: string | null; createdAt?: string | null };
type ReviewStatus = { repository: string; coverage: string; historyTruncated: boolean; localHeadSha: string; activeReview: ReviewRecord | null; recentReviews: ReviewRecord[]; currentEvidence: ReviewRecord | null; pullRequest: { number: number; headSha: string } };
type Finding = { id: string; kind?: string; threadId?: string | null; commitSha?: string | null; originalLine?: number | null; body?: string; bodyOmitted?: boolean; url?: string | null; author: string | null; path?: string | null; line?: number | null; status: string; severity: string };
type Findings = { repository: string; pullRequest: { number: number }; snapshot: string; headSha: string; findings: Finding[]; count: number; nextPage: string | null };
type ProjectRepositories = [remote: string, repository: string][];

function coverageLabel(coverage: ReturnType<typeof coverageForResults>, t: Labels): string {
  switch (coverage) {
    case "current": return t.reviewCoverageCurrent;
    case "running": return t.reviewCoverageRunning;
    case "failed": return t.reviewCoverageFailed;
    case "stale": return t.reviewCoverageStale;
    case "inconsistent": return t.reviewCoverageInconsistent;
    default: return t.reviewCoverageUnknown;
  }
}

function ReviewPanel({ workspace, locale, repositories }: { workspace: string; locale: Locale; repositories: ProjectRepositories }) {
  const t = messages[locale];
  const [repository, setRepository] = useState(repositories.length === 1 ? repositories[0][1] : "");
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
    <form onSubmit={refresh}>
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
    </form>
    {loading && <p role="status">{t.reviewLoading}</p>}
    {statusError && <p role="alert">{t.reviewStatusUnavailable}</p>}
    {status && <><p>{status.repository} #{status.pullRequest.number}</p><p>{t.reviewCoverage}: {coverageLabel(coverageForResults(status.coverage, status, findings), t)}</p><p>{t.reviewCoverageNotice}</p><p>{t.reviewHead}: {status.pullRequest.headSha}</p><p>{t.reviewLocalHead}: {status.localHeadSha}</p><p>{t.reviewReviewedHead}: {status.currentEvidence?.reviewedCommitSha || t.reviewUnknown}</p>{status.activeReview && <p>{t.reviewActive}: {reviewField(status.activeReview.status, locale)} · {status.activeReview.reviewedCommitSha || t.reviewUnknown}</p>}{status.recentReviews?.length > 0 && <><p>{t.reviewRecent}</p><ul>{status.recentReviews.map((record, index) => <li key={index}><small>{reviewField(record.status, locale)} · {record.reviewedCommitSha || t.reviewUnknown}{record.createdAt ? ` · ${record.createdAt}` : ""}</small></li>)}</ul></>}{status.historyTruncated && <p role="status">{t.reviewHistoryTruncated}</p>}</>}
    {findingsError && <p role="alert">{t.reviewFindingsUnavailable}</p>}
    {findings && <><p>{t.reviewFindings}: {findings.findings.length} / {findings.count}</p><p>{findings.repository} #{findings.pullRequest.number}</p><p>{t.reviewHead}: {findings.headSha}</p>{status && (status.repository !== findings.repository || status.pullRequest.number !== findings.pullRequest.number || status.pullRequest.headSha !== findings.headSha) && <p role="alert">{t.reviewHeadChanged}</p>}<ul>{findings.findings.map(item => <li key={item.id}><span className="review-author">{item.author || t.reviewUnknown}</span><small>{reviewField(item.kind, locale)} · {reviewField(item.status, locale)} · {reviewField(item.severity, locale)}{item.path ? ` · ${item.path}${item.line != null ? `:${item.line}` : item.originalLine != null ? `:${item.originalLine}` : ""}` : ""}</small><p className="message">{t.reviewFindingId}: {item.id}</p>{item.threadId && <p className="message">{t.reviewThreadId}: {item.threadId}</p>}<p className="message">{t.reviewFindingCommit}: {item.commitSha || t.reviewUnknown}</p><p className="message">{item.bodyOmitted ? t.reviewBodyOmitted : item.body}</p>{item.url && <p className="message">{item.url}</p>}</li>)}</ul>{findings.nextPage && <button disabled={loading} onClick={more}>{t.reviewMore}</button>}</>}
  </>;
}

function projectName(directory: string) {
  return directory.split(/[\\/]/).filter(Boolean).at(-1) ?? directory;
}

function recentProjects(): string[] {
  try {
    const value: unknown = JSON.parse(localStorage.getItem("twinny.projects") ?? "[]");
    return Array.isArray(value) ? value.filter(path => typeof path === "string" && path.length > 0) : [];
  } catch { return []; }
}

function App() {
  const [canSend, setCanSend] = useState(false);
  const [menuError, setMenuError] = useState<"nativeMenuUnavailable" | "hostUnavailable" | "menuFailed" | null>(null);
  const [navigationVisible, setNavigationVisible] = useState(true);
  const [reviewVisible, setReviewVisible] = useState(true);
  const { appearance, unavailable, locale, labels: t } = useAppearance();
  useShowReadyWindow(!!appearance || unavailable);
  async function openSettings() {
    setMenuError(null);
    try {
      await invoke("open_settings", { locale });
    } catch {
      setMenuError("nativeMenuUnavailable");
    }
  }
  const [sessions, setSessions] = useState<ChatSummary[] | null>(null);
  const [loadingSessions, setLoadingSessions] = useState(false);
  const [sessionError, setSessionError] = useState<"directoryMissing" | "directoryDenied" | "directoryInvalid" | "directoryUnavailable" | "directoryExists" | "projectDefaultUnavailable" | "sessionFailed" | "openProjectFailed" | "createChatFailed" | null>(null);
  const [projects, setProjects] = useState(recentProjects);
  const [picking, setPicking] = useState(false);
  const [destination, setDestination] = useState("new");
  const [draftProjectName, setDraftProjectName] = useState("");
  const [draftProjectRoot, setDraftProjectRoot] = useState<string | null>(null);
  const [search, setSearch] = useState("");
  const [query, setQuery] = useState("");
  const [archived, setArchived] = useState(false);
  const [scope, setScope] = useState<ChatScope | null>(null);
  const project = scope?.mode === "project" ? scope.directory : null;
  const [reviewTarget, setReviewTarget] = useState<{ project: string; repositories: ProjectRepositories } | null>(null);
  const repositories = reviewTarget && reviewTarget.project === project ? reviewTarget.repositories : null;
  const [reviewLookupFailed, setReviewLookupFailed] = useState<string | null>(null);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [history, setHistory] = useState<History | null>(null);
  const [historyError, setHistoryError] = useState(false);
  const [opening, setOpening] = useState(false);
  const [prompt, setPrompt] = useState("");
  const [turnError, setTurnError] = useState<"sendUnavailable" | "approvalUnhandled" | "turnUnknown" | "turnBusy" | "turnFailed" | null>(null);
  const [live, setLive] = useState<{status: string; items: Record<string, string>}>({ status: "", items: {} });
  const [goal, setGoal] = useState<{objective: string; status: string} | null>(null);
  const [goalState, setGoalState] = useState<"idle" | "loading" | "loaded" | "error">("idle");
  const goalRequest = useRef(0);
  const busy = opening || loadingSessions || picking;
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
    try { setHistory(await invoke<History>("recover_turn", { id: history.id })); setPrompt(""); setTurnError(null); }
    catch { setTurnError("turnUnknown"); }
    finally { setOpening(false); }
  }
  async function sendTurn() {
    if (!history || !prompt.trim() || opening) return;
    const text = prompt;
    setOpening(true);
    setTurnError(null);
    setLive({ status: "", items: {} });
    const onEvent = new Channel<LiveEvent>();
    let activeTurn = "";
    onEvent.onmessage = (event) => {
      if (event.thread_id !== history.id) return;
      if (event.kind === "running") activeTurn = event.turn_id;
      if (!activeTurn || event.turn_id !== activeTurn) return;
      setLive(previous => updateLive(previous, event, { running: "turnRunning", approval: "approvalUnhandled", completed: "turnCompleted", failed: "turnExecutionFailed", interrupted: "turnInterrupted" }));
    };
    try { setHistory(await invoke<History>("send_turn", { id: history.id, text, onEvent })); setPrompt(""); setLive(previous => ({ ...previous, items: {} })); }
    catch (error) { setLive(previous => ({ ...previous, status: "" })); setTurnError(error === "resume_guard_unavailable" ? "sendUnavailable" : error === "approval_unhandled" ? "approvalUnhandled" : error === "result_unknown" || error === "cleanup_failed" ? "turnUnknown" : "turnFailed"); }
    finally { setOpening(false); }
  }
  async function openSession(id: string) {
    goalRequest.current++; setGoal(null); setGoalState("idle");
    if (history?.id !== id) setPrompt("");
    setHistory(null);
    setHistoryError(false);
    setTurnError(null);
    setLive({ status: "", items: {} });
    setOpening(true);
    try {
      const state = await invoke<string>("turn_state", { id });
      if (state === "ready") setHistory(await invoke<History>("resume_session", { id }));
      else {
        setHistory({ id, status: null, recovered_turn_status: null, entries: [] });
        setTurnError(state === "unknown" ? "turnUnknown" : "turnBusy");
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
    setTurnError(null);
    setLive({ status: "", items: {} });
    setGoal(null);
    setGoalState("idle");
  }

  function chatError(error: unknown, fallback: "sessionFailed" | "openProjectFailed" | "createChatFailed") {
    switch (error) {
      case "directory_missing": return "directoryMissing";
      case "directory_denied": return "directoryDenied";
      case "directory_invalid": return "directoryInvalid";
      case "directory_exists": return "directoryExists";
      case "project_default_unavailable": return "projectDefaultUnavailable";
      case "working_directory_unavailable": return "directoryUnavailable";
      default: return fallback;
    }
  }

  async function refreshSessions(target: ChatScope, cursor: string | null = null, term = query, fromArchive = archived) {
    if (loadingSessions || opening) return;
    setLoadingSessions(true);
    setSessionError(null);
    if (!cursor) { setSessions(null); setNextCursor(null); }
    try {
      const page = await invoke<ChatPage>("scoped_chats", { scope: target, cursor, search: term || null, archived: fromArchive });
      setSessions(previous => cursor ? [...(previous ?? []), ...page.sessions.filter(item => !previous?.some(existing => existing.id === item.id))] : page.sessions);
      setNextCursor(page.next_cursor === cursor ? null : page.next_cursor);
    } catch (error) {
      setSessionError(chatError(error, "sessionFailed"));
    } finally {
      setLoadingSessions(false);
    }
  }

  function openScope(target: ChatScope) {
    clearChat();
    setSearch("");
    setQuery("");
    setArchived(false);
    setScope(target);
    void refreshSessions(target, null, "", false);
  }

  function rememberProject(directory: string) {
    const next = [directory, ...projects.filter(path => path !== directory)];
    setProjects(next);
    try { localStorage.setItem("twinny.projects", JSON.stringify(next)); } catch { /* 当前窗口仍保留项目。 */ }
  }

  function showNewChat() {
    if (busy) return;
    clearChat();
    setScope(null);
    setSessionError(null);
    setDestination("new");
    setDraftProjectName("");
    setDraftProjectRoot(null);
  }

  async function chooseProjectRoot() {
    if (busy) return;
    setPicking(true);
    setSessionError(null);
    try {
      const directory = await invoke<string | null>("pick_project_parent", { title: t.projectStorage.choose });
      if (directory) setDraftProjectRoot(directory);
    } catch (error) {
      setSessionError(chatError(error, "openProjectFailed"));
    } finally {
      setPicking(false);
    }
  }

  async function startNewChat(event: React.FormEvent) {
    event.preventDefault();
    if (busy) return;
    setOpening(true);
    setSessionError(null);
    try {
      let target: ChatScope;
      if (destination === "assistant") {
        target = { mode: "personalAssistant" };
      } else {
        const directory = destination === "new" ? await invoke<string>("allocate_project", {
          parent: draftProjectRoot,
          name: draftProjectName.trim() || null,
        }) : destination.slice("project:".length);
        rememberProject(directory);
        target = { mode: "project", directory };
      }
      const chat = await invoke<History>("new_chat", { scope: target });
      openScope(target);
      setHistory(chat);
    } catch (error) {
      setSessionError(chatError(error, "createChatFailed"));
    } finally {
      setOpening(false);
    }
  }

  async function pickProject() {
    if (busy) return;
    setPicking(true);
    setSessionError(null);
    try {
      const directory = await invoke<string | null>("pick_project", { title: t.openProject });
      if (!directory) return;
      rememberProject(directory);
      openScope({ mode: "project", directory });
    } catch (error) {
      setSessionError(chatError(error, "openProjectFailed"));
    } finally {
      setPicking(false);
    }
  }

  async function createChat() {
    if (busy || !scope) return;
    clearChat();
    setSessionError(null);
    setOpening(true);
    try {
      setHistory(await invoke<History>("new_chat", { scope }));
    } catch (error) {
      setSessionError(chatError(error, "createChatFailed"));
    } finally {
      setOpening(false);
    }
  }
  useEffect(() => {
    setReviewLookupFailed(null);
    if (!project) { setReviewTarget(null); return; }
    let active = true;
    invoke<ProjectRepositories>("project_repositories", { workspace: project }).then(items => {
      if (active) setReviewTarget({ project, repositories: items });
    }, () => {
      if (!active) return;
      setReviewTarget(null);
      setReviewLookupFailed(project);
    });
    return () => { active = false; };
  }, [project, scope]);

  useEffect(() => {
    let active = true;
    invoke<{ can_send: boolean }>("desktop_info").then(
      value => { if (active) setCanSend(value.can_send); },
      () => { if (active) setMenuError("hostUnavailable"); },
    );
    return () => { active = false; };
  }, []);

  const menuActions = useRef({ openSettings, pickProject });
  useEffect(() => { menuActions.current = { openSettings, pickProject }; });
  useEffect(() => {
    let active = true;
    const subscription = listen<string>("twinny:native-menu", event => {
      if (!active) return;
      if (event.payload === "settings") void menuActions.current.openSettings();
      if (event.payload === "open-project") void menuActions.current.pickProject();
    });
    void subscription.then(() => active ? invoke("configure_native_menu", { locale }) : undefined)
      .catch(() => { if (active) setMenuError("menuFailed"); });
    return () => {
      active = false;
      void subscription.then(unlisten => unlisten(), () => undefined);
    };
  }, [locale]);

  const title = scope?.mode === "personalAssistant" ? t.personalAssistant : project ? projectName(project) : t.workspace;
  const chatTitle = history && sessions?.find(chat => chat.id === history.id)?.preview;
  return <div className="app">
    <header className="workbench-toolbar">
      <button type="button" className="quiet-button icon-label" aria-controls="workspace-navigation" aria-expanded={navigationVisible}
        onClick={() => setNavigationVisible(!navigationVisible)}><Icon name={navigationVisible ? "sidebarClose" : "sidebarOpen"} />{t.sidebar}</button>
      <span className="workbench-title">{title}</span>
      {!!repositories?.length && <button type="button" className="quiet-button" aria-controls="kody-panel" aria-expanded={reviewVisible}
        onClick={() => setReviewVisible(!reviewVisible)}>{t.review}</button>}
    </header>
    {menuError && <p className="workbench-alert" role="alert">{t[menuError]}</p>}
    {sessionError && <p className="workbench-alert" role="alert">{t[sessionError]}</p>}
    {project && reviewLookupFailed === project && <p className="workbench-alert" role="alert">{t.reviewRepositoryUnavailable}</p>}
    <main className="workbench">
      <aside id="workspace-navigation" className="workspace-navigation" hidden={!navigationVisible}>
        <nav aria-label={t.workspace}>
          <button className="navigation-item icon-label" disabled={busy} onClick={showNewChat}>
            <Icon name="newChat" /><span className="button-label">{t.newChat}</span>
          </button>
          <button className="navigation-item icon-label" aria-current={scope?.mode === "personalAssistant" ? "page" : undefined} disabled={busy}
            onClick={() => openScope({ mode: "personalAssistant" })}>
            <Icon name="assistant" filled={scope?.mode === "personalAssistant"} />
            <span className="button-label">{t.personalAssistant}</span>
          </button>
          <div className="workspace-heading">
            <h2>{t.projectMode}</h2>
            <button className="quiet-button icon-label" disabled={busy} onClick={() => void pickProject()}><Icon name="addProject" />{t.addProject}</button>
          </div>
          <ul className="project-list">{projects.map(directory => <li key={directory}>
            <button type="button" className="project-row icon-label" title={directory} aria-current={project === directory ? "true" : undefined}
              disabled={busy} onClick={() => openScope({ mode: "project", directory })}>
              <Icon name="project" filled={project === directory} /><span className="button-label">{projectName(directory)}</span>
            </button>
          </li>)}</ul>
        </nav>
        {scope && <div className="chat-navigation">
          <div className="workspace-heading">
            <h2>{t.sessions}</h2>
            <button className="quiet-button icon-label" disabled={busy} onClick={() => void createChat()}><Icon name="newChat" />{t.newChat}</button>
          </div>
          <form role="search" className="chat-search" onSubmit={event => {
            event.preventDefault();
            if (busy) return;
            setQuery(search.trim());
            void refreshSessions(scope, null, search.trim());
          }}>
            <input type="search" value={search} maxLength={512} aria-label={t.searchChats}
              placeholder={t.searchChats} onChange={event => setSearch(event.target.value)} />
            <button className="icon-label" disabled={busy}><Icon name="search" />{t.search}</button>
          </form>
          <button className="quiet-button icon-label" aria-pressed={archived} disabled={busy} onClick={() => {
            setArchived(!archived);
            void refreshSessions(scope, null, query, !archived);
          }}><Icon name="archive" filled={archived} />{t.archivedChats}</button>
          {sessions?.length === 0 && <p>{query ? t.noSearchResults : archived ? t.noArchivedChats : t.sessionEmpty}</p>}
          {sessions && sessions.length > 0 && <ul className="chat-list">{sessions.map(chat => <li key={chat.id}>
            <button className="session" aria-current={history?.id === chat.id ? "true" : undefined}
              disabled={busy} onClick={() => void openSession(chat.id)}>{chat.preview || t.sessionUntitled}</button>
          </li>)}</ul>}
          {loadingSessions && <p role="status">{t.sessionLoading}</p>}
          {sessionError && <button className="icon-label" disabled={busy} onClick={() => void refreshSessions(scope)}><Icon name="refresh" />{t.refresh}</button>}
          {nextCursor && <button disabled={busy} onClick={() => void refreshSessions(scope, nextCursor)}>{t.loadMore}</button>}
        </div>}
      </aside>
      <section className="conversation" aria-label={t.sessions}>
        {!scope && !opening && <div className="workspace-empty">
          <h1 className="workbench-welcome">{t.welcome}</h1>
          <form className="new-chat-form" onSubmit={event => void startNewChat(event)}>
            <label>{t.chatDestination}
              <select value={destination} disabled={busy} onChange={event => setDestination(event.target.value)}>
                <option value="new">{t.newProject}</option>
                <option value="assistant">{t.personalAssistant}</option>
                {projects.map(directory => <option key={directory} value={`project:${directory}`}>{projectName(directory)}</option>)}
              </select>
            </label>
            {destination === "new" && <>
              <label>{t.projectName}
                <input value={draftProjectName} maxLength={120} disabled={busy}
                  onChange={event => setDraftProjectName(event.target.value)} />
              </label>
              {draftProjectRoot && <small className="settings-path">{draftProjectRoot}</small>}
              <button type="button" className="quiet-button icon-label" disabled={busy} onClick={() => void chooseProjectRoot()}>
                <Icon name="openProject" />{t.projectStorage.choose}
              </button>
            </>}
            <button type="submit" className="primary-button icon-label" disabled={busy}><Icon name="newChat" />{t.newChat}</button>
          </form>
        </div>}
        {scope && !history && !opening && !historyError && <div className="workspace-empty">
          {loadingSessions ? <p role="status">{t.sessionLoading}</p> : <>
            <h1>{scope.mode === "personalAssistant" ? t.assistantWelcome : t.startChat}</h1>
            <p>{scope.mode === "personalAssistant" ? t.assistantHome : t.selectChat}</p>
            <button className="primary-button icon-label" disabled={busy} onClick={() => void createChat()}><Icon name="newChat" />{t.newChat}</button>
          </>}
        </div>}
        {opening && !history && <p role="status">{t.historyLoading}</p>}
        {historyError && <p role="alert">{t.historyFailed}</p>}
        {history && <div className="conversation-content">
          <h1>{chatTitle || t.sessionUntitled}</h1>
          <details key={history.id} className="chat-goal" onToggle={event => {
            if (event.currentTarget.open && goalState === "idle") void refreshGoal(history.id);
          }}>
            <summary>{t.goal}</summary>
            {goalState === "loading" && <p role="status">{t.goalLoading}</p>}
            {goalState === "error" && <p role="alert">{t.goalFailed}</p>}
            {goalState === "loaded" && (goal ? <><p>{reviewField(goal.status, locale)}</p><p className="message">{goal.objective}</p></> : <p>{t.goalEmpty}</p>)}
            {goalState !== "idle" && <button disabled={goalState === "loading"} onClick={() => void refreshGoal(history.id)}>{t.goalRefresh}</button>}
          </details>
          {history.recovered_turn_status && <p role="status">{t.recoveredStatus} · {reviewField(history.recovered_turn_status, locale)}</p>}
          {history.entries.length > 0 ? <ol className="messages">{history.entries.map((entry, index) => <li key={index}>
            <span className="message-author">{entry.kind === "userMessage" ? t.user : entry.kind === "agentMessage" ? t.assistant : t.error}</span>
            <p className="message">{entry.kind === "error" ? t.turnExecutionFailed : entry.text}</p>
          </li>)}</ol> : <p>{t.historyEmpty}</p>}
          {live.status && <p role="status">{t[live.status as "turnRunning" | "approvalUnhandled" | "turnCompleted" | "turnExecutionFailed" | "turnInterrupted"]}</p>}
          {Object.entries(live.items).map(([id, value]) => <p className="message" key={id}>{value}</p>)}
          {turnError && <p role="alert">{t[turnError]}</p>}
          {(turnError === "turnUnknown" || turnError === "approvalUnhandled") &&
            <button onClick={() => void recoverTurn()} disabled={opening}>{t.checkTurn}</button>}
          {canSend ? <form className="composer" onSubmit={event => { event.preventDefault(); if (!turnError) void sendTurn(); }}>
            <label htmlFor="prompt">{t.prompt}</label>
            <textarea id="prompt" value={prompt} onChange={event => setPrompt(event.target.value)} disabled={opening} maxLength={65536} />
            <button className="primary-button" type="submit" disabled={opening || !!turnError || !prompt.trim()}>{t.send}</button>
          </form> : <p className="composer-status">{t.sendUnavailable}</p>}
        </div>}
      </section>
      {project && !!repositories?.length && <aside className="kody-panel" id="kody-panel" hidden={!reviewVisible}>
        <ReviewPanel key={project} workspace={project} locale={locale} repositories={repositories} />
      </aside>}
    </main>
  </div>;
}

createRoot(document.getElementById("root")!).render(
  location.hash === "#settings" ? <SettingsWindow /> : <App />,
);
