import type { PlanProgress } from "./SessionPlan";

export type LiveApproval = { request_id: string | number; kind: "command" | "files"; details: string | null; cwd: string | null; can_accept: boolean; can_decline: boolean; can_cancel: boolean };
export type SubagentEvent = { id: string; spawn: boolean; name: string | null; task: string | null; status: string | null; progress: string | null };
export type 执行活动 = {
  kind: "command" | "files" | "tool" | "diff" | "search" | "webPage";
  status: "running" | "completed" | "failed" | "declined" | "unknown";
  label: string | null; output: string | null; exitCode: number | null;
  summary?: string;
  operation?: "read" | "searchCode" | "listFiles" | "test";
  files: { path: string; diff: string | null }[];
  sources?: { url: string; title: string }[];
  truncated: boolean;
};
export type LiveEvent = { thread_id: string; turn_id: string; kind: string; item_id: string | null; text: string | null; approval?: LiveApproval; plan?: PlanProgress; subagents?: SubagentEvent[]; activity?: 执行活动 };
export type LiveState = { status: string; items: Record<string, string | 执行活动> };

export function 合并子Agent状态(
  之前: ReadonlyMap<string, SubagentEvent>, 事件: readonly SubagentEvent[],
): ReadonlyMap<string, SubagentEvent> {
  let 更新: Map<string, SubagentEvent> | undefined;
  for (const 本次 of 事件) {
    const 已有 = (更新 ?? 之前).get(本次.id);
    if (!已有 && !本次.spawn) continue;
    const 最新 = {
      ...本次,
      name: 本次.name ?? 已有?.name ?? null,
      task: 本次.task ?? 已有?.task ?? null,
      status: 本次.status ?? 已有?.status ?? null,
      progress: 本次.progress ?? 已有?.progress ?? null,
    };
    if (已有 && 已有.name === 最新.name && 已有.task === 最新.task
      && 已有.status === 最新.status && 已有.progress === 最新.progress) continue;
    更新 ??= new Map(之前);
    更新.set(本次.id, 最新);
  }
  return 更新 ?? 之前;
}

export type 远端任务 = { requestId: string; state: string; turnId: string | null; turnStatus: string | null; outputAvailable: boolean };
export type 远端任务页 = { sessionId: string; tasks: 远端任务[]; nextCursor: string | null };
export type 远端任务操作 = "run" | "steer" | "queue";
export type 远端任务权限公告 = {
  plannedExecutionPermission?: string | null;
  executionPermission?: string | null;
};

export function 远端工作区权限(公告: 远端任务权限公告 | undefined, 活动: 远端任务 | undefined) {
  const 预设 = 公告?.plannedExecutionPermission;
  // 新版宿主在校验沙箱并收到启动回执后，才登记活动轮次。
  if (预设 === "workspaceWrite" && 活动?.state === "running" && 活动.turnId) return "confirmed";
  const 配置 = 预设 === undefined ? 公告?.executionPermission : 预设;
  return 配置 === "workspaceWrite" ? "planned" : "unknown";
}

type 远端活动类型 = "messageDelta" | "messageFinal" | "commandStarted" | "commandFinished"
  | "fileChangeStarted" | "fileChangeFinished" | "toolStarted" | "toolFinished" | "diff";
export type 远端活动页 = {
  events: { cursor: number; text: string; kind: 远端活动类型; itemId: string | null; truncated: boolean; exitCode?: number;
    operation?: 执行活动["operation"]; status?: "completed" | "failed" | "declined" }[];
  nextCursor: number; hasMore: boolean; lost: boolean;
};
export type 远端活动记录 = {
  范围: string; 游标: number; 缺失: boolean; 条目: Map<string, 远端活动页["events"][number]>;
  待衔接: Set<string>;
};

export function 远端执行活动(事件: 远端活动页["events"][number]): 执行活动 | undefined {
  if (事件.kind === "messageDelta" || 事件.kind === "messageFinal") return undefined;
  const kind = 事件.kind === "diff" ? "diff" : 事件.kind.startsWith("command") ? "command"
    : 事件.kind.startsWith("fileChange") ? "files" : "tool";
  const exitCode = 事件.exitCode ?? null;
  const status = 事件.kind.endsWith("Started") ? "running"
    : 事件.status === "declined" ? "declined"
    : 事件.status === "failed" || (exitCode !== null && exitCode !== 0) ? "failed"
    : 事件.status === "completed" || exitCode === 0 ? "completed" : "unknown";
  return { kind, status, summary: kind === "diff" ? undefined : 事件.text || undefined,
    operation: 事件.operation, label: null, output: kind === "diff" ? 事件.text : null,
    files: [], exitCode, truncated: 事件.truncated };
}

