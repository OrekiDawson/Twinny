import type { PlanProgress } from "./SessionPlan";

export type LiveApproval = { request_id: string | number; kind: "command" | "files"; details: string | null; cwd: string | null; can_accept: boolean; can_decline: boolean; can_cancel: boolean };
export type SubagentEvent = { id: string; spawn: boolean; name: string | null; task: string | null; status: string | null; progress: string | null };
export type LiveEvent = { thread_id: string; turn_id: string; kind: string; item_id: string | null; text: string | null; approval?: LiveApproval; plan?: PlanProgress; subagents?: SubagentEvent[] };
export type LiveState = { status: string; items: Record<string, string> };

export type 远端任务 = { requestId: string; state: string; turnId: string | null; turnStatus: string | null; outputAvailable: boolean };
export type 远端任务页 = { sessionId: string; tasks: 远端任务[]; nextCursor: string | null };
type 远端任务记录 = { 已结束页: Map<string | null, 远端任务页>; 任务: 远端任务[] };
const 远端任务终态 = new Set(["completed", "runtimeUnsupported", "commandSandboxUnavailable", "rejected"]);
const 远端任务最多页数 = 32; // 宿主最多保存 256 条回执，每页最多八条。

export async function 读取远端任务记录(
  上次: 远端任务记录 | null,
  读页: (游标: string | null) => Promise<远端任务页>,
  仍在观察: () => boolean,
): Promise<远端任务记录 | null> {
  const 已结束页: 远端任务记录["已结束页"] = new Map();
  const 任务: 远端任务[] = [];
  const 已请求游标 = new Set<string | null>();
  let 游标: string | null = null;
  while (仍在观察()) {
    if (已请求游标.size >= 远端任务最多页数 || 已请求游标.has(游标)) throw "unexpected";
    已请求游标.add(游标);
    const 页: 远端任务页 = 上次?.已结束页.get(游标) ?? await 读页(游标);
    if (!仍在观察()) return null;
    任务.push(...页.tasks);
    if (!页.nextCursor) return { 已结束页, 任务 };
    if (页.tasks.every(回执 => 远端任务终态.has(回执.state))) {
      已结束页.set(游标, 页);
    }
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
