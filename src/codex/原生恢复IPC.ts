import { randomUUID } from "node:crypto";
import { TwinnyError } from "../errors.js";
import type { CodexProtocolClient } from "./protocol.js";
import type { 原生桥接传输 } from "./原生桥接传输.js";

type 命令 = "goal/recoveryRequest" | "goal/recoveryBegin" | "goal/recoveryReady" | "goal/recoveryLeaseLost";
type 等待项 = { 命令: 命令; 完成: (value: unknown) => void; 拒绝: (error: Error) => void };
type 结束项 = { 完成: (value: boolean) => void; 拒绝: (error: Error) => void };
const 代码 = new Set([
  "GOAL_RECOVERY_LEASE_LOST", "CODEX_THREAD_GOAL_MISSING", "GOAL_RECOVERY_UNSUPPORTED",
  "CODEX_THREAD_GOAL_FAILED", "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN", "GOAL_RECOVERY_INVALID_SNAPSHOT",
  "GOAL_RECOVERY_UNAVAILABLE", "GOAL_RECOVERY_CLOSED"
]);

/** 仅关联 IPC 响应；调用方负责租约、恢复顺序、回调确认及显式取消。 */
export class 原生恢复IPC {
  readonly 操作 = randomUUID();
  private readonly 等待 = new Map<string, 等待项>();
  private 开始等待?: { 完成: () => void; 拒绝: (error: Error) => void };
  private 停止等待?: 结束项;
  private 已开始 = false;
  private 已确认 = false;
  private 已结束 = false;
  private 已关闭 = false;
  private 确认超时 = 0;
  private 确认定时器?: ReturnType<typeof setTimeout>;
  private readonly 关闭监听 = () => this.关闭();

  get 跟踪已确认(): boolean { return this.已确认; }

  constructor(private readonly 传输: 原生桥接传输, private readonly 协议: CodexProtocolClient, readonly 线程: string, private readonly 关闭回调?: () => void) {
    if (!线程) throw new Error("threadId is required");
    协议.on("close", this.关闭监听);
  }

  async 开始(requestTimeoutMs: number, completionTimeoutMs = 0): Promise<void> {
    if (this.已关闭 || this.已开始) throw new TwinnyError("Recovery IPC is unavailable", "GOAL_RECOVERY_UNAVAILABLE");
    if (!Number.isSafeInteger(requestTimeoutMs) || requestTimeoutMs <= 0 || requestTimeoutMs > 2_147_483_647 || !Number.isSafeInteger(completionTimeoutMs) || completionTimeoutMs < 0) {
      throw new Error("invalid recovery timeout");
    }
    this.已开始 = true;
    this.确认超时 = requestTimeoutMs;
    const 响应 = new Promise<void>((完成, 拒绝) => { this.开始等待 = { 完成, 拒绝 }; });
    this.开始确认计时();
    void this.发送({ type: "goal/start", action: { type: "recover" }, requestTimeoutMs, completionTimeoutMs });
    return 响应;
  }

  请求(method: string, params: Record<string, unknown>, requestTimeoutMs: number): Promise<unknown> {
    if (!method || !Number.isSafeInteger(requestTimeoutMs) || requestTimeoutMs <= 0) {
      return Promise.reject(new Error("invalid recovery request"));
    }
    return this.请求控制("goal/recoveryRequest", { method, params, requestTimeoutMs });
  }

  开始激活(): Promise<unknown> { return this.请求控制("goal/recoveryBegin", {}); }
  就绪(): Promise<unknown> { return this.请求控制("goal/recoveryReady", {}); }
  失权(): Promise<unknown> { return this.请求控制("goal/recoveryLeaseLost", {}); }

  停止(): Promise<boolean> {
    if (this.已关闭 || !this.已确认 || this.已结束 || this.停止等待) return Promise.reject(new TwinnyError("Recovery IPC is unavailable", "GOAL_RECOVERY_UNAVAILABLE"));
    this.已结束 = true;
    const 响应 = new Promise<boolean>((完成, 拒绝) => { this.停止等待 = { 完成, 拒绝 }; });
    this.开始确认计时();
    void this.发送({ type: "goal/stop" });
    return 响应;
  }

