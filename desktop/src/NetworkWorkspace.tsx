import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { containsComposingInput } from "./composition";
import type messages from "./messages.json";
import { elevationPresentation } from "./platformUx";
import { 读取远端任务记录, 远端任务进行中, 远端任务重试键, type 远端任务, type 远端任务页, type 远端任务操作 } from "./live";

type Labels = typeof messages["en-US"]["networkWorkspace"];
type ElevationLabels = typeof messages["en-US"]["sessionPermission"]["elevation"];
type Peer = { deviceId: string; name: string };
type Project = {
  device: Peer;
  project: string;
  canCreate: boolean;
  canRun: boolean;
  activityAvailable?: boolean;
  queueAvailable?: boolean;
  executionOs?: string;
  runtimeSelection: { provider: string; model: string; reasoningEffort: string } | null;
};
type Session = { id: string; title?: string; observation: string };
type SessionPage = { project: string; sessions: Session[]; nextCursor: string | null };
type Output = { output: { text: string; nextOffset: number | null } };
type ActivityKind = "messageDelta" | "messageFinal" | "commandStarted" | "commandFinished"
  | "fileChangeStarted" | "fileChangeFinished" | "toolStarted" | "toolFinished" | "diff";
type ActivityEvent = { cursor: number; text: string; kind: ActivityKind; itemId: string | null; truncated: boolean };
type ActivityPage = { activity: { events: ActivityEvent[]; nextCursor: number; hasMore: boolean; lost: boolean } };
type Timeline = { requestId: string; cursor: number; lost: boolean; items: Map<string, ActivityEvent> };

function advanceTimeline(previous: Timeline, events: ActivityEvent[], cursor: number, lost: boolean): Timeline {
  const items = new Map(previous.items);
  for (const event of events) {
    if (event.cursor <= previous.cursor) continue;
    const key = event.kind === "diff" ? "diff" : `item:${event.itemId ?? event.cursor}`;
    const old = items.get(key);
    if (event.kind === "messageFinal" && event.truncated && old?.kind === "messageDelta") continue;
    const text = event.kind === "messageDelta" && old?.kind === "messageDelta" ? old.text + event.text : event.text;
    items.set(key, { ...event, text: text.slice(-32000), truncated: event.truncated || text.length > 32000 });
    if (items.size > 200) {
      const first = items.keys().next();
      if (!first.done) items.delete(first.value);
    }
  }
  return { ...previous, items, cursor, lost: previous.lost || lost };
}

async function query<T>(device: Peer, request: object) {
  const reply = await invoke<{ status: string; result: T }>("agent_query", { deviceId: device.deviceId, request });
  if (reply.status !== "completed") throw reply.status;
  return reply.result;
}

function projectName(project: Project) {
  return project.project.toLowerCase() === "wowtype" ? "WowType" : project.project;
}

