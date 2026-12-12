import { randomUUID } from "node:crypto";
import { TwinnyError } from "../errors.js";
import type { CodexTurnResult } from "../types.js";
import { isThreadGoal, type GoalRunOptions, type ThreadGoal } from "./原生目标协议.js";
import { buildTurnInterruptParams, buildTurnSteerParams, extractTotalTokens, handleTurnServerRequest, parseCodexErrorNotification, type TurnInterruptOptions, type TurnSteerOptions } from "./turn.js";
import type { CodexProtocolClient, CodexRequestMessage } from "./protocol.js";
import type { 原生桥接传输 } from "./原生桥接传输.js";

type 运行 = {
  options: GoalRunOptions;
  串行: Promise<void>;
  完成: (result: CodexTurnResult) => void;
  拒绝: (error: Error) => void;
  积压字节: number;
  已收到结果: boolean;
  要求登记?: boolean;
  登记定时器?: ReturnType<typeof setTimeout>;
  代次?: string;
  准备?: { resolve: (generation: string) => void; reject: (error: Error) => void };
  停止延后?: boolean;
};

const 回调积压上限 = 8 * 1024 * 1024;

type 轮次等待 = {
  操作: string; 线程: string; 代次: string; 轮次: string; 方法: string;
  定时器: ReturnType<typeof setTimeout>;
  完成: () => void; 拒绝: (error: Error) => void;
  结算: Promise<void>; 通知结算: () => void;
};

type 暂停等待 = {
  操作: string; 线程: string; 代次: string;
  种类: "pause" | "update" | "clear";
  目标?: string;
  定时器: ReturnType<typeof setTimeout>;
  完成: (goal: ThreadGoal | null) => void; 拒绝: (error: Error) => void;
  结算: Promise<void>; 通知结算: () => void;
};

type 读取等待 = {
  线程: string;
  定时器: ReturnType<typeof setTimeout>;
  完成: (goal: ThreadGoal | null) => void;
  拒绝: (error: Error) => void;
};

export interface 原生目标准备 {
  resumeParams: Record<string, unknown>;
  settingsParams: Record<string, unknown>;
  model: string;
  modelProvider: string;
  reasoningEffort: string | null;
  reuseLoaded?: boolean;
}

export type 桥接清理状态 =
  | { status: "unknown"; code: "PROCESS_CLEANUP_UNKNOWN" }
  | { status: "failed"; code: "PROCESS_CLEANUP_FAILED" };

/** 只负责传递事件和执行回调；目标状态与终态由 Rust 确定。 */
export class 原生目标调用 {
  private readonly 运行中 = new Map<string, 运行>();
  private readonly 准备中 = new Set<string>();
  private readonly 不确定线程 = new Set<string>();
  private readonly 轮次等待 = new Map<string, 轮次等待>();
  private readonly 暂停等待 = new Map<string, 暂停等待>();
  private readonly 读取等待 = new Map<string, 读取等待>();
  private 清理状态?: 桥接清理状态;

  constructor(private readonly 传输: 原生桥接传输, private readonly 协议: CodexProtocolClient, private readonly 短轮次诊断?: (threadId: string, report: unknown) => void) {
    协议.on("serverRequest", (请求) => this.处理审批(请求));
    协议.on("notification", (通知) => {
      if (通知.method !== "thread/tokenUsage/updated" || !对象(通知.params) || typeof 通知.params.threadId !== "string") return;
      const 参数 = 通知.params;
      const 项 = [...this.运行中.values()].find((运行) => 运行.options.threadId === 参数.threadId);
      const 总量 = extractTotalTokens(参数);
      if (!项 || 项.已收到结果 || 总量 === undefined) return;
      const 操作 = [...this.运行中].find(([, 运行]) => 运行 === 项)?.[0];
      if (!操作) return;
      this.排队(操作, 项, 参数, async () => {
        await 项.options.onTokenUsage?.({ threadId: 项.options.threadId, turnId: typeof 参数.turnId === "string" ? 参数.turnId : undefined, totalTokens: 总量, raw: 参数 });
      });
    });
    协议.on("close", () => this.关闭());
  }

  是否跟踪(线程: string): boolean {
    return this.不确定线程.has(线程) || this.准备中.has(线程)
      || [...this.运行中.values()].some((项) => 项.options.threadId === 线程)
      || [...this.轮次等待.values()].some((项) => 项.线程 === 线程);
  }