export function 合并远端活动(上次: 远端活动记录, 页: 远端活动页): 远端活动记录 {
  const 条目 = new Map(上次.条目);
  const 缺失条目 = new Set(页.lost ? 条目.keys() : 上次.待衔接);
  for (const 事件 of 页.events) {
    if (事件.cursor <= 上次.游标) continue;
    const 键 = 事件.kind === "diff" ? "diff" : `item:${事件.itemId ?? 事件.cursor}`;
    const 原条目 = 条目.get(键);
    const 追加 = 事件.kind === "messageDelta" && 原条目?.kind === "messageDelta";
    const 保留原文 = 事件.kind === "messageFinal" && 事件.truncated && 原条目?.kind === "messageDelta";
    const 缺口 = 缺失条目.delete(键);
    const 文字 = 保留原文 ? 原条目.text
      : 追加 ? 原条目.text + (缺口 ? "\n…\n" : "") + 事件.text : 事件.text;
    条目.set(键, { ...事件, text: 文字.slice(-32000),
      truncated: 事件.truncated || 文字.length > 32000 || (追加 && (原条目.truncated || 缺口)) });
    if (条目.size > 200) {
      const 首项 = 条目.keys().next();
      if (!首项.done) {
        条目.delete(首项.value);
        缺失条目.delete(首项.value);
      }
    }
  }
  return { ...上次, 条目, 待衔接: 缺失条目, 游标: Math.max(上次.游标, 页.nextCursor), 缺失: 上次.缺失 || 页.lost };
}
type 远端会话页<会话> = { project: string; sessions: 会话[]; nextCursor: string | null };

export function 合并远端会话页<会话 extends { id: string }>(
  已读: 远端会话页<会话> | null, 本页: 远端会话页<会话>, 游标: string | null,
): 远端会话页<会话> {
  if (!已读 || 已读.project !== 本页.project) return 本页;
  const 下页边界 = 本页.nextCursor;
  const 保留 = 已读.sessions.filter(条目 =>
    (游标 !== null && 条目.id <= 游标) || (下页边界 !== null && 条目.id > 下页边界));
  const 已加载的末尾 = 已读.nextCursor;
  const 合并后游标 = 下页边界 && 已加载的末尾 && 下页边界 < 已加载的末尾
    ? 已加载的末尾 : 下页边界;
  const 合并 = new Map([...保留, ...本页.sessions].map(条目 => [条目.id, 条目]));
  // 服务端按规范会话 ID 分页；未复核的历史保留到对应区间刷新。
  return { ...本页, nextCursor: 合并后游标, sessions: [...合并.values()].sort((甲, 乙) =>
    甲.id === 乙.id ? 0 : 甲.id < 乙.id ? -1 : 1) };
}

type 远端任务记录 = { 页: Map<string | null, 远端任务页>; 上次历史游标: string | null | undefined; 任务: 远端任务[] };
const 远端任务终态 = new Set(["completed", "cancelled", "runtimeUnsupported", "commandSandboxUnavailable", "rejected"]);
const 远端任务最多页数 = 32; // 宿主最多保存 256 条回执，每页最多八条。

export function 远端任务进行中(任务: 远端任务) {
  return 任务.state === "accepted" || 任务.state === "running";
}

export function 远端访问被拒绝(错误: unknown) {
  return 错误 === "accessDenied" || 错误 === "device_not_paired";
}

function 远端任务待更新(任务: 远端任务) {
  return 远端任务进行中(任务) || 任务.state === "queued";
}

export function 远端任务重试键(目标: string[], 操作: 远端任务操作, 文本: string, 轮次: string | null) {
  return JSON.stringify(操作 === "steer" ? [目标, 文本, 轮次] : [目标, 文本]);
}

export async function 读取远端任务记录(
  上次: 远端任务记录 | null,
  读页: (游标: string | null) => Promise<远端任务页>,
  仍在观察: () => boolean,
): Promise<远端任务记录 | null> {
  const 历史游标失效 = Symbol();
  const 取页 = async (游标: string | null, 已重试: boolean) => {
    try {
      return await 读页(游标);
    } catch (故障) {
      if (游标 !== null && 故障 === "accessDenied") {
        throw 已重试 ? "runtimeUnavailable" : 历史游标失效;
      }
      throw 故障;
    }
  };
  try {
    return await 扫描任务页(上次, 游标 => 取页(游标, false), 仍在观察);
  } catch (故障) {
    if (故障 !== 历史游标失效) throw 故障;
    return 扫描任务页(null, 游标 => 取页(游标, true), 仍在观察);
  }
}

