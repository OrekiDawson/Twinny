import { invoke } from "@tauri-apps/api/core";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { containsComposingInput } from "./composition";
import { 消息提交提示, 消息输入框 } from "./消息输入框";
import { 会话工作区 } from "./会话工作区";
import { 按活动分组, 会话活动组 } from "./会话执行活动";
import { Markdown内容 } from "./Markdown内容";
import { 模型显示名称 } from "./ComposerModel";
import type messages from "./messages.json";
import { elevationPresentation } from "./platformUx";
import { 合并远端会话页, 合并远端活动, 读取远端任务记录, 远端任务进行中, 远端任务重试键, 远端访问被拒绝, 远端工作区权限, 远端执行活动,
  type 远端活动页, type 远端活动记录, type 远端任务, type 远端任务页, type 远端任务操作, type 远端任务权限公告 } from "./live";

type Labels = typeof messages["en-US"]["networkWorkspace"];
type ElevationLabels = typeof messages["en-US"]["sessionPermission"]["elevation"];
type Peer = { deviceId: string; name: string };
type Project = 远端任务权限公告 & {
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
const 完成后活动补读次数 = 3;

async function query<T>(device: Peer, request: object) {
  const reply = await invoke<{ status: string; result: T }>("agent_query", { deviceId: device.deviceId, request });
  if (reply.status !== "completed") throw reply.status;
  return reply.result;
}

function projectName(project: Project) {
  return project.project.toLowerCase() === "wowtype" ? "WowType" : project.project;
}

function 项目范围键(项目: Project, 会话ID?: string) {
  const 作用域 = [项目.device.deviceId, 项目.project];
  if (会话ID !== undefined) 作用域.push(会话ID);
  return JSON.stringify(作用域);
}

export function 会话活动列表({ 活动, 文案, 执行文案, Markdown文案 }: {
  活动: 远端活动记录; 文案: Labels; 执行文案: typeof messages["en-US"]["executionActivity"]; Markdown文案: typeof messages["en-US"]["markdown"];
}) {
  if (!活动.条目.size) return null;
  const 分组 = 按活动分组([...活动.条目.entries()], ([, 事件]) => 远端执行活动(事件));
  return <section aria-label={文案.activityTitle}>
    {活动.缺失 && <p className="conversation-live" role="status">{文案.activityGap}</p>}
    <ol className="network-tasks network-timeline">{分组.map(组 => "活动" in 组
      ? <li key={组.开始}><会话活动组 活动={组.活动} 文案={执行文案} /></li>
      : <li key={组.原项[0]}><Markdown内容 正文={组.原项[1].text} 文案={Markdown文案} 流式={组.原项[1].kind === "messageDelta"} />
        {组.原项[1].truncated && <small>{文案.activityTruncated}</small>}</li>)}</ol>
  </section>;
}

export function NetworkWorkspace({ labels: t, 执行文案, Markdown文案, elevation, visible, sidebar, 换行名称, 未命名会话, 档位文案, 最新消息 }: {
  labels: Labels; Markdown文案: typeof messages["en-US"]["markdown"]; 执行文案: typeof messages["en-US"]["executionActivity"]; elevation: ElevationLabels; visible: boolean; sidebar: HTMLElement | null; 换行名称: string;
  未命名会话: string; 档位文案: Readonly<Record<string, string>>; 最新消息: string;
}) {
  const [projects, setProjects] = useState<Project[]>([]);
  const [connections, setConnections] = useState({ pending: true, paired: 0, unavailable: 0, failed: false });
  const [selection, setSelection] = useState<Project | null>(null);
  const [目录拒绝, 设置目录拒绝] = useState(false);
  const [已确认配对, 更新已确认配对] = useState<Set<string> | null>(null);
  const [拒绝共享的设备, 更新拒绝共享的设备] = useState<Set<string>>(new Set());
  const [待复核设备, 设置待复核设备] = useState<string | null>(null);
  const 所选设备 = selection?.device.deviceId;
  const 当前项目 = projects.find(项目 => 项目.device.deviceId === selection?.device.deviceId && 项目.project === selection?.project);
  const 目录不可读 = 目录拒绝 || (!!所选设备 && (
    已确认配对?.has(所选设备) === false || 拒绝共享的设备.has(所选设备)
    || (!当前项目 && projects.some(项目 => 项目.device.deviceId === 所选设备))
  ));
  const 当前设备待复核 = 所选设备 !== undefined && 待复核设备 === 所选设备;
  const 当前可运行 = 当前项目?.canRun === true && !目录不可读 && !connections.failed && !当前设备待复核;
  const 项目仅共享 = 当前项目?.canRun === false;
  const 当前可读取活动 = 当前项目?.activityAvailable === true && 当前可运行;
  const [sessions, setSessions] = useState<SessionPage | null>(null);
  const [session, setSession] = useState<Session | null>(null);
  const [提权说明, 显示提权说明] = useState<Session | null>(null);
  const 提权界面 = elevationPresentation(当前项目?.executionOs, elevation);
  const [tasks, setTasks] = useState<远端任务[] | null>(null);
  const [output, setOutput] = useState<{ requestId: string; text: string; nextOffset: number | null } | null>(null);
  const [title, setTitle] = useState("");
  const [prompt, setPrompt] = useState("");
  const [busy, setBusy] = useState(false);
  const actionBusy = useRef(false);
  const [problem, setProblem] = useState<keyof Labels["errors"] | null>(null);
  const [任务读取状态, 设置任务读取状态] = useState<"访问被拒绝" | "暂不可用" | null>(null);
  const [refresh, setRefresh] = useState(0);
  const 设备发现代次 = useRef(0);
  const [sessionRefresh, setSessionRefresh] = useState(0);
  const [待确认请求, 设置待确认请求] = useState<Record<string, {
    requestId: string; 状态: "accepted" | "queued";
  }>>({});
  const createRetry = useRef<{ key: string; id: string } | null>(null);
  const 任务重试记录 = useRef<Partial<Record<"普通" | "插话", {
    重试键: string; 请求编号: string; 操作: 远端任务操作;
  }>>>({});
  const sessionLoad = useRef(0);
  const 后续复核 = useRef<string | null>(null);
  const 先读首页 = useRef(true);
  const 已展开到 = useRef<string | null>(null);
  const 目录请求 = useRef<Set<string>>(new Set());
  const [读取中的目录, 设置读取中的目录] = useState<Set<string>>(new Set());
  const taskLoad = useRef(0);
  const 任务展示版本 = useRef(0);
  const 任务记录 = useRef<Awaited<ReturnType<typeof 读取远端任务记录>>>(null);
  const 已读活动 = useRef<远端活动记录 | null>(null);
  const [timeline, setTimeline] = useState<远端活动记录 | null>(null);
  const [activityUnavailable, setActivityUnavailable] = useState(false);
  const 任务不可读 = 目录不可读 || 项目仅共享 || 任务读取状态 === "访问被拒绝";
  const task = tasks?.find(远端任务进行中);
  const activityRequest = task?.requestId ?? tasks?.filter(item => item.state === "completed" && !!item.turnId).at(-1)?.requestId;
  const isExecuting = !!task;
  const 活动范围 = selection && session && activityRequest
    ? JSON.stringify([selection.device.deviceId, selection.project, session.id, activityRequest]) : null;

  function showError(error: unknown) {
    setProblem(typeof error === "string" && Object.hasOwn(t.errors, error)
      ? error as keyof Labels["errors"] : "unexpected");
  }

  function 清除任务展示() {
    ++任务展示版本.current;
    任务记录.current = null;
    已读活动.current = null;
    setTasks(null);
    setTimeline(null);
    setActivityUnavailable(false);
    setOutput(null);
  }

  useLayoutEffect(() => {
    if (目录不可读 || 项目仅共享) {
      ++taskLoad.current;
      清除任务展示();
    }
    if (目录不可读) {
      ++sessionLoad.current;
      后续复核.current = null;
      先读首页.current = true;
      已展开到.current = null;
      setSessions(null);
      setSession(null);
      设置任务读取状态(null);
    }
  }, [目录不可读, 项目仅共享]);

  useLayoutEffect(() => {
    if (session && !当前可运行) 设置任务读取状态(之前 => 之前 ?? "暂不可用");
  }, [session, 当前可运行]);

  const 活动能力关闭 = !!当前项目 && 当前项目.activityAvailable !== true;
  useLayoutEffect(() => {
    if (活动能力关闭) {
      已读活动.current = null;
      setTimeline(null);
      setActivityUnavailable(false);
    }
  }, [活动能力关闭]);

  useEffect(() => {
    if (!visible) return;
    let active = true;
    const 仍在发现 = () => active && 设备发现代次.current === refresh;
    let timer: number | undefined;
    setConnections(previous => ({ ...previous, pending: true }));
    async function discover() {
      try {
        const peers = await invoke<Peer[]>("paired_devices");
        if (!仍在发现()) return;
        const 已配对 = new Set(peers.map(设备 => 设备.deviceId));
        setConnections(之前 => ({ ...之前, paired: peers.length, failed: false }));
        更新已确认配对(已配对);
        setProjects(之前 => 之前.filter(项目 => 已配对.has(项目.device.deviceId)));
        设置待复核设备(设备 => 设备 && 已配对.has(设备) ? 设备 : null);
        更新拒绝共享的设备(之前 => new Set([...之前].filter(设备 => 已配对.has(设备))));
        let 不可用 = 0;
        await Promise.all(peers.map(async 设备 => {
          try {
            const 项目 = { ...await query<Omit<Project, "device">>(设备, { operation: "projects" }), device: 设备 };
            if (!仍在发现()) return;
            setProjects(之前 => {
              const 位置 = 之前.findIndex(值 => 值.device.deviceId === 设备.deviceId);
              return 位置 < 0 ? [...之前, 项目].sort((甲, 乙) => 甲.device.name.localeCompare(乙.device.name))
                : 之前.map((值, 索引) => 位置 === 索引 ? 项目 : 值);
            });
            更新拒绝共享的设备(之前 => {
              if (!之前.has(设备.deviceId)) return 之前;
              const 更新 = new Set(之前);
              更新.delete(设备.deviceId);
              return 更新;
            });
          } catch (错误) {
            if (!仍在发现()) return;
            ++不可用;
            setProjects(之前 => 之前.filter(项目 => 项目.device.deviceId !== 设备.deviceId));
            if (远端访问被拒绝(错误)) {
              更新拒绝共享的设备(之前 => 之前.has(设备.deviceId) ? 之前 : new Set([...之前, 设备.deviceId]));
            }
          } finally {
            if (仍在发现()) 设置待复核设备(原设备 => 原设备 === 设备.deviceId ? null : 原设备);
          }
        }));
        if (!仍在发现()) return;
        setConnections({ pending: false, paired: peers.length, unavailable: 不可用, failed: false });
      } catch {
        if (仍在发现()) {
          setProjects([]);
          设置待复核设备(null);
          setConnections({ pending: false, paired: 0, unavailable: 0, failed: true });
        }
      } finally {
        if (仍在发现()) timer = window.setTimeout(() => void discover(), 15000);
      }
    }
    void discover();
    return () => { active = false; window.clearTimeout(timer); };
  }, [refresh, visible]);

  async function loadSessions(project: Project, cursor: string | null, 后台 = false) {
    const 范围 = 项目范围键(project);
    if (目录请求.current.has(范围)) return;
    目录请求.current.add(范围);
    设置读取中的目录(new Set(目录请求.current));
    const generation = ++sessionLoad.current;
    try {
      const page = await query<SessionPage>(project.device, {
        operation: "sessions", project: project.project, cursor,
      });
      if (generation !== sessionLoad.current) return;
      if (cursor && !后台) {
        已展开到.current = page.nextCursor ?? page.sessions.at(-1)?.id ?? cursor;
      }
      if (后台) {
        if (cursor && (!page.nextCursor || !已展开到.current || page.nextCursor >= 已展开到.current)) {
          后续复核.current = null;
        } else if (cursor || !后续复核.current || page.nextCursor === null || 后续复核.current < page.nextCursor) {
          后续复核.current = page.nextCursor;
        }
        先读首页.current = cursor !== null;
      }
      设置目录拒绝(false);
      setSessions(current => 合并远端会话页(current, page, cursor));
    } catch (error) {
      if (generation !== sessionLoad.current) return;
      if (远端访问被拒绝(error)) {
        设置目录拒绝(true);
        setSessions(null);
      } else {
        // 历史页失败时让出下一轮给首页，保留原游标供之后重试。
        if (后台 && cursor !== null) 先读首页.current = true;
        showError(error);
      }
    } finally {
      目录请求.current.delete(范围);
      设置读取中的目录(new Set(目录请求.current));
    }
  }

  useEffect(() => {
    if (!visible || !selection) return;
    let active = true;
    let timer: number | undefined;
    async function refreshSessions(project: Project) {
      const 候选 = 后续复核.current;
      const 下页 = !先读首页.current && 候选 && 已展开到.current && 候选 < 已展开到.current
        ? 候选 : null;
      await loadSessions(project, 下页, true);
      if (active) timer = window.setTimeout(() => void refreshSessions(project), 12000);
    }
    void refreshSessions(selection);
    return () => { active = false; ++sessionLoad.current; window.clearTimeout(timer); };
  }, [selection, sessionRefresh, visible]);

  useEffect(() => {
    if (!session || !selection || !当前可运行) return;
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
        设置任务读取状态(null);
        const 范围 = 项目范围键(project, id);
        设置待确认请求(之前 => {
          const 待确认 = 之前[范围];
          if (!待确认 || !本次任务.some(task => task.requestId === 待确认.requestId)) return 之前;
          const 结果 = { ...之前 };
          delete 结果[范围];
          return 结果;
        });
      } catch (错误) {
        if (仍在观察()) {
          if (远端访问被拒绝(错误)) {
            清除任务展示();
            设置任务读取状态("访问被拒绝");
          } else {
            任务记录.current = null;
            设置任务读取状态("暂不可用");
          }
        }
      } finally {
        if (仍在观察()) timer = window.setTimeout(() => void poll(project, id), 2500);
      }
    }
    void poll(selection, session.id);
    return () => { active = false; window.clearTimeout(timer); };
  }, [selection, session, sessionRefresh, 当前可运行]);

  useLayoutEffect(() => {
    if (!visible || !当前可读取活动 || 任务不可读 || !selection || !session || !activityRequest || !活动范围) return;
    const project = selection;
    const sessionId = session.id;
    const requestId = activityRequest;
    let active = true;
    let timer: number | undefined;
    const 空记录: 远端活动记录 = { 范围: 活动范围, 游标: 0, 缺失: false, 条目: new Map(), 待衔接: new Set() };
    let current = 已读活动.current?.范围 === 活动范围 ? 已读活动.current : 空记录;
    let 完成后补读 = 完成后活动补读次数;
    setActivityUnavailable(false);
    async function readActivity() {
      try {
        const { activity } = await query<{ activity: 远端活动页 }>(project.device, {
          operation: "activity", project: project.project, sessionId, requestId, after: current.游标,
        });
        if (!active) return;
        setActivityUnavailable(false);
        if (activity.events.length || activity.lost || activity.nextCursor !== current.游标) {
          current = 合并远端活动(current, activity);
          已读活动.current = current;
          setTimeline(current);
        }
        if (activity.hasMore || isExecuting)
          timer = window.setTimeout(() => void readActivity(), activity.hasMore ? 0 : 1200);
      } catch (错误) {
        if (!active) return;
        setActivityUnavailable(true);
        if (远端访问被拒绝(错误)) {
          current = 空记录;
          已读活动.current = null;
          setTimeline(null);
        }
        if (isExecuting || (错误 !== "resultUnavailable" && 完成后补读-- > 0)) {
          timer = window.setTimeout(() => void readActivity(), 2500);
        }
      }
    }
    void readActivity();
    return () => { active = false; window.clearTimeout(timer); };
  }, [visible, selection, session, activityRequest, 活动范围, isExecuting, 当前可读取活动, 任务不可读]);

  function selectSession(value: Session | null) {
    if (session === value) return;
    ++taskLoad.current;
    清除任务展示();
    setSession(value);
    设置任务读取状态(null);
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
    if (原请求.操作 !== "steer" && (状态 === "queued" || 状态 === "accepted")) {
      设置待确认请求(之前 => ({ ...之前, [项目范围键(project, selected.id)]: { requestId, 状态 } }));
    }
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
    const 展示版本 = 任务展示版本.current;
    const result = await query<Output>(project.device, {
      operation: "result", project: project.project, sessionId: selected.id, requestId, offset,
    });
    if (展示版本 !== 任务展示版本.current) return;
    setOutput(previous => ({ requestId, text: (offset && previous?.requestId === requestId ? previous.text : "") + result.output.text,
      nextOffset: result.output.nextOffset }));
  }

  const 活动轮次 = task?.turnId ?? null;
  const 操作可用 = 当前可运行 && !任务读取状态;
  const 权限状态 = 远端工作区权限(当前项目, 操作可用 ? task : undefined);
  const [权限标题, 权限说明] = {
    confirmed: [t.confirmedWorkspacePermission, t.confirmedWorkspacePermissionDetail],
    planned: [t.workspacePermission, t.workspacePermissionDetail],
    unknown: [t.executionPermission, t.unknownPermissionDetail],
  }[权限状态];
  const canSteer = !!活动轮次 && 操作可用;
  const 等待回执 = selection && session ? 待确认请求[项目范围键(selection, session.id)] : undefined;
  const 支持排队 = 当前可运行 && 当前项目?.queueAvailable === true;
  const 已有排队 = tasks?.some(任务 => 任务.state === "queued");
  const 主要操作: 远端任务操作 | null = 支持排队 && (task || 已有排队) ? "queue"
    : canSteer ? "steer" : task ? null : "run";
  const 主要操作名称 = 主要操作 === "steer" ? t.steer : 主要操作 === "queue" ? t.queue : t.send;
  const 可提交 = 操作可用 && !busy && !!prompt.trim() && !!tasks && !等待回执;
  const runtime = 目录不可读 || connections.failed ? null : 当前项目?.runtimeSelection;
  const 远端模型 = runtime && [模型显示名称(runtime.model), 档位文案[runtime.reasoningEffort]].filter(Boolean).join(" · ");
  const 会话更新 = useMemo(() => [timeline, output], [timeline, output]);
  const 远程输入 = selection && session && 当前可运行 && !任务不可读 && <form className="composer" onSubmit={event => {
        event.preventDefault();
        if (!可提交 || !主要操作 || containsComposingInput(event.currentTarget)) return;
        void act(() => send(selection, session, prompt.trim(), 主要操作, 活动轮次));
      }}>
        <消息输入框 value={prompt} aria-label={t.taskPrompt} placeholder={t.taskPrompt}
          可以提交={可提交 && !!主要操作} 提交名称={主要操作 ? 主要操作名称 : undefined} 换行名称={换行名称}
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
          {远端模型 && <span className="network-composer-model" dir="auto">{远端模型}</span>}
          <消息提交提示 提交名称={主要操作 ? 主要操作名称 : undefined} 换行名称={换行名称}>
            <button className="primary-button" disabled={!可提交 || !主要操作}>{主要操作名称}</button>
          </消息提交提示>
        </div>
      </form>;

  return <>
    {sidebar && createPortal(<div className="chat-navigation">
      {projects.length > 0 && <ul className="project-list">{projects.filter(project =>
        !拒绝共享的设备.has(project.device.deviceId) && 已确认配对?.has(project.device.deviceId) !== false
      ).map(project =>
        <li key={project.device.deviceId}>
          <button type="button" className="project-row"
            disabled={busy || (当前项目 === project && 目录拒绝 && 读取中的目录.has(项目范围键(project)))}
            aria-pressed={当前项目 === project}
            onClick={() => {
              if (当前项目 === project) {
                if (目录拒绝) void loadSessions(project, null);
                return;
              }
              ++sessionLoad.current;
              setSelection(project);
              后续复核.current = null;
              先读首页.current = true;
              已展开到.current = null;
              设置目录拒绝(false);
              setSessions(null);
              selectSession(null);
            }}>
            {projectName(project)} · {project.device.name}
          </button>
        </li>)}</ul>}
      {!目录不可读 && sessions && <ul className="chat-list">{sessions.sessions.map(item =>
        <li key={item.id}><button type="button" className="session" disabled={busy} title={item.title || 未命名会话}
          aria-current={item.id === session?.id ? "true" : undefined}
          onClick={() => selectSession(item)}>{item.title || 未命名会话}</button></li>)}</ul>}
      {当前项目 && !目录不可读 && sessions?.nextCursor && <button type="button" className="quiet-button"
        disabled={busy || 读取中的目录.has(项目范围键(当前项目))}
        onClick={() => void loadSessions(当前项目, sessions.nextCursor)}>{t.more}</button>}
    </div>, sidebar)}
    <section className="conversation network-workspace" aria-label={t.title} hidden={!visible}>
      <会话工作区 标题={session && !目录不可读 ? session.title || 未命名会话 : t.title}
        会话={selection && session && !目录不可读 ? JSON.stringify([selection.device.deviceId, selection.project, session.id]) : undefined}
        更新={会话更新} 最新消息={最新消息} 输入={远程输入}
        标题操作={<>
          {session && selection && 当前可运行 && !目录不可读 && !任务不可读 && <button type="button" className="quiet-button"
            aria-expanded={提权说明 === session} onClick={() => 显示提权说明(提权说明 === session ? null : session)}>{权限标题}</button>}
          <button type="button" className="quiet-button" disabled={busy || connections.pending}
            onClick={() => {
              ++taskLoad.current;
              if (session) 设置任务读取状态("暂不可用");
              设置待复核设备(所选设备 ?? null);
              setConnections(之前 => ({ ...之前, pending: true }));
              setRefresh(++设备发现代次.current);
            }}>{t.reconnect}</button>
        </>}>
        {connections.pending && <p role="status">{t.connecting}</p>}
        {connections.failed && <p role="alert">{t.errors.trust_unavailable}</p>}
        {!connections.pending && !connections.failed && !connections.paired && <p>{t.noDevices}</p>}
        {connections.unavailable > 0 && <p role="status">{t.unavailable}</p>}
        {目录不可读 && <p role="status">{t.sessionAccessDenied}</p>}
        {selection && !目录不可读 && <>
          <h2>{projectName(selection)} · {selection.device.name}</h2>
          {!当前项目 && <p role="status">{t.statusUnavailable}</p>}
          {runtime && !远程输入 && <details className="settings-disclosure">
            <summary dir="auto">{模型显示名称(runtime.model)}{Object.hasOwn(档位文案, runtime.reasoningEffort)
              ? " · " + 档位文案[runtime.reasoningEffort] : ""}</summary>
            <p>{t.runtimeProvider} <code>{runtime.provider}</code></p>
          </details>}
          {当前项目?.canCreate && !connections.failed && <form className="network-actions" onSubmit={event => {
            event.preventDefault();
            if (!containsComposingInput(event.currentTarget) && title.trim()) void act(() => create(当前项目, title.trim()));
          }}>
            <label>{t.sessionName} <input value={title} maxLength={80} onChange={event => setTitle(event.target.value)} disabled={busy} /></label>
            <button className="primary-button" disabled={busy || !title.trim()}>{t.create}</button>
          </form>}
          {sessions?.sessions.length === 0 && !session && <p>{t.noSessions}</p>}
        </>}
        {session && selection && !目录不可读 && <>
          {提权说明 === session && 当前可运行 && !任务不可读 && <div role="status">
            <p>{权限说明}</p>
            <p>{提权界面.setup === "unknown" ? elevation.unknownHost + " " : ""}{elevation.remoteSetup}</p>
          </div>}
          {任务不可读 && <p role="status">{t.taskAccessDenied}</p>}
          {当前项目 && !任务不可读 && 任务读取状态 === "暂不可用" && <p role="status">{t.statusUnavailable}</p>}
          {操作可用 && 等待回执 && <p role="status">{t.states[等待回执.状态]}</p>}
          {操作可用 && tasks?.length === 0 && !等待回执 && <p>{t.noTasks}</p>}
          {!任务不可读 && tasks && <ul className="network-tasks">{tasks.map(item => {
            const state = item.turnStatus ?? item.state;
            return <li key={item.requestId}>
              <span>{t.states[state as keyof Labels["states"]] ?? t.states.outcomeUnknown}</span>
              {item.state === "queued" && 当前可运行 && <button className="quiet-button" type="button"
                disabled={busy || !操作可用}
                onClick={() => void act(() => 撤回任务(selection, session, item))}>{t.cancelQueued}</button>}
              {item.outputAvailable && <button className="quiet-button" type="button" disabled={busy || !当前可运行}
                onClick={() => void act(() => loadOutput(selection, session, item.requestId))}>{t.result}</button>}
            </li>;
          })}</ul>}
          {activityUnavailable && 当前可读取活动 && !任务不可读 && <p role="status">{isExecuting ? t.activityUnavailable : t.activityReplayUnavailable}</p>}
          {当前可读取活动 && !任务不可读 && timeline && timeline.范围 === 活动范围
            && <会话活动列表 活动={timeline} 文案={t} 执行文案={执行文案} Markdown文案={Markdown文案} />}
          {!任务不可读 && output && <>
            <Markdown内容 正文={output.text} 文案={Markdown文案} />
            {output.nextOffset !== null && <button type="button" className="quiet-button" disabled={busy || !当前可运行}
              onClick={() => void act(() => loadOutput(selection, session, output.requestId, output.nextOffset ?? 0))}>{t.more}</button>}
          </>}
        </>}
        {problem && <p role="alert">{t.errors[problem]}</p>}
      </会话工作区>
  </section>
  </>;
}
