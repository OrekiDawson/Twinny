import { Channel, invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import messages from "./messages.json";
import { updateLive, type LiveEvent } from "./live";
import { coverageForResults, reviewField, sameSnapshot } from "./review";
import { RetrySettings } from "./RetrySettings";
import "./style.css";

const locale = /^zh(-Hans)?(-CN|-SG|-MY)?$/i.test(navigator.language) ? "zh-CN" : "en-US";
const t = messages[locale];
document.documentElement.lang = locale;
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

function ReviewPanel() {
  const [workspace, setWorkspace] = useState("");
  const [pr, setPr] = useState("");
  const [status, setStatus] = useState<ReviewStatus | null>(null);
  const [findings, setFindings] = useState<Findings | null>(null);
  const [statusError, setStatusError] = useState(false);
  const [findingsError, setFindingsError] = useState(false);
  const [loading, setLoading] = useState(false);
  const [target, setTarget] = useState<{workspace: string; pr: number | null} | null>(null);
  async function refresh(event: React.FormEvent) {
    event.preventDefault();
    const number = pr ? Number(pr) : null;
    if (number !== null && (!Number.isSafeInteger(number) || number < 1)) return;
    const selected = { workspace: workspace.trim(), pr: number };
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
  return <><h2>{t.review}</h2><form onSubmit={refresh}>
    <label htmlFor="review-workspace">{t.reviewWorkspace}</label><input id="review-workspace" value={workspace} onChange={e => setWorkspace(e.target.value)} disabled={loading} required />
    <label htmlFor="review-pr">{t.reviewPr}</label><input id="review-pr" type="number" min="1" step="1" value={pr} onChange={e => setPr(e.target.value)} disabled={loading} />
    <button disabled={loading || !workspace.trim()}>{t.reviewRefresh}</button>
  </form>
    {loading && <p role="status">{t.reviewLoading}</p>}
    {statusError && <p role="alert">{t.reviewStatusUnavailable}</p>}
    {status && <><p>{status.repository} #{status.pullRequest.number}</p><p>{t.reviewCoverage}: {coverageLabel(coverageForResults(status.coverage, status, findings))}</p><p>{t.reviewCoverageNotice}</p><p>{t.reviewHead}: {status.pullRequest.headSha}</p><p>{t.reviewLocalHead}: {status.localHeadSha}</p><p>{t.reviewReviewedHead}: {status.currentEvidence?.reviewedCommitSha || t.reviewUnknown}</p>{status.activeReview && <p>{t.reviewActive}: {reviewField(status.activeReview.status, locale)} · {status.activeReview.reviewedCommitSha || t.reviewUnknown}</p>}{status.recentReviews?.length > 0 && <><p>{t.reviewRecent}</p><ul>{status.recentReviews.map((record, index) => <li key={index}><small>{reviewField(record.status, locale)} · {record.reviewedCommitSha || t.reviewUnknown}{record.createdAt ? ` · ${record.createdAt}` : ""}</small></li>)}</ul></>}{status.historyTruncated && <p role="status">{t.reviewHistoryTruncated}</p>}</>}
    {findingsError && <p role="alert">{t.reviewFindingsUnavailable}</p>}
    {findings && <><p>{t.reviewFindings}: {findings.findings.length} / {findings.count}</p><p>{findings.repository} #{findings.pullRequest.number}</p><p>{t.reviewHead}: {findings.headSha}</p>{status && (status.repository !== findings.repository || status.pullRequest.number !== findings.pullRequest.number || status.pullRequest.headSha !== findings.headSha) && <p role="alert">{t.reviewHeadChanged}</p>}<ul>{findings.findings.map(item => <li key={item.id}><strong>{item.author || t.reviewUnknown}</strong><small>{reviewField(item.kind, locale)} · {reviewField(item.status, locale)} · {reviewField(item.severity, locale)}{item.path ? ` · ${item.path}${item.line != null ? `:${item.line}` : item.originalLine != null ? `:${item.originalLine}` : ""}` : ""}</small><p className="message">{t.reviewFindingId}: {item.id}</p>{item.threadId && <p className="message">{t.reviewThreadId}: {item.threadId}</p>}<p className="message">{t.reviewFindingCommit}: {item.commitSha || t.reviewUnknown}</p><p className="message">{item.bodyOmitted ? t.reviewBodyOmitted : item.body}</p>{item.url && <p className="message">{item.url}</p>}</li>)}</ul>{findings.nextPage && <button disabled={loading} onClick={more}>{t.reviewMore}</button>}</>}
    {!loading && !status && !findings && !statusError && !findingsError && <p>{t.reviewUnavailable}</p>}
  </>;
}

function App() {
  const [host, setHost] = useState<{ version: string } | null>(null);
  const [failed, setFailed] = useState(false);
  const [sessions, setSessions] = useState<{id: string; preview: string; status: string | null}[] | null>(null);
  const [loadingSessions, setLoadingSessions] = useState(false);
  const [sessionError, setSessionError] = useState(false);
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
  async function refreshSessions(cursor: string | null = null) {
    if (loadingSessions) return;
    setLoadingSessions(true);
    setSessionError(false);
    if (!cursor) { setSessions(null); setNextCursor(null); }
    try {
      const page = await invoke<{sessions: {id: string; preview: string; status: string | null}[]; next_cursor: string | null}>("list_sessions", { cursor });
      setSessions(previous => cursor ? [...(previous ?? []), ...page.sessions.filter(item => !previous?.some(existing => existing.id === item.id))] : page.sessions);
      setNextCursor(page.next_cursor === cursor ? null : page.next_cursor);
    } catch {
      setSessionError(true);
    } finally {
      setLoadingSessions(false);
    }
  }
  useEffect(() => {
    let active = true;
    invoke<{ version: string }>("desktop_info").then(
      (value) => { if (active) setHost(value); },
      () => { if (active) setFailed(true); },
    );
    return () => { active = false; };
  }, []);

  return <div className="app">
    <header><strong>Twinny</strong><span>{t.workspace}</span><small role="status">{host ? `${t.version} ${host.version}` : failed ? t.hostUnavailable : t.loading}</small></header>
    <main>
      <aside><h2>{t.sessions}</h2><button onClick={() => void refreshSessions()} disabled={loadingSessions}>{t.refresh}</button>
        {sessions === null ? !loadingSessions && !sessionError && <p>{t.sessionUnavailable}</p> : sessions.length === 0 ? <p>{t.sessionEmpty}</p> : <ul>{sessions.map(session => <li key={session.id}><button className="session" disabled={opening} onClick={() => openSession(session.id)}><span>{session.preview || t.sessionUntitled}</span><small>{session.status || t.sessionUnknown}</small></button></li>)}</ul>}
        {loadingSessions && <p role="status">{t.sessionLoading}</p>}{sessionError && <p role="alert">{t.sessionFailed}</p>}{nextCursor && <button disabled={loadingSessions} onClick={() => void refreshSessions(nextCursor)}>{t.loadMore}</button>}
      </aside>
      <section><h1>{t.activity}</h1><RetrySettings labels={t.retry} />{history && <div><h2>{t.goal}</h2><button disabled={goalState === "loading"} onClick={() => void refreshGoal(history.id)}>{t.goalRefresh}</button>{goalState === "loading" ? <p role="status">{t.goalLoading}</p> : goalState === "error" ? <p role="alert">{t.goalFailed}</p> : goalState === "loaded" ? goal ? <><p>{goal.status}</p><p className="message">{goal.objective}</p></> : <p>{t.goalEmpty}</p> : <p>{t.goalNotLoaded}</p>}</div>}{opening && !live.status && <p role="status">{t.historyLoading}</p>}{historyError ? <p role="alert">{t.historyFailed}</p> : history ? <><p>{history.status || t.sessionUnknown}</p>{history.recovered_turn_status && <p role="status">{t.recoveredStatus}: {history.recovered_turn_status}</p>}{history.entries.length ? <ol>{history.entries.map((entry, i) => <li key={i}><strong>{entry.kind === "userMessage" ? t.user : entry.kind === "agentMessage" ? t.assistant : t.error}</strong><p className="message">{entry.text}</p></li>)}</ol> : <p>{t.historyEmpty}</p>}{live.status && <p role="status">{live.status}</p>}{Object.entries(live.items).map(([id, text]) => <p className="message" key={id}>{text}</p>)}<form onSubmit={event => { event.preventDefault(); if (!turnError) void sendTurn(); }}><label htmlFor="prompt">{t.prompt}</label><textarea id="prompt" value={prompt} onChange={event => setPrompt(event.target.value)} disabled={opening} maxLength={65536} /><button type="submit" disabled={opening || !!turnError || !prompt.trim()}>{t.send}</button></form>{turnError && <p role="alert">{turnError}</p>}{(turnError === t.turnUnknown || turnError === t.approvalUnhandled) && <button onClick={recoverTurn} disabled={opening}>{t.checkTurn}</button>}</> : !opening && <p>{t.activityUnavailable}</p>}</section>
      <aside><ReviewPanel /><h2>{t.release}</h2><p>{t.releaseUnavailable}</p></aside>
    </main>
  </div>;
}

createRoot(document.getElementById("root")!).render(<App />);