  确认可运行(线程: string): void {
    if (this.不确定线程.has(线程)) {
      throw new TwinnyError("Goal preparation outcome is unknown", "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN");
    }
    if (this.是否跟踪(线程) || [...this.读取等待.values()].some((项) => 项.线程 === 线程)) {
      throw new TwinnyError("This thread already has a tracked Goal", "CODEX_THREAD_GOAL_BUSY");
    }
  }

  引导轮次(选项: TurnSteerOptions, 超时 = 120_000): Promise<void> {
    return this.发送轮次请求(选项.threadId, 选项.turnId, "turn/steer", buildTurnSteerParams(选项), 超时);
  }

  中断轮次(选项: TurnInterruptOptions, 超时 = 120_000): Promise<void> {
    return this.发送轮次请求(选项.threadId, 选项.turnId, "turn/interrupt", buildTurnInterruptParams(选项), 超时);
  }

  读取目标(线程: string, 超时 = 120_000): Promise<ThreadGoal | null> {
    if (this.不确定线程.has(线程)) return Promise.reject(new TwinnyError("Goal outcome is unknown", "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"));
    if (!线程 || !Number.isSafeInteger(超时) || 超时 <= 0 || 超时 > 600_000 ||
        this.读取等待.size >= 64 || [...this.读取等待.values()].some((项) => 项.线程 === 线程)) {
      return Promise.reject(new TwinnyError("Goal read is unavailable", "GOAL_RECOVERY_UNAVAILABLE"));
    }
    const requestId = randomUUID();
    return new Promise((完成, 拒绝) => {
      const 定时器 = setTimeout(() => this.结束读取(requestId, true), 超时);
      this.读取等待.set(requestId, { 线程, 定时器, 完成, 拒绝 });
      void this.传输.发送控制({ type: "goal/read", requestId, threadId: 线程, requestTimeoutMs: 超时 })
        .catch(() => this.结束读取(requestId, true));
    });
  }

  private 结束读取(requestId: string, 未知: boolean, goal?: ThreadGoal | null, 错误代码?: string): void {
    const 项 = this.读取等待.get(requestId);
    if (!项) return;
    this.读取等待.delete(requestId);
    clearTimeout(项.定时器);
    if (未知) {
      this.不确定线程.add(项.线程);
      项.拒绝(new TwinnyError("Goal read outcome is unknown", "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"));
    } else if (错误代码) 项.拒绝(new TwinnyError("Goal read failed", 错误代码));
    else 项.完成(goal ?? null);
  }

  暂停目标(线程: string, 超时 = 120_000): Promise<ThreadGoal | null> {
    return this.发送目标命令(线程, "pause", 超时);
  }

  async 更新目标(线程: string, objective: string, 超时 = 120_000): Promise<ThreadGoal> {
    if (!objective) throw new TwinnyError("Goal objective is empty", "GOAL_RECOVERY_UNAVAILABLE");
    const goal = await this.发送目标命令(线程, "update", 超时, objective);
    if (!goal) throw new TwinnyError("Goal update outcome is unknown", "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN");
    return goal;
  }

  async 清除目标(线程: string, 超时 = 120_000): Promise<void> {
    await this.发送目标命令(线程, "clear", 超时);
  }

  private 发送目标命令(线程: string, 种类: "pause" | "update" | "clear", 超时: number, objective?: string): Promise<ThreadGoal | null> {
    if (this.不确定线程.has(线程)) return Promise.reject(new TwinnyError("Goal outcome is unknown", "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"));
    const 跟踪 = [...this.运行中].find(([, 项]) => 项.options.threadId === 线程 && !项.已收到结果);
    if (!跟踪?.[1].代次 || !Number.isSafeInteger(超时) || 超时 <= 0 || 超时 > 2_147_483_647 ||
        [...this.暂停等待.values()].some((项) => 项.线程 === 线程) || this.暂停等待.size >= 64) {
      return Promise.reject(new TwinnyError("Goal command is unavailable", "GOAL_RECOVERY_UNAVAILABLE"));
    }
    const [操作, 项] = 跟踪;
    const 代次 = 项.代次!;
    const requestId = randomUUID();
    return new Promise((完成, 拒绝) => {
      let 通知结算!: () => void;
      const 结算 = new Promise<void>((resolve) => { 通知结算 = resolve; });
      const 定时器 = setTimeout(() => this.结束暂停请求(requestId, true), 超时);
      this.暂停等待.set(requestId, { 操作, 线程, 代次, 种类, 目标: objective, 定时器, 完成, 拒绝, 结算, 通知结算 });
      void this.传输.发送控制({ type: `goal/${种类}`, requestId, operationId: 操作, threadId: 线程, generation: 代次,
        ...(种类 === "update" ? { objective } : {}) })
        .catch(() => this.结束暂停请求(requestId, true));
    });
  }

