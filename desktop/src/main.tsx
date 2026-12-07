import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import messages from "./messages.json";
import "./style.css";

const locale = /^zh(-Hans)?(-CN|-SG|-MY)?$/i.test(navigator.language) ? "zh-CN" : "en-US";
const t = messages[locale];
document.documentElement.lang = locale;
type History = { id: string; status: string | null; recovered_turn_status: string | null; entries: { kind: string; text: string }[] };

function App() {
  const [host, setHost] = useState<{ version: string } | null>(null);
  const [failed, setFailed] = useState(false);
  const [sessions, setSessions] = useState<{id: string; preview: string; status: string | null}[] | null>(null);
  const [loadingSessions, setLoadingSessions] = useState(false);
  const [sessionError, setSessionError] = useState(false);
  const [history, setHistory] = useState<History | null>(null);
  const [historyError, setHistoryError] = useState(false);
  const [opening, setOpening] = useState(false);
  const [prompt, setPrompt] = useState("");
  const [turnError, setTurnError] = useState("");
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
    try { setHistory(await invoke<History>("send_turn", { id: history.id, text })); setPrompt(""); }
    catch (error) { setTurnError(error === "result_unknown" || error === "cleanup_failed" ? t.turnUnknown : t.turnFailed); }
    finally { setOpening(false); }
  }
  async function openSession(id: string) {
    setHistory(null);
    setHistoryError(false);
    setTurnError("");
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
  async function refreshSessions() {
    setLoadingSessions(true);
    setSessionError(false);
    setSessions(null);
    try {
      setSessions(await invoke("list_sessions"));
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
      <aside><h2>{t.sessions}</h2><button onClick={refreshSessions} disabled={loadingSessions}>{t.refresh}</button>
        {loadingSessions ? <p role="status">{t.sessionLoading}</p> : sessionError ? <p role="status">{t.sessionFailed}</p> : sessions === null ? <p>{t.sessionUnavailable}</p> : sessions.length === 0 ? <p>{t.sessionEmpty}</p> : <ul>{sessions.map(session => <li key={session.id}><button className="session" disabled={opening} onClick={() => openSession(session.id)}><span>{session.preview || t.sessionUntitled}</span><small>{session.status || t.sessionUnknown}</small></button></li>)}</ul>}
      </aside>
      <section><h1>{t.activity}</h1>{opening && <p role="status">{t.historyLoading}</p>}{historyError ? <p role="alert">{t.historyFailed}</p> : history ? <><p>{history.status || t.sessionUnknown}</p>{history.recovered_turn_status && <p role="status">{t.recoveredStatus}: {history.recovered_turn_status}</p>}{history.entries.length ? <ol>{history.entries.map((entry, i) => <li key={i}><strong>{entry.kind === "userMessage" ? t.user : entry.kind === "agentMessage" ? t.assistant : t.error}</strong><p className="message">{entry.text}</p></li>)}</ol> : <p>{t.historyEmpty}</p>}<form onSubmit={event => { event.preventDefault(); if (!turnError) void sendTurn(); }}><label htmlFor="prompt">{t.prompt}</label><textarea id="prompt" value={prompt} onChange={event => setPrompt(event.target.value)} disabled={opening} maxLength={65536} /><button type="submit" disabled={opening || !!turnError || !prompt.trim()}>{t.send}</button></form>{turnError && <p role="alert">{turnError}</p>}{turnError === t.turnUnknown && <button onClick={recoverTurn} disabled={opening}>{t.checkTurn}</button>}</> : !opening && <p>{t.activityUnavailable}</p>}</section>
      <aside><h2>{t.review}</h2><p>{t.reviewUnavailable}</p><h2>{t.release}</h2><p>{t.releaseUnavailable}</p></aside>
    </main>
  </div>;
}

createRoot(document.getElementById("root")!).render(<App />);
