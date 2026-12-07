import type {
  CodexAgentMessage,
  CodexErrorNotification,
  CodexRequestUserInputRequest,
  CodexThreadTokenUsageUpdate
} from "../types.js";
import type {
  CodexDynamicToolCallResponse,
  CodexRequestUserInputResponder,
  CodexSandboxPolicy,
  CodexSetThreadNameToolRequest,
  CodexTwinnyDynamicToolRequest
} from "./turn.js";
import type { ThreadRuntimeOptions } from "./thread.js";

export type ThreadGoalStatus = "active" | "paused" | "blocked" | "usageLimited" | "budgetLimited" | "complete";
export type CodexGoalUpdateSource = "snapshot" | "notification";

export interface ThreadGoal {
  threadId: string;
  objective: string;
  status: ThreadGoalStatus;
  tokenBudget: number | null;
  tokensUsed: number;
  timeUsedSeconds: number;
  createdAt: number;
  updatedAt: number;
}

export interface GoalRunOptions {
  threadId: string;
  triggerOpenId?: string;
  cwd: string;
  model?: string;
  effort?: string | null;
  modelProvider?: string;
  sandbox?: ThreadRuntimeOptions["sandbox"];
  sandboxPolicy?: CodexSandboxPolicy;
  objective?: string;
  onTurnStarted?: (turnId: string) => Promise<void> | void;
  onAgentMessage?: (message: CodexAgentMessage) => Promise<void> | void;
  onCodexError?: (error: CodexErrorNotification) => Promise<void> | void;
  onTokenUsage?: (usage: CodexThreadTokenUsageUpdate) => Promise<void> | void;
  onGoalUpdated?: (
    goal: ThreadGoal,
    turnId: string | null,
    source?: CodexGoalUpdateSource
  ) => Promise<void> | void;
  onGoalCleared?: () => Promise<void> | void;
  onRequestUserInput?: (
    request: CodexRequestUserInputRequest,
    responder: CodexRequestUserInputResponder
  ) => Promise<void> | void;
  onSetThreadName?: (
    request: CodexSetThreadNameToolRequest
  ) => Promise<CodexDynamicToolCallResponse> | CodexDynamicToolCallResponse;
  onDynamicToolCall?: (
    request: CodexTwinnyDynamicToolRequest
  ) => Promise<CodexDynamicToolCallResponse> | CodexDynamicToolCallResponse;
}

export interface GoalResumeOptions extends GoalRunOptions, ThreadRuntimeOptions {
  objective?: undefined;
}

export function isThreadGoal(value: unknown): value is ThreadGoal {
  return isRecord(value) &&
    typeof value.threadId === "string" &&
    typeof value.objective === "string" &&
    isThreadGoalStatus(value.status);
}

function isThreadGoalStatus(value: unknown): value is ThreadGoalStatus {
  return value === "active" ||
    value === "paused" ||
    value === "blocked" ||
    value === "usageLimited" ||
    value === "budgetLimited" ||
    value === "complete";
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}