async function 扫描任务页(
  上次: 远端任务记录 | null,
  读页: (游标: string | null) => Promise<远端任务页>,
  仍在观察: () => boolean,
): Promise<远端任务记录 | null> {
  const 页缓存: 远端任务记录["页"] = new Map();
  const 任务: 远端任务[] = [];
  const 上次页列表 = [...(上次?.页 ?? [])];
  const 历史锚点 = 上次页列表.findIndex(([页游标]) => 页游标 === 上次?.上次历史游标);
  const 轮询顺序 = [...上次页列表.slice(历史锚点 + 1), ...上次页列表.slice(0, 历史锚点 + 1)];
  const 历史游标 = 轮询顺序.find(([, 页]) => 页.nextCursor && !页.tasks.some(远端任务待更新)
    && 页.tasks.some(回执 => !远端任务终态.has(回执.state)))?.[0];
  let 游标: string | null = null;
  while (仍在观察()) {
    if (页缓存.size >= 远端任务最多页数 || 页缓存.has(游标)) throw "unexpected";
    const 上次页 = 上次?.页.get(游标);
    const 页: 远端任务页 = 游标 !== null && 上次页?.nextCursor && !上次页.tasks.some(远端任务待更新) && 游标 !== 历史游标
      ? 上次页 : await 读页(游标);
    if (!仍在观察()) return null;
    页缓存.set(游标, 页);
    任务.push(...页.tasks);
    if (!页.nextCursor) return { 页: 页缓存, 上次历史游标: 历史游标, 任务 };
    游标 = 页.nextCursor;
  }
  return null;
}

export function updateLive(previous: LiveState, event: LiveEvent, labels: { running: string; approval: string; completed: string; failed: string; interrupted: string }): LiveState {
  if (event.kind === "delta" && event.item_id && event.text !== null) {
    const 原文 = Object.hasOwn(previous.items, event.item_id) ? previous.items[event.item_id] : undefined;
    return { ...previous, items: { ...previous.items, [event.item_id]: (typeof 原文 === "string" ? 原文 : "") + event.text } };
  }
  if (event.kind === "activity" && event.activity) {
    const 键 = event.activity.kind === "diff" ? "activity:diff" : "activity:item:" + event.item_id;
    const 已有 = previous.items[键];
    if (event.activity.kind === "diff" && event.activity.output === null) {
      if (!已有) return previous;
      const 条目 = { ...previous.items };
      delete 条目[键];
      return { ...previous, items: 条目 };
    }
    if (已有 && typeof 已有 !== "string" && 已有.status !== "running" && event.activity.status === "running") return previous;
    const 活动 = event.activity.kind === "command" && event.activity.output === null && 已有 && typeof 已有 !== "string"
      ? { ...event.activity, output: 已有.output, truncated: event.activity.truncated || 已有.truncated }
      : event.activity;
    return { ...previous, items: { ...previous.items, [键]: 活动 } };
  }
  if (event.kind === "command_output" && event.item_id && event.text) {
    const 键 = "activity:item:" + event.item_id;
    const 活动 = previous.items[键];
    if (!活动 || typeof 活动 === "string" || 活动.kind !== "command" || 活动.status !== "running") return previous;
    const 全部 = (活动.output ?? "") + event.text;
    const 上限 = 16 * 1024;
    let 起点 = Math.max(全部.length - 上限, 0);
    if (起点 && /[\uDC00-\uDFFF]/.test(全部[起点])) 起点 += 1;
    return { ...previous, items: { ...previous.items, [键]: {
      ...活动, output: 全部.slice(起点), truncated: 活动.truncated || 起点 > 0,
    } } };
  }
  if (event.kind === "running") return { ...previous, status: labels.running };
  if (event.kind === "retry_wait" && previous.status !== labels.approval) return { ...previous, status: "providerRetryWaiting" };
  if (event.kind === "approval") return { ...previous, status: labels.approval };
  if (event.kind === "approval_resolved") return { ...previous, status: labels.running };
  if (event.kind === "terminal") {
    const status = event.text === "completed" ? labels.completed : event.text === "failed" ? labels.failed : event.text === "interrupted" ? labels.interrupted : previous.status;
    return { ...previous, status };
  }
  return previous;
}