  private 结束暂停请求(requestId: string, 未知: boolean, goal?: ThreadGoal | null, 错误代码?: string): void {
    const 项 = this.暂停等待.get(requestId);
    if (!项) return;
    this.暂停等待.delete(requestId);
    clearTimeout(项.定时器);
    if (未知) {
      this.不确定线程.add(项.线程);
      const 错误 = new TwinnyError("Goal command outcome is unknown", "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN");
      项.拒绝(错误);
      this.失败(项.操作, 错误);
    } else if (错误代码) 项.拒绝(new TwinnyError("Goal command failed", 错误代码));
    else 项.完成(goal ?? null);
    项.通知结算();
  }

  private 发送轮次请求(线程: string, 轮次: string, 方法: string, 参数: object, 超时: number): Promise<void> {
    if (this.不确定线程.has(线程)) return Promise.reject(new TwinnyError("Goal outcome is unknown", "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"));
    const 跟踪 = [...this.运行中].find(([, 项]) => 项.options.threadId === 线程 && !项.已收到结果);
    if (!跟踪 || !跟踪[1].代次 || !轮次 || !Number.isSafeInteger(超时) || 超时 <= 0 || 超时 > 2_147_483_647 ||
        [...this.轮次等待.values()].some((项) => 项.线程 === 线程) || this.轮次等待.size >= 64) {
      return Promise.reject(new TwinnyError("Goal turn control is unavailable", "GOAL_RECOVERY_UNAVAILABLE"));
    }
    const [操作, 项] = 跟踪;
    const 代次 = 项.代次!;
    const requestId = randomUUID();
    return new Promise<void>((完成, 拒绝) => {
      let 通知结算!: () => void;
      const 结算 = new Promise<void>((resolve) => { 通知结算 = resolve; });
      const 定时器 = setTimeout(() => this.结束轮次请求(requestId, true), 超时);
      this.轮次等待.set(requestId, { 操作, 线程, 代次, 轮次, 方法, 定时器, 完成, 拒绝, 结算, 通知结算 });
      void this.传输.发送控制({ type: "goal/turnRequest", requestId, operationId: 操作, threadId: 线程, generation: 代次, turnId: 轮次, method: 方法, params: 参数, requestTimeoutMs: 超时 })
        .catch(() => this.结束轮次请求(requestId, true));
    });
  }

  private 结束轮次请求(requestId: string, 未知: boolean, 错误代码?: string): void {
    const 项 = this.轮次等待.get(requestId);
    if (!项) return;
    this.轮次等待.delete(requestId);
    clearTimeout(项.定时器);
    if (未知) {
      this.不确定线程.add(项.线程);
      const 错误 = new TwinnyError("Goal turn request outcome is unknown", "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN");
      项.拒绝(错误);
      this.失败(项.操作, 错误);
    } else if (错误代码) 项.拒绝(new TwinnyError("Goal turn request failed", 错误代码));
    else 项.完成();
    项.通知结算();
  }

