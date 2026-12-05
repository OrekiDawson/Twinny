import { randomUUID } from "node:crypto";
import { TwinnyError } from "../errors.js";
import type { CodexTurnResult } from "../types.js";
import type { GoalRunOptions, ThreadGoal } from "./goal.js";
import { extractTotalTokens, handleTurnServerRequest, parseCodexErrorNotification } from "./turn.js";
import type { CodexProtocolClient, CodexRequestMessage } from "./protocol.js";
import type { 原生桥接传输 } from "./原生桥接传输.js";

type 运行 = {
  options: GoalRunOptions;
  串行: Promise<void>;
  完成: (result: CodexTurnResult) => void;
  拒绝: (error: Error) => void;
};

/** 只负责传递事件和执行回调；目标状态与终态由 Rust 确定。 */
export class 原生目标调用 {
  private readonly 运行中 = new Map<string, 运行>();

  constructor(private readonly 传输: 原生桥接传输, private readonly 协议: CodexProtocolClient) {
    协议.on("serverRequest", (请求) => this.处理审批(请求));
    协议.on("notification", (通知) => {
      if (通知.method !== "thread/tokenUsage/updated" || !对象(通知.params) || typeof 通知.params.threadId !== "string") return;
      const 参数 = 通知.params;
      const 项 = [...this.运行中.values()].find((运行) => 运行.options.threadId === 参数.threadId);
      const 总量 = extractTotalTokens(参数);
      if (!项 || 总量 === undefined) return;
      const 操作 = [...this.运行中].find(([, 运行]) => 运行 === 项)?.[0];
      if (!操作) return;
      项.串行 = 项.串行.then(async () => { await 项.options.onTokenUsage?.({ threadId: 项.options.threadId, turnId: typeof 参数.turnId === "string" ? 参数.turnId : undefined, totalTokens: 总量, raw: 参数 }); })
        .catch((错误: unknown) => this.失败(操作, 错误 instanceof Error ? 错误 : new Error("token callback failed")));
    });
    协议.on("close", () => this.关闭());
  }

  async 运行目标(options: GoalRunOptions, requestTimeoutMs = 120_000): Promise<CodexTurnResult> {
    if ([...this.运行中.values()].some((运行) => 运行.options.threadId === options.threadId)) {
      throw new TwinnyError("This thread already has a tracked Goal", "CODEX_THREAD_GOAL_BUSY");
    }
    const operationId = randomUUID();
    let 完成!: (result: CodexTurnResult) => void;
    let 拒绝!: (error: Error) => void;
    const 结果 = new Promise<CodexTurnResult>((resolve, reject) => { 完成 = resolve; 拒绝 = reject; });
    this.运行中.set(operationId, { options, 串行: Promise.resolve(), 完成, 拒绝 });
    try {
      await this.传输.发送控制({
        type: "goal/start", operationId, threadId: options.threadId,
        action: options.objective === undefined ? { type: "get" } : { type: "set", objective: options.objective },
        requestTimeoutMs, completionTimeoutMs: 0
      });
    } catch (错误) {
      this.运行中.delete(operationId);
      throw 错误;
    }
    return 结果;
  }

  处理事件(值: unknown): void {
    if (!对象(值) || typeof 值.type !== "string" || typeof 值.operationId !== "string") return;
    const 项 = this.运行中.get(值.operationId);
    if (!项 || 值.threadId !== 项.options.threadId) return;
    if (值.type === "goal/rejected") return this.失败(值.operationId, new TwinnyError("Codex Goal tracking was rejected", "CODEX_THREAD_GOAL_FAILED"));
    if (值.type !== "goal/event" || !对象(值.event) || typeof 值.event.type !== "string") return;
    const 事件 = 值.event;
    const 操作 = 值.operationId;
    const 回调 = async (): Promise<void> => {
      if (this.运行中.get(操作) !== 项) return;
      switch (事件.type) {
        case "turnStarted":
          if (typeof 事件.turnId !== "string") throw new Error("invalid turn event");
          await 项.options.onTurnStarted?.(事件.turnId);
          break;
        case "changed":
          if (事件.cleared === true) await 项.options.onGoalCleared?.();
          else if (对象(事件.goal) && (事件.source === "snapshot" || 事件.source === "notification")) {
            await 项.options.onGoalUpdated?.(事件.goal as unknown as ThreadGoal, typeof 事件.turnId === "string" ? 事件.turnId : null, 事件.source);
          } else throw new Error("invalid goal event");
          break;
        case "message":
          if (typeof 事件.itemId !== "string" || typeof 事件.text !== "string") throw new Error("invalid message event");
          await 项.options.onAgentMessage?.({ id: 事件.itemId, text: 事件.text, phase: 事件.phase === "commentary" || 事件.phase === "final_answer" ? 事件.phase : null });
          break;
        case "upstreamError": {
          const 错误 = parseCodexErrorNotification(事件.params);
          await 项.options.onCodexError?.(错误);
          throw new TwinnyError(错误.message, "CODEX_THREAD_GOAL_FAILED", 事件.params);
        }
        case "retryableError":
          await 项.options.onCodexError?.(parseCodexErrorNotification(事件.params));
          break;
        case "failure":
          throw new TwinnyError("Codex Goal tracking failed", "CODEX_THREAD_GOAL_FAILED");
        case "result":
          if (!对象(事件.result) || 事件.result.threadId !== 项.options.threadId ||
              !["completed", "failed", "interrupted"].includes(String(事件.result.status)) || typeof 事件.result.text !== "string") {
            throw new Error("invalid goal result");
          }
          this.运行中.delete(操作);
          项.完成(事件.result as unknown as CodexTurnResult);
          break;
      }
    };
    项.串行 = 项.串行.then(回调).catch((错误: unknown) => this.失败(操作, 错误 instanceof Error ? 错误 : new Error("goal callback failed")));
  }

  private 处理审批(请求: CodexRequestMessage): void {
    if (!对象(请求.params) || typeof 请求.params.threadId !== "string") return;
    const 项 = [...this.运行中.values()].find((运行) => 运行.options.threadId === (请求.params as Record<string, unknown>).threadId);
    if (!项) return;
    handleTurnServerRequest(this.协议, { ...项.options, mode: "default" }, 请求);
  }

  private 失败(操作: string, 错误: Error): void {
    const 项 = this.运行中.get(操作);
    if (!项) return;
    this.运行中.delete(操作);
    项.拒绝(错误);
    void this.传输.发送控制({ type: "goal/stop", operationId: 操作, threadId: 项.options.threadId }).catch(() => undefined);
  }

  private 关闭(): void {
    for (const 操作 of this.运行中.keys()) this.失败(操作, new TwinnyError("Codex bridge closed", "CODEX_PROTOCOL_CLOSED"));
  }
}

function 对象(值: unknown): 值 is Record<string, unknown> {
  return typeof 值 === "object" && 值 !== null && !Array.isArray(值);
}
