import type { PlanProgress } from "./SessionPlan";

export type LiveApproval = { request_id: string | number; kind: "command" | "files"; details: string | null; cwd: string | null; can_accept: boolean; can_decline: boolean; can_cancel: boolean };
export type SubagentEvent = { id: string; spawn: boolean; name: string | null; task: string | null; status: string | null; progress: string | null };
export type LiveEvent = { thread_id: string; turn_id: string; kind: string; item_id: string | null; text: string | null; approval?: LiveApproval; plan?: PlanProgress; subagents?: SubagentEvent[] };
export type LiveState = { status: string; items: Record<string, string> };

export type 远端任务 = { requestId: string; state: string; turnId: string | null; turnStatus: string | null; outputAvailable: boolean };
export type 远端任务页 = { sessionId: string; tasks: 远端任务[]; nextCursor: string | null };
export type 远端任务操作 = "run" | "steer" | "queue";
type 远端任务记录 = { 页: Map<string | null, 远端任务页>; 上次历史游标: string | null | undefined; 任务: 远端任务[] };
const 远端任务终态 = new Set(["completed", "cancelled", "runtimeUnsupported", "commandSandboxUnavailable", "rejected"]);
const 远端任务最多页数 = 32; // 宿主最多保存 256 条回执，每页最多八条。

export function 远端任务进行中(任务: 远端任务) {
  return 任务.state === "accepted" || 任务.state === "running";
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
    const 页: 远端任务页 = 上次页?.nextCursor && !上次页.tasks.some(远端任务待更新) && 游标 !== 历史游标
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
  if (event.kind === "delta" && event.item_id && event.text !== null) return { ...previous, items: { ...previous.items, [event.item_id]: (previous.items[event.item_id] || "") + event.text } };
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