  async 运行目标(运行选项: GoalRunOptions, 请求超时毫秒数 = 120_000, 准备线程?: () => Promise<void>, 原生准备?: 原生目标准备, 恢复 = false): Promise<CodexTurnResult> {
    this.确认可运行(运行选项.threadId);
    if (原生准备 && (!Number.isSafeInteger(请求超时毫秒数) || 请求超时毫秒数 <= 0 || 请求超时毫秒数 > 2_147_483_647)) {
      throw new TwinnyError("Invalid Goal registration timeout", "CODEX_THREAD_GOAL_FAILED");
    }
    const operationId = randomUUID();
    let 完成!: (result: CodexTurnResult) => void;
    let 拒绝!: (error: Error) => void;
    const 结果 = new Promise<CodexTurnResult>((resolve, reject) => { 完成 = resolve; 拒绝 = reject; });
    // 发送确认之前连接也可能关闭；结果仍会在确认后返回给调用方。
    void 结果.catch(() => undefined);
    const 项: 运行 = { options: 运行选项, 串行: Promise.resolve(), 完成, 拒绝, 积压字节: 0, 已收到结果: false, 要求登记: !!原生准备 };
    this.运行中.set(operationId, 项);
    try {
      if (原生准备) {
        项.登记定时器 = setTimeout(() => {
          if (this.运行中.get(operationId) !== 项 || 项.代次) return;
          this.不确定线程.add(运行选项.threadId);
          this.失败(operationId, new TwinnyError("Goal registration outcome is unknown", "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"));
        }, 请求超时毫秒数);
        const 命令 = 恢复 ? {
          type: "goal/resume", operationId, threadId: 运行选项.threadId,
          requestTimeoutMs: 请求超时毫秒数, completionTimeoutMs: 0,
          resumeParams: 原生准备.resumeParams, model: 原生准备.model,
          modelProvider: 原生准备.modelProvider, reasoningEffort: 原生准备.reasoningEffort
        } : {
          type: "goal/run", operationId, threadId: 运行选项.threadId,
          action: 运行选项.objective === undefined ? { type: "get" } : { type: "set", objective: 运行选项.objective },
          requestTimeoutMs: 请求超时毫秒数, completionTimeoutMs: 0, ...原生准备
        };
        await Promise.race([this.传输.发送控制(命令), 结果.then(() => undefined)]);
        return await 结果;
      }
      if (准备线程) {
        const 已准备 = new Promise<string>((resolve, reject) => { 项.准备 = { resolve, reject }; });
        void 已准备.catch(() => undefined);
        await this.传输.发送控制({ type: "goal/prepare", operationId, threadId: 运行选项.threadId,
          action: { type: "prepare" }, requestTimeoutMs: 请求超时毫秒数, completionTimeoutMs: 0 });
        let 定时器: ReturnType<typeof setTimeout> | undefined;
        let generation: string;
        try {
          generation = await Promise.race([已准备, new Promise<never>((_, reject) => {
            定时器 = setTimeout(() => reject(new TwinnyError("Goal preparation timed out", "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN")), 请求超时毫秒数);
          })]);
        } catch (错误) {
          this.不确定线程.add(运行选项.threadId);
          throw 错误;
        } finally { if (定时器) clearTimeout(定时器); }
        if (this.运行中.get(operationId) !== 项) return await 结果;
        this.准备中.add(运行选项.threadId);
        try {
          await 准备线程();
        } catch (错误) {
          this.不确定线程.add(运行选项.threadId);
          throw 错误;
        } finally {
          this.准备中.delete(运行选项.threadId);
          if (项.停止延后) {
            void this.传输.发送控制({ type: "goal/stop", operationId, threadId: 运行选项.threadId }).catch(() => undefined);
          }
        }
        if (this.运行中.get(operationId) !== 项) return await 结果;
        await this.传输.发送控制({ type: "goal/dispatch", operationId, threadId: 运行选项.threadId, generation,
          action: 运行选项.objective === undefined ? { type: "get" } : { type: "set", objective: 运行选项.objective } });
        return await 结果;
      }
      await this.传输.发送控制({
        type: "goal/start", operationId, threadId: 运行选项.threadId,
        action: 运行选项.objective === undefined ? { type: "get" } : { type: "set", objective: 运行选项.objective },
        requestTimeoutMs: 请求超时毫秒数, completionTimeoutMs: 0
      });
    } catch (错误) {
      if (this.运行中.get(operationId) === 项) {
        if (项.登记定时器) clearTimeout(项.登记定时器);
        if (准备线程 || 原生准备) this.不确定线程.add(运行选项.threadId);
        this.运行中.delete(operationId);
        void this.传输.发送控制({ type: "goal/stop", operationId, threadId: 运行选项.threadId }).catch(() => undefined);
      }
      throw 错误;
    }
    return 结果;
  }