export function NetworkWorkspace({ labels: t, elevation, visible, sidebar }: {
  labels: Labels; elevation: ElevationLabels; visible: boolean; sidebar: HTMLElement | null;
}) {
  const [projects, setProjects] = useState<Project[]>([]);
  const [connections, setConnections] = useState({ pending: true, paired: 0, unavailable: 0, failed: false });
  const [selection, setSelection] = useState<Project | null>(null);
  const [sessions, setSessions] = useState<SessionPage | null>(null);
  const [session, setSession] = useState<Session | null>(null);
  const [提权说明, 显示提权说明] = useState<Session | null>(null);
  const 提权界面 = elevationPresentation(selection?.executionOs, elevation);
  const [tasks, setTasks] = useState<远端任务[] | null>(null);
  const [output, setOutput] = useState<{ requestId: string; text: string; nextOffset: number | null } | null>(null);
  const [title, setTitle] = useState("");
  const [prompt, setPrompt] = useState("");
  const [busy, setBusy] = useState(false);
  const actionBusy = useRef(false);
  const [problem, setProblem] = useState<keyof Labels["errors"] | null>(null);
  const [taskRefreshFailed, setTaskRefreshFailed] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const [sessionRefresh, setSessionRefresh] = useState(0);
  const [pendingTurn, setPendingTurn] = useState<{
    sessionId: string; requestId: string; 状态: "accepted" | "queued";
  } | null>(null);
  const createRetry = useRef<{ key: string; id: string } | null>(null);
  const 任务重试记录 = useRef<Partial<Record<"普通" | "插话", {
    重试键: string; 请求编号: string; 操作: 远端任务操作;
  }>>>({});
  const sessionLoad = useRef(0);
  const taskLoad = useRef(0);
  const 任务记录 = useRef<Awaited<ReturnType<typeof 读取远端任务记录>>>(null);
  const [timeline, setTimeline] = useState<Timeline | null>(null);
  const [activityUnavailable, setActivityUnavailable] = useState(false);
  const task = tasks?.find(远端任务进行中);
  const activityRequest = task?.requestId ?? tasks?.filter(item => item.outputAvailable).at(-1)?.requestId;
  const isExecuting = !!task;

  function showError(error: unknown) {
    setProblem(typeof error === "string" && Object.hasOwn(t.errors, error)
      ? error as keyof Labels["errors"] : "unexpected");
  }

  useEffect(() => {
    let active = true;
    let timer: number | undefined;
    setConnections(previous => ({ ...previous, pending: true }));
    async function discover() {
      try {
        const peers = await invoke<Peer[]>("paired_devices");
        const results = await Promise.allSettled(peers.map(async device => ({
          ...await query<Omit<Project, "device">>(device, { operation: "projects" }), device,
        })));
        if (!active) return;
        setProjects(results.flatMap(result => result.status === "fulfilled" ? [result.value] : []));
        setConnections({ pending: false, paired: peers.length,
          unavailable: results.filter(result => result.status === "rejected").length, failed: false });
      } catch {
        if (active) setConnections({ pending: false, paired: 0, unavailable: 0, failed: true });
      } finally {
        if (active) timer = window.setTimeout(() => void discover(), 15000);
      }
    }
    void discover();
    return () => { active = false; window.clearTimeout(timer); };
  }, [refresh]);

  async function loadSessions(project: Project, cursor: string | null) {
    const generation = ++sessionLoad.current;
    try {
      const page = await query<SessionPage>(project.device, { operation: "sessions", project: project.project, cursor });
      if (generation !== sessionLoad.current) return;
      setSessions(current => cursor && current
        ? { ...page, sessions: [...current.sessions, ...page.sessions.filter(item => !current.sessions.some(before => before.id === item.id))] }
        : page);
    } catch (error) {
      if (generation === sessionLoad.current) showError(error);
    }
  }

  useEffect(() => {
    if (!selection) return;
    let active = true;
    let timer: number | undefined;
    async function refreshSessions(project: Project) {
      await loadSessions(project, null);
      if (active) timer = window.setTimeout(() => void refreshSessions(project), 12000);
    }
    void refreshSessions(selection);
    return () => { active = false; ++sessionLoad.current; window.clearTimeout(timer); };
  }, [selection, sessionRefresh]);

  useEffect(() => {
    if (!session || !selection || !selection.canRun) return;
    let active = true;
    let timer: number | undefined;
    async function poll(project: Project, id: string) {
      const generation = ++taskLoad.current;
      const 仍在观察 = () => active && generation === taskLoad.current;
      const 读页 = (游标: string | null) =>
        query<远端任务页>(project.device, { operation: "tasks", project: project.project, sessionId: id, cursor: 游标 });
      try {
        const 本次记录 = await 读取远端任务记录(任务记录.current, 读页, 仍在观察);
        if (!本次记录 || !仍在观察()) return;
        任务记录.current = 本次记录;
        const { 任务: 本次任务 } = 本次记录;
        setTasks(本次任务);
        setTaskRefreshFailed(false);
        setPendingTurn(value => value?.sessionId === id && 本次任务.some(task => task.requestId === value.requestId) ? null : value);
      } catch {
        if (仍在观察()) {
          任务记录.current = null;
          setTaskRefreshFailed(true);
        }
      } finally {
        if (仍在观察()) timer = window.setTimeout(() => void poll(project, id), 2500);
      }
    }
    void poll(selection, session.id);
    return () => { active = false; window.clearTimeout(timer); };
  }, [selection, session, sessionRefresh]);

  useEffect(() => {
    if (!visible || !selection?.activityAvailable || !session || !activityRequest) return;
    const project = selection;
    const sessionId = session.id;
    const requestId = activityRequest;
    let active = true;
    let timer: number | undefined;
    let current: Timeline = { requestId, cursor: 0, lost: false, items: new Map() };
    setActivityUnavailable(false);
    async function readActivity() {
      try {
        const { activity } = await query<ActivityPage>(project.device, {
          operation: "activity", project: project.project, sessionId, requestId, after: current.cursor,
        });
        if (!active) return;
        setActivityUnavailable(false);
        if (activity.events.length) {
          current = advanceTimeline(current, activity.events, activity.nextCursor, activity.lost);
          setTimeline(current);
        }
        if (activity.hasMore || isExecuting)
          timer = window.setTimeout(() => void readActivity(), activity.hasMore ? 0 : 1200);
      } catch {
        if (!active) return;
        setActivityUnavailable(true);
        if (isExecuting) timer = window.setTimeout(() => void readActivity(), 2500);
      }
    }
    void readActivity();
    return () => { active = false; window.clearTimeout(timer); };
  }, [visible, selection, session, activityRequest, isExecuting]);

  function selectSession(value: Session | null) {
    if (session === value) return;
    ++taskLoad.current;
    任务记录.current = null;
    setSession(value);
    setTimeline(null);
    setActivityUnavailable(false);
    setTasks(null);
    setOutput(null);
    setTaskRefreshFailed(false);
    setProblem(null);
  }

  async function act(run: () => Promise<void>) {
    if (actionBusy.current) return;
    actionBusy.current = true;
    setBusy(true);
    setProblem(null);
    try {
      await run();
    } catch (error) {
      showError(error);
    } finally {
      actionBusy.current = false;
      setBusy(false);
    }
  }

  async function create(project: Project, name: string) {
    const key = JSON.stringify([project.device.deviceId, project.project, name]);
    const requestId = createRetry.current?.key === key ? createRetry.current.id : crypto.randomUUID();
    createRetry.current = { key, id: requestId };
    const receipt = await query<{ sessionId: string }>(project.device, {
      operation: "create", project: project.project, requestId, name,
    });
    createRetry.current = null;
    setTitle("");
    selectSession({ id: receipt.sessionId, title: name, observation: "stored" });
    setSessionRefresh(value => value + 1);
  }

  async function send(project: Project, selected: Session, text: string, 操作: 远端任务操作, 轮次: string | null) {
    const 重试键 = 远端任务重试键([project.device.deviceId, project.project, selected.id], 操作, text, 轮次);
    const 请求类型 = 操作 === "steer" ? "插话" : "普通";
    const 上次请求 = 任务重试记录.current[请求类型];
    const 原请求 = 上次请求?.重试键 === 重试键 ? 上次请求 : { 重试键, 请求编号: crypto.randomUUID(), 操作 };
    任务重试记录.current[请求类型] = 原请求;
    const requestId = 原请求.请求编号;
    const receipt = await query<{ task: { state: string } }>(project.device, {
      operation: 原请求.操作, project: project.project, sessionId: selected.id, requestId, text,
      ...(原请求.操作 === "steer" && { turnId: 轮次 }),
    });
    const 状态 = receipt.task.state;
    if (状态 === "outcomeUnknown") throw 状态;
    const 拒绝 = 状态 === "rejected" || 状态 === "runtimeUnsupported" || 状态 === "commandSandboxUnavailable";
    if (!拒绝 && !["queued", "accepted", "running", "completed", "cancelled", "steered"].includes(状态)) throw "unexpected";
    if (任务重试记录.current[请求类型] === 原请求) delete 任务重试记录.current[请求类型];
    if (拒绝) throw 状态;
    if (原请求.操作 !== "steer" && (状态 === "queued" || 状态 === "accepted")) setPendingTurn({
      sessionId: selected.id, requestId, 状态,
    });
    setPrompt("");
    setSessionRefresh(value => value + 1);
  }

  async function stop(project: Project, selected: Session, turn: 远端任务) {
    const receipt = await query<{ task: { state: string } }>(project.device, {
      operation: "cancel", project: project.project, sessionId: selected.id,
      requestId: crypto.randomUUID(), turnId: turn.turnId,
    });
    if (receipt.task.state === "rejected" || receipt.task.state === "outcomeUnknown") throw receipt.task.state;
    setSessionRefresh(value => value + 1);
  }

  async function 撤回任务(项目: Project, 会话: Session, 任务: 远端任务) {
    const 回执 = await query<{ task: { state: string } }>(项目.device, {
      operation: "cancelQueued", project: 项目.project, sessionId: 会话.id, requestId: 任务.requestId,
    });
    if (回执.task.state !== "cancelled") throw "outcomeUnknown";
    setSessionRefresh(value => value + 1);
  }

  async function loadOutput(project: Project, selected: Session, requestId: string, offset = 0) {
    const result = await query<Output>(project.device, {
      operation: "result", project: project.project, sessionId: selected.id, requestId, offset,
    });
    setOutput(previous => ({ requestId, text: (offset && previous?.requestId === requestId ? previous.text : "") + result.output.text,
      nextOffset: result.output.nextOffset }));
  }

  const 活动轮次 = task?.turnId ?? null;
  const canSteer = !!活动轮次 && !taskRefreshFailed;
  const 等待回执 = pendingTurn?.sessionId === session?.id ? pendingTurn : null;
  const 当前项目 = projects.find(项目 => 项目.device.deviceId === selection?.device.deviceId && 项目.project === selection?.project);
  const 支持排队 = 当前项目?.canRun === true && 当前项目.queueAvailable === true;
  const 已有排队 = tasks?.some(任务 => 任务.state === "queued");
  const 主要操作: 远端任务操作 | null = 支持排队 && (task || 已有排队) ? "queue"
    : canSteer ? "steer" : task ? null : "run";
  const 可提交 = 当前项目?.canRun === true && !busy && !!prompt.trim() && !!tasks && !taskRefreshFailed && !等待回执;
  const runtime = selection?.runtimeSelection;
  return <>
    {sidebar && createPortal(<div className="chat-navigation">
      {projects.length > 0 && <ul className="project-list">{projects.map(project =>
        <li key={project.device.deviceId}>
          <button type="button" className="project-row" disabled={busy}
            aria-pressed={selection?.device.deviceId === project.device.deviceId}
            onClick={() => { setSelection(project); setSessions(null); selectSession(null); }}>
            {projectName(project)} · {project.device.name}
          </button>
        </li>)}</ul>}
      {sessions && <ul className="chat-list">{sessions.sessions.map(item =>
        <li key={item.id}><button type="button" className="session" disabled={busy} title={item.id}
          aria-current={item.id === session?.id ? "true" : undefined}
          onClick={() => selectSession(item)}>{item.title || item.id}</button></li>)}</ul>}
      {selection && sessions?.nextCursor && <button type="button" className="quiet-button"
        disabled={busy} onClick={() => void loadSessions(selection, sessions.nextCursor)}>{t.more}</button>}
    </div>, sidebar)}
    <section className="conversation network-workspace" aria-label={t.title} hidden={!visible}>
    <div className="conversation-content">
      <div className="conversation-stream">
        <div className="workspace-heading">
          <h1 className="conversation-title">{t.title}</h1>
          <button type="button" className="quiet-button" disabled={busy || connections.pending}
            onClick={() => setRefresh(value => value + 1)}>{t.reconnect}</button>
        </div>
        {connections.pending && <p role="status">{t.connecting}</p>}
        {connections.failed && <p role="alert">{t.errors.trust_unavailable}</p>}
        {!connections.pending && !connections.failed && !connections.paired && <p>{t.noDevices}</p>}
        {connections.unavailable > 0 && <p role="status">{t.unavailable}</p>}
        {selection && <>
          <h2>{projectName(selection)} · {selection.device.name}</h2>
          {runtime && <p>{runtime.provider} · {runtime.model} · {runtime.reasoningEffort}</p>}
          {selection.canCreate && <form className="network-actions" onSubmit={event => {
            event.preventDefault();
            if (!containsComposingInput(event.currentTarget) && title.trim()) void act(() => create(selection, title.trim()));
          }}>
            <label>{t.sessionName} <input value={title} maxLength={80} onChange={event => setTitle(event.target.value)} disabled={busy} /></label>
            <button className="primary-button" disabled={busy || !title.trim()}>{t.create}</button>
          </form>}
          {sessions?.sessions.length === 0 && !session && <p>{t.noSessions}</p>}
        </>}
        {session && selection && <>
          <div className="workspace-heading">
            <h2 title={session.id}>{session.title || session.id}</h2>
            {selection.canRun && <button type="button" className="quiet-button"
              aria-expanded={提权说明 === session}
              onClick={() => 显示提权说明(提权说明 === session ? null : session)}>{提权界面.label}</button>}
          </div>
          {提权说明 === session && <p role="status">
            {提权界面.setup === "unknown" ? elevation.unknownHost + " " : ""}{elevation.remoteSetup}
          </p>}
          {taskRefreshFailed && <p role="status">{t.statusUnavailable}</p>}
          {!taskRefreshFailed && 等待回执 && <p role="status">{t.states[等待回执.状态]}</p>}
          {!taskRefreshFailed && tasks && tasks.length === 0 && !等待回执 && <p>{t.noTasks}</p>}
          {tasks && <ul className="network-tasks">{tasks.map(item => {
            const state = item.turnStatus ?? item.state;
            return <li key={item.requestId}>
              <span>{t.states[state as keyof Labels["states"]] ?? t.states.outcomeUnknown}</span>
              {item.state === "queued" && 当前项目?.canRun && <button className="quiet-button" type="button"
                disabled={busy || taskRefreshFailed}
                onClick={() => void act(() => 撤回任务(selection, session, item))}>{t.cancelQueued}</button>}
              {item.outputAvailable && <button className="quiet-button" type="button" disabled={busy}
                onClick={() => void act(() => loadOutput(selection, session, item.requestId))}>{t.result}</button>}
            </li>;
          })}</ul>}
          {activityUnavailable && isExecuting && <p role="status">{t.activityUnavailable}</p>}
          {timeline?.requestId === activityRequest && timeline && timeline.items.size > 0 && <section aria-label={t.activityTitle}>
            <h3>{t.activityTitle}</h3>
            {timeline.lost && <p role="status">{t.activityGap}</p>}
            <ol className="network-tasks">{[...timeline.items.values()].map(event => <li key={event.kind === "diff" ? "diff" : event.itemId ?? event.cursor}>
              {event.kind === "messageDelta" || event.kind === "messageFinal" ? <p className="message" dir="auto">{event.text}</p>
                : event.kind === "diff" ? <details>
                  <summary>{t.activity.diff}</summary><pre className="network-output" dir="auto">{event.text}</pre>
                </details> : <span>{t.activity[event.kind]}{event.text && <> · {event.text}</>}</span>}
              {event.truncated && <p>{t.activityTruncated}</p>}
            </li>)}</ol>
          </section>}
          {output && <>
            <pre className="network-output" dir="auto">{output.text}</pre>
            {output.nextOffset !== null && <button type="button" className="quiet-button" disabled={busy}
              onClick={() => void act(() => loadOutput(selection, session, output.requestId, output.nextOffset ?? 0))}>{t.more}</button>}
          </>}
        </>}
        {problem && <p role="alert">{t.errors[problem]}</p>}
      </div>
      {selection?.canRun && session && <form className="composer" onSubmit={event => {
        event.preventDefault();
        if (!可提交 || !主要操作 || containsComposingInput(event.currentTarget)) return;
        void act(() => send(selection, session, prompt.trim(), 主要操作, 活动轮次));
      }}>
        <textarea value={prompt} aria-label={t.taskPrompt} placeholder={t.taskPrompt}
          onChange={event => setPrompt(event.target.value)} />
        <div className="network-actions">
          {task && canSteer && <button type="button" className="quiet-button" disabled={busy}
            onClick={() => void act(() => stop(selection, session, task))}>{t.stop}</button>}
          {主要操作 === "queue" && canSteer && <button type="button" className="quiet-button" disabled={!可提交}
            onClick={event => {
              if (可提交 && event.currentTarget.form && !containsComposingInput(event.currentTarget.form)) {
                void act(() => send(selection, session, prompt.trim(), "steer", 活动轮次));
              }
            }}>{t.steer}</button>}
          <button className="primary-button" disabled={!可提交 || !主要操作}>
            {主要操作 === "steer" ? t.steer : 主要操作 === "queue" ? t.queue : t.send}
          </button>
        </div>
      </form>}
    </div>
  </section>
  </>;
}
