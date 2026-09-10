import type { CodexThreadRecord, IncomingLarkMessage } from "../types.js";

export interface HumanTurnTrigger {
  threadId: string;
  turnId: string;
  openId: string;
  startedAt: number;
}

export interface TriggerIdentityRepository {
  getCodexThreadById(threadId: string): Promise<CodexThreadRecord | undefined> | CodexThreadRecord | undefined;
  getLatestHumanTurnTrigger(threadId: string, before: number, botOpenId?: string): Promise<HumanTurnTrigger | undefined> | HumanTurnTrigger | undefined;
  recordHumanTurnTrigger(trigger: HumanTurnTrigger): Promise<void> | void;
}

export function humanMessageOpenId(message: IncomingLarkMessage, botOpenId?: string): string | undefined {
  if (message.senderType !== "user" || !message.senderOpenId || message.senderOpenId === botOpenId || message.senderOpenId === "MISSING_BOT_OPENID") return undefined;
  return message.senderOpenId;
}

/** Each ancestor is viewed at the point its child was created, never at today's head. */
export async function inheritedHumanTrigger(
  repository: TriggerIdentityRepository, threadId: string, before: number, botOpenId?: string
): Promise<string> {
  const visited = new Set<string>();
  let current: string | undefined = threadId;
  let cutoff = before;
  while (current && !visited.has(current)) {
    visited.add(current);
    const trigger = await repository.getLatestHumanTurnTrigger(current, cutoff, botOpenId);
    if (trigger?.openId && trigger.openId !== botOpenId && trigger.openId !== "MISSING_BOT_OPENID") return trigger.openId;
    const thread: CodexThreadRecord | undefined = await repository.getCodexThreadById(current);
    if (!thread) break;
    cutoff = Math.min(cutoff, thread.createdAt);
    current = thread.parentCodexThreadId;
  }
  return "";
}