  /** 在与普通通知同序的协议分发中调用；返回 true 表示已处理。 */
  处理事件(value: unknown): boolean {
    if (!对象(value) || value.operationId !== this.操作 || value.threadId !== this.线程) return false;
    if (value.type === "goal/started" && this.开始等待) {
      this.结束确认计时();
      const 等待 = this.开始等待; this.开始等待 = undefined; this.已确认 = true; 等待.完成(); return true;
    }
    if (value.type === "goal/rejected") {
      const 等待 = this.开始等待 ?? this.停止等待;
      if (!等待) return false;
      this.结束确认计时();
      const 结果未知 = value.outcomeUnknown === true || this.停止等待 !== undefined;
      this.开始等待 = undefined; this.停止等待 = undefined; this.已结束 = true;
      等待.拒绝(new TwinnyError("Recovery tracking was rejected", 结果未知 ? "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" : "GOAL_RECOVERY_UNAVAILABLE"));
      return true;
    }
    if (value.type === "goal/stopped" && this.停止等待 && typeof value.tracked === "boolean") {
      this.结束确认计时();
      const 等待 = this.停止等待; this.停止等待 = undefined; 等待.完成(value.tracked); return true;
    }
    if (value.type !== "goal/recoveryResponse" || typeof value.requestId !== "string") return false;
    const 项 = this.等待.get(value.requestId);
    if (!项) return false;
    this.等待.delete(value.requestId);
    if (value.command !== 项.命令 || (Object.hasOwn(value, "result") === Object.hasOwn(value, "error"))) {
      项.拒绝(new TwinnyError("Invalid recovery response", "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"));
    } else if (Object.hasOwn(value, "error")) {
      const code = 对象(value.error) && typeof value.error.code === "string" && 代码.has(value.error.code)
        ? value.error.code : "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN";
      项.拒绝(new TwinnyError("Recovery request failed", code));
    } else 项.完成(value.result);
    return true;
  }

  /** 主动关闭协议时也必须调用；不会向上游发送停止命令。 */
  关闭(): void {
    if (this.已关闭) return;
    this.已关闭 = true;
    this.结束确认计时();
    this.协议.off("close", this.关闭监听);
    const 错误 = new TwinnyError("Recovery connection closed; outcome may be unknown", "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN");
    this.开始等待?.拒绝(错误); this.开始等待 = undefined;
    this.停止等待?.拒绝(错误); this.停止等待 = undefined;
    for (const 项 of this.等待.values()) 项.拒绝(错误);
    this.等待.clear();
    this.关闭回调?.();
  }

  private 请求控制(命令: 命令, 参数: Record<string, unknown>): Promise<unknown> {
    // Reserve one slot for explicit lease-loss notification while requests are outstanding.
    if (this.已关闭 || !this.已确认 || this.已结束 || this.等待.size >= (命令 === "goal/recoveryLeaseLost" ? 64 : 63)) {
      return Promise.reject(new TwinnyError("Recovery IPC is unavailable", "GOAL_RECOVERY_UNAVAILABLE"));
    }
    const requestId = randomUUID();
    if (命令 === "goal/recoveryLeaseLost") this.已结束 = true;
    const 响应 = new Promise<unknown>((完成, 拒绝) => { this.等待.set(requestId, { 命令, 完成, 拒绝 }); });
    void this.发送({ type: 命令, requestId, ...参数 });
    return 响应;
  }

  private async 发送(消息: Record<string, unknown>): Promise<void> {
    try { await this.传输.发送控制({ ...消息, operationId: this.操作, threadId: this.线程 }); }
    catch { this.关闭(); }
  }

  private 开始确认计时(): void {
    this.确认定时器 = setTimeout(() => this.关闭(), this.确认超时);
  }

  private 结束确认计时(): void {
    if (this.确认定时器 !== undefined) clearTimeout(this.确认定时器);
    this.确认定时器 = undefined;
  }
}

function 对象(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}