  处理事件(值: unknown): void {
    if (!对象(值) || typeof 值.type !== "string") return;
    if (值.type === "goal/readResponse" && typeof 值.requestId === "string") {
      const 等待 = this.读取等待.get(值.requestId);
      if (!等待) return;
      if (值.threadId !== 等待.线程 || Object.hasOwn(值, "result") === Object.hasOwn(值, "error")) {
        this.结束读取(值.requestId, true);
      } else if (Object.hasOwn(值, "error")) {
        const 错误 = 对象(值.error) ? 值.error : {};
        const code = typeof 错误.code === "string" ? 错误.code : "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN";
        this.结束读取(值.requestId, code === "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" ||
          (错误.outcomeUnknown !== false && (错误.outcomeUnknown === true || code !== "GOAL_RECOVERY_UNAVAILABLE")), undefined, code);
      } else if (!对象(值.result) || !(值.result.goal === null || (isThreadGoal(值.result.goal) && 值.result.goal.threadId === 等待.线程))) {
        this.结束读取(值.requestId, true);
      } else this.结束读取(值.requestId, false, 值.result.goal);
      return;
    }
    if ((值.type === "goal/pauseResponse" || 值.type === "goal/updateResponse" || 值.type === "goal/clearResponse") && typeof 值.requestId === "string") {
      const 等待 = this.暂停等待.get(值.requestId);
      if (!等待) return;
      if (值.type !== `goal/${等待.种类}Response` || 值.operationId !== 等待.操作 || 值.threadId !== 等待.线程 || 值.generation !== 等待.代次 ||
          Object.hasOwn(值, "result") === Object.hasOwn(值, "error")) {
        this.结束暂停请求(值.requestId, true);
      } else if (Object.hasOwn(值, "error")) {
        const 错误 = 对象(值.error) ? 值.error : {};
        const code = typeof 错误.code === "string" ? 错误.code : "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN";
        this.结束暂停请求(值.requestId, 错误.outcomeUnknown !== false || !["CODEX_THREAD_GOAL_FAILED", "GOAL_RECOVERY_UNAVAILABLE"].includes(code), undefined, code);
      } else if (!对象(值.result)) {
        this.结束暂停请求(值.requestId, true);
      } else if (等待.种类 === "clear") {
        this.结束暂停请求(值.requestId, Object.keys(值.result).length !== 0);
      } else if (等待.种类 === "pause" && 值.result.goal === null) {
        this.结束暂停请求(值.requestId, false, null);
      } else {
        const 目标 = 值.result.goal;
        if (!isThreadGoal(目标) || 目标.threadId !== 等待.线程 ||
            (等待.种类 === "update" && 目标.objective !== 等待.目标)) {
          this.结束暂停请求(值.requestId, true);
        } else {
          this.结束暂停请求(值.requestId, false, 目标);
        }
      }
      return;
    }
    if (值.type === "goal/turnResponse" && typeof 值.requestId === "string") {
      const 等待 = this.轮次等待.get(值.requestId);
      if (!等待) return;
      if (值.operationId !== 等待.操作 || 值.threadId !== 等待.线程 || 值.generation !== 等待.代次 ||
          值.turnId !== 等待.轮次 || 值.command !== 等待.方法 ||
          Object.hasOwn(值, "result") === Object.hasOwn(值, "error")) {
        this.结束轮次请求(值.requestId, true);
      } else if (Object.hasOwn(值, "error")) {
        const code = 对象(值.error) && typeof 值.error.code === "string" ? 值.error.code : "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN";
        this.结束轮次请求(值.requestId, code === "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" || !["CODEX_THREAD_GOAL_FAILED", "GOAL_RECOVERY_UNAVAILABLE"].includes(code), code);
      } else this.结束轮次请求(值.requestId, false);
      return;
    }
    if (值.type === "cleanup") {
      if (值.status === "unknown" && 值.code === "PROCESS_CLEANUP_UNKNOWN") {
        this.清理状态 = { status: 值.status, code: 值.code };
      } else if (值.status === "failed" && 值.code === "PROCESS_CLEANUP_FAILED") {
        this.清理状态 = { status: 值.status, code: 值.code };
      }
      return;
    }
    if (typeof 值.operationId !== "string") return;
    const 项 = this.运行中.get(值.operationId);
    if (!项 || 值.threadId !== 项.options.threadId) return;
    if (值.type === "goal/started") {
      if (typeof 值.generation !== "string" || !/^[1-9][0-9]*$/.test(值.generation) || (项.代次 && 项.代次 !== 值.generation)) {
        this.不确定线程.add(项.options.threadId);
        return this.失败(值.operationId, new TwinnyError("Invalid goal registration", "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"));
      }
      项.代次 = 值.generation;
      if (项.登记定时器) clearTimeout(项.登记定时器);
      项.登记定时器 = undefined;
      return;
    }
    if (值.type === "goal/prepared") {
      if (typeof 值.generation !== "string" || !/^[1-9][0-9]*$/.test(值.generation) || !项.准备) return this.失败(值.operationId, new Error("invalid goal preparation"));
      const 准备 = 项.准备;
      项.准备 = undefined;
      项.代次 = 值.generation;
      准备.resolve(值.generation);
      return;
    }
    if (值.type === "goal/rejected") {
      if (值.outcomeUnknown === true) this.不确定线程.add(项.options.threadId);
      return this.失败(值.operationId, new TwinnyError(
        "Codex Goal tracking was rejected",
        值.outcomeUnknown === true ? "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" : "CODEX_THREAD_GOAL_FAILED",
        {
          action: typeof 值.action === "string" ? 值.action : undefined,
          message: typeof 值.message === "string" ? 值.message : undefined
        }
      ));
    }
    if (值.type !== "goal/event" || !对象(值.event) || typeof 值.event.type !== "string") return;
    if ((项.要求登记 && !项.代次) || (项.代次 && 值.generation !== 项.代次)) {
      this.不确定线程.add(项.options.threadId);
      return this.失败(值.operationId, new TwinnyError("Goal event generation does not match", "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"));
    }
    const 事件 = 值.event;
    const 操作 = 值.operationId;
    if (事件.type === "shortTurnDiagnostic") {
      if (!项.已收到结果 && 对象(事件.diagnostic)) this.短轮次诊断?.(项.options.threadId, 事件.diagnostic);
      return;
    }
    if (事件.type === "failure" || 事件.type === "upstreamError") {
      if (事件.code === "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" || 事件.outcomeUnknown === true) this.不确定线程.add(项.options.threadId);
      if (事件.type === "upstreamError") {
        const 错误 = parseCodexErrorNotification(事件.params ?? { threadId: 项.options.threadId, message: 事件.message });
        void Promise.resolve().then(() => 项.options.onCodexError?.(错误)).catch(() => undefined);
        return this.失败(操作, new TwinnyError(
          typeof 事件.message === "string" ? 事件.message : 错误.message,
          typeof 事件.code === "string" ? 事件.code : "CODEX_THREAD_GOAL_FAILED",
          {
            ...(对象(事件.params) ? 事件.params : {}),
            action: typeof 事件.action === "string" ? 事件.action : undefined
          }
        ));
      }
      return this.失败(操作, new TwinnyError(
        "Codex Goal tracking failed",
        typeof 事件.code === "string" ? 事件.code : "CODEX_THREAD_GOAL_FAILED",
        { action: typeof 事件.action === "string" ? 事件.action : undefined }
      ));
    }
    if (事件.type === "result") {
      if (this.准备中.has(项.options.threadId)) {
        return this.失败(操作, new TwinnyError("Goal finished during thread preparation", "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"));
      }
      if (!对象(事件.result) || 事件.result.threadId !== 项.options.threadId ||
          !["completed", "failed", "interrupted"].includes(String(事件.result.status)) || typeof 事件.result.text !== "string") {
        this.不确定线程.add(项.options.threadId);
        return this.失败(操作, new TwinnyError("Invalid goal result; outcome is unknown", "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"));
      }
      项.已收到结果 = true;
    }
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
        case "retryableError":
          await 项.options.onCodexError?.(parseCodexErrorNotification(事件.params));
          break;
        case "result":
          if (!对象(事件.result) || 事件.result.threadId !== 项.options.threadId ||
              !["completed", "failed", "interrupted"].includes(String(事件.result.status)) || typeof 事件.result.text !== "string") {
            throw new Error("invalid goal result");
          }
          await Promise.all([...this.轮次等待.values()].filter((等待) => 等待.操作 === 操作).map((等待) => 等待.结算));
          await Promise.all([...this.暂停等待.values()].filter((等待) => 等待.操作 === 操作).map((等待) => 等待.结算));
          if (this.运行中.get(操作) !== 项) return;
          this.运行中.delete(操作);
          项.完成(事件.result as unknown as CodexTurnResult);
          break;
      }
    };
    this.排队(操作, 项, 事件, 回调);
  }

  /** 清理结果仅表示进程回收证据，不能作为 Goal 终态或租约释放依据。 */
  读取清理状态(): 桥接清理状态 | undefined {
    return this.清理状态 && { ...this.清理状态 };
  }

  /** 读取循环结束不代表进程树已经回收；缺少报告或超时均保持未知。 */
  async 等待清理状态(超时毫秒数: number): Promise<桥接清理状态> {
    if (!Number.isInteger(超时毫秒数) || 超时毫秒数 <= 0 || 超时毫秒数 > 2_147_483_647) {
      throw new RangeError("cleanup timeout must be an integer between 1 and 2147483647 milliseconds");
    }
    let 定时器: ReturnType<typeof setTimeout> | undefined;
    try {
      await Promise.race([
        this.协议.waitForDrain(),
        new Promise<never>((_, 拒绝) => {
          定时器 = setTimeout(() => 拒绝(new TwinnyError("Bridge cleanup timed out", "PROCESS_CLEANUP_UNKNOWN")), 超时毫秒数);
        })
      ]);
    } catch (错误) {
      throw new TwinnyError("Bridge cleanup could not be verified", "PROCESS_CLEANUP_UNKNOWN", 错误);
    } finally {
      if (定时器) clearTimeout(定时器);
    }
    const 状态 = this.读取清理状态();
    if (!状态) throw new TwinnyError("Bridge cleanup report missing", "PROCESS_CLEANUP_UNKNOWN");
    return 状态;
  }

  private 排队(操作: string, 项: 运行, 数据: unknown, 回调: () => Promise<void>): void {
    let 字节: number;
    try { 字节 = Buffer.byteLength(JSON.stringify(数据)); } catch { return this.回调失败(操作, 项, new Error("invalid goal event")); }
    if (项.积压字节 + 字节 > 回调积压上限) {
      return this.回调失败(操作, 项, new TwinnyError("Goal callback backlog exceeded", "CODEX_THREAD_GOAL_BACKLOG"));
    }
    项.积压字节 += 字节;
    项.串行 = 项.串行.then(async () => {
      if (this.运行中.get(操作) === 项) await 回调();
    }).catch((错误: unknown) => this.回调失败(操作, 项, 错误 instanceof Error ? 错误 : new Error("goal callback failed")))
      .finally(() => { 项.积压字节 -= 字节; });
  }

  private 回调失败(操作: string, 项: 运行, 错误: Error): void {
    if (this.运行中.get(操作) !== 项) return;
    if (!项.已收到结果) this.不确定线程.add(项.options.threadId);
    this.失败(操作, 错误);
  }

  private 处理审批(请求: CodexRequestMessage): void {
    if (!对象(请求.params) || typeof 请求.params.threadId !== "string") return;
    const 项 = [...this.运行中.values()].find((运行) => 运行.options.threadId === (请求.params as Record<string, unknown>).threadId);
    if (!项) return;
    handleTurnServerRequest(this.协议, { ...项.options, mode: "default" }, 请求);
  }

  private 失败(操作: string, 错误: Error): void {
    for (const [requestId, 等待] of this.暂停等待) {
      if (等待.操作 === 操作) this.结束暂停请求(requestId, true);
    }
    for (const [requestId, 等待] of this.轮次等待) {
      if (等待.操作 === 操作) this.结束轮次请求(requestId, true);
    }
    const 项 = this.运行中.get(操作);
    if (!项) return;
    if (项.登记定时器) clearTimeout(项.登记定时器);
    if (this.准备中.has(项.options.threadId)) this.不确定线程.add(项.options.threadId);
    this.运行中.delete(操作);
    项.准备?.reject(错误);
    项.拒绝(错误);
    if (this.准备中.has(项.options.threadId)) 项.停止延后 = true;
    else void this.传输.发送控制({ type: "goal/stop", operationId: 操作, threadId: 项.options.threadId }).catch(() => undefined);
  }

  关闭(): void {
    for (const requestId of this.读取等待.keys()) this.结束读取(requestId, true);
    for (const requestId of this.暂停等待.keys()) this.结束暂停请求(requestId, true);
    for (const requestId of this.轮次等待.keys()) this.结束轮次请求(requestId, true);
    for (const [操作, 项] of this.运行中) {
      if (!项.已收到结果) {
        this.不确定线程.add(项.options.threadId);
        this.失败(操作, new TwinnyError("Goal outcome is unknown after bridge closure", "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"));
      }
    }
  }
}

function 对象(值: unknown): 值 is Record<string, unknown> {
  return typeof 值 === "object" && 值 !== null && !Array.isArray(值);
}
