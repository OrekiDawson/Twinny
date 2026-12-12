import { PassThrough } from "node:stream";
import { describe, expect, it, vi } from "vitest";
import { CodexProtocolClient } from "./protocol.js";
import { 原生桥接传输 } from "./原生桥接传输.js";
import { 原生目标调用 } from "./原生目标调用.js";

describe("原生目标调用", () => {
  it("只读目标超时后隔离线程并忽略迟到响应", async () => {
    vi.useFakeTimers();
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出);
    const 调用 = new 原生目标调用(传输, 协议);
    try {
      const 读取 = 调用.读取目标("thread", 1000);
      const 检查 = expect(读取).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
      await vi.advanceTimersByTimeAsync(1000);
      await 检查;
      调用.处理事件({ type: "goal/readResponse", requestId: 命令[0]!.requestId, threadId: "thread", result: { goal: null } });
      await expect(调用.读取目标("thread", 1000)).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
      const 其他 = 调用.读取目标("other", 1000);
      调用.处理事件({ type: "goal/readResponse", requestId: 命令[1]!.requestId, threadId: "other", result: { goal: null } });
      await expect(其他).resolves.toBeNull();
    } finally {
      协议.close();
      输出.end();
      vi.useRealTimers();
    }
  });

  it.each(["valid", "mismatch", "closed"])("只读目标响应按请求与线程关联 (%s)", async (场景) => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出);
    const 调用 = new 原生目标调用(传输, 协议);
    const 读取 = 调用.读取目标("thread", 1000);
    const requestId = 命令[0]!.requestId;
    expect(命令[0]).toMatchObject({ type: "goal/read", threadId: "thread", requestTimeoutMs: 1000 });
    expect(调用.是否跟踪("thread")).toBe(false);
    expect(() => 调用.确认可运行("thread")).toThrowError(expect.objectContaining({ code: "CODEX_THREAD_GOAL_BUSY" }));
    await expect(调用.读取目标("thread", 1000)).rejects.toMatchObject({ code: "GOAL_RECOVERY_UNAVAILABLE" });
    if (场景 === "closed") 调用.关闭();
    else 调用.处理事件({ type: "goal/readResponse", requestId, threadId: 场景 === "valid" ? "thread" : "other", result: { goal: null } });
    if (场景 === "valid") await expect(读取).resolves.toBeNull();
    else {
      await expect(读取).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
      调用.处理事件({ type: "goal/readResponse", requestId, threadId: "thread", result: { goal: null } });
      await expect(调用.读取目标("thread", 1000)).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    }
    协议.close();
    输出.end();
  });

  it.each(["sent", "blocked"])("登记%s但未确认时隔离结果并忽略迟到事件", async (模式) => {
    vi.useFakeTimers();
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出);
    const 调用 = new 原生目标调用(传输, 协议);
    let 操作: unknown;
    if (模式 === "blocked") {
      vi.spyOn(传输, "发送控制").mockImplementation(async (消息) => {
        if (消息.type === "goal/run") { 操作 = 消息.operationId; return await new Promise<void>(() => undefined); }
      });
    }
    try {
      const 结果 = 调用.运行目标({ threadId: "thread", cwd: "." }, 1000, undefined, {
        resumeParams: {}, settingsParams: {}, model: "model", modelProvider: "provider", reasoningEffort: null
      });
      const 检查 = expect(结果).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
      操作 ??= 命令[0]!.operationId;
      await vi.advanceTimersByTimeAsync(1000);
      await 检查;
      调用.处理事件({ type: "goal/started", operationId: 操作, threadId: "thread", generation: "7" });
      await expect(调用.运行目标({ threadId: "thread", cwd: "." })).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    } finally {
      协议.close();
      输出.end();
      vi.useRealTimers();
    }
  });

  it("登记确认后不再以登记期限中断真实运行", async () => {
    vi.useFakeTimers();
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出);
    const 调用 = new 原生目标调用(传输, 协议);
    try {
      const 结果 = 调用.运行目标({ threadId: "thread", cwd: "." }, 1000, undefined, {
        resumeParams: {}, settingsParams: {}, model: "model", modelProvider: "provider", reasoningEffort: null
      });
      const operationId = 命令[0]!.operationId;
      调用.处理事件({ type: "goal/started", operationId, threadId: "thread", generation: "7" });
      await vi.advanceTimersByTimeAsync(5000);
      expect(命令.some((项) => 项.type === "goal/stop")).toBe(false);
      调用.处理事件({ type: "goal/event", operationId, threadId: "thread", generation: "7", event: { type: "result", result: { threadId: "thread", status: "completed", text: "done" } } });
      await expect(结果).resolves.toMatchObject({ status: "completed" });
    } finally {
      协议.close();
      输出.end();
      vi.useRealTimers();
    }
  });

  it.each(["valid", "mismatch"])("暂停响应关联代次并等待写入结算 (%s)", async (场景) => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出);
    const 调用 = new 原生目标调用(传输, 协议);
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: "." }, 1000, undefined, {
      resumeParams: {}, settingsParams: {}, model: "model", modelProvider: "provider", reasoningEffort: null
    }, true);
    const operationId = 命令[0]!.operationId;
    调用.处理事件({ type: "goal/started", operationId, threadId: "thread", generation: "7" });
    const 暂停 = 调用.暂停目标("thread", 1000);
    const requestId = 命令[1]!.requestId;
    expect(命令[1]).toMatchObject({ type: "goal/pause", operationId, threadId: "thread", generation: "7" });
    let 已交付 = false;
    void 结果.then(() => { 已交付 = true; }, () => undefined);
    调用.处理事件({ type: "goal/event", operationId, threadId: "thread", generation: "7", event: { type: "result", result: { threadId: "thread", status: "completed", text: "done" } } });
    await Promise.resolve();
    expect(已交付).toBe(false);
    调用.处理事件({ type: "goal/pauseResponse", requestId, operationId, threadId: "thread", generation: 场景 === "valid" ? "7" : "8", result: { goal: null } });
    if (场景 === "valid") {
      await expect(暂停).resolves.toBeNull();
      await expect(结果).resolves.toMatchObject({ status: "completed" });
    } else {
      await expect(暂停).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
      await expect(结果).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
      await expect(调用.暂停目标("thread")).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    }
    协议.close();
    输出.end();
  });

  it.each(["valid", "wrong-type", "wrong-thread", "wrong-generation", "wrong-objective", "missing-goal", "closed"])("更新目标关联响应并隔离未知写入 (%s)", async (场景) => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出);
    const 调用 = new 原生目标调用(传输, 协议);
    await expect(调用.更新目标("thread", "new")).rejects.toMatchObject({ code: "GOAL_RECOVERY_UNAVAILABLE" });
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: "." }, 1000, undefined, {
      resumeParams: {}, settingsParams: {}, model: "model", modelProvider: "provider", reasoningEffort: null
    }, true);
    const operationId = 命令[0]!.operationId;
    调用.处理事件({ type: "goal/started", operationId, threadId: "thread", generation: "7" });
    const 更新 = 调用.更新目标("thread", "new", 1000);
    const requestId = 命令[1]!.requestId;
    expect(命令[1]).toMatchObject({ type: "goal/update", operationId, threadId: "thread", generation: "7", objective: "new" });
    const goal = { threadId: "thread", objective: 场景 === "wrong-objective" ? "old" : "new", status: "active", tokenBudget: null, tokensUsed: 0, timeUsedSeconds: 0, createdAt: 1, updatedAt: 2 };
    if (场景 === "closed") 调用.关闭();
    else 调用.处理事件({ type: 场景 === "wrong-type" ? "goal/pauseResponse" : "goal/updateResponse", requestId, operationId,
      threadId: 场景 === "wrong-thread" ? "other" : "thread", generation: 场景 === "wrong-generation" ? "8" : "7",
      result: { goal: 场景 === "missing-goal" ? null : goal } });
    if (场景 === "valid") {
      await expect(更新).resolves.toEqual(goal);
      调用.处理事件({ type: "goal/event", operationId, threadId: "thread", generation: "7", event: { type: "result", result: { threadId: "thread", status: "completed", text: "done" } } });
      await expect(结果).resolves.toMatchObject({ status: "completed" });
    } else {
      await expect(更新).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
      if (场景 !== "closed") 调用.处理事件({ type: "goal/event", operationId, threadId: "thread", generation: "7", event: { type: "result", result: { threadId: "thread", status: "completed", text: "done" } } });
      await expect(结果).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
      await expect(调用.更新目标("thread", "new")).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    }
    协议.close();
    输出.end();
  });

  it.each(["valid", "wrong-generation", "closed"])("清除目标关联响应并隔离未知写入 (%s)", async (场景) => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出);
    const 调用 = new 原生目标调用(传输, 协议);
    await expect(调用.清除目标("thread")).rejects.toMatchObject({ code: "GOAL_RECOVERY_UNAVAILABLE" });
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: "." }, 1000, undefined, {
      resumeParams: {}, settingsParams: {}, model: "model", modelProvider: "provider", reasoningEffort: null
    }, true);
    const operationId = 命令[0]!.operationId;
    调用.处理事件({ type: "goal/started", operationId, threadId: "thread", generation: "7" });
    const 清除 = 调用.清除目标("thread", 1000);
    const requestId = 命令[1]!.requestId;
    expect(命令[1]).toMatchObject({ type: "goal/clear", operationId, threadId: "thread", generation: "7" });
    if (场景 === "closed") 调用.关闭();
    else 调用.处理事件({
      type: "goal/clearResponse", requestId, operationId, threadId: "thread",
      generation: 场景 === "wrong-generation" ? "8" : "7", result: {}
    });
    if (场景 === "valid") {
      await expect(清除).resolves.toBeUndefined();
      调用.处理事件({ type: "goal/event", operationId, threadId: "thread", generation: "7", event: { type: "result", result: { threadId: "thread", status: "completed", text: "done" } } });
      await expect(结果).resolves.toMatchObject({ status: "completed" });
    } else {
      await expect(清除).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
      await expect(结果).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
      await expect(调用.清除目标("thread")).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    }
    协议.close();
    输出.end();
  });

  it("恢复使用原生登记协议并验证代次", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出);
    const 调用 = new 原生目标调用(传输, 协议);
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: "." }, 1000, undefined, {
      resumeParams: { cwd: ".", config: {} }, settingsParams: {},
      model: "model", modelProvider: "provider", reasoningEffort: "high"
    }, true);
    const operationId = 命令[0]!.operationId;
    expect(命令[0]).toMatchObject({ type: "goal/resume", threadId: "thread", model: "model", modelProvider: "provider", reasoningEffort: "high", resumeParams: { cwd: ".", config: {} } });
    expect(命令[0]).not.toHaveProperty("settingsParams");
    调用.处理事件({ type: "goal/started", operationId, threadId: "thread", generation: "7" });
    调用.处理事件({ type: "goal/event", operationId, threadId: "thread", generation: "7", event: { type: "result", result: { threadId: "thread", status: "completed", text: "done" } } });
    await expect(结果).resolves.toMatchObject({ status: "completed", text: "done" });
    协议.close();
    输出.end();
  });

  it("无效终态隔离线程直到结果得到核对", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出);
    const 调用 = new 原生目标调用(传输, 协议);
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: "." }, 1000, undefined, {
      resumeParams: { threadId: "thread" }, settingsParams: { threadId: "thread" },
      model: "model", modelProvider: "provider", reasoningEffort: null
    });
    const operationId = 命令[0]!.operationId;
    调用.处理事件({ type: "goal/started", operationId, threadId: "thread", generation: "7" });
    调用.处理事件({ type: "goal/event", operationId, threadId: "thread", generation: "7", event: { type: "result", result: { threadId: "other", status: "completed", text: "done" } } });
    await expect(结果).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    await expect(调用.运行目标({ threadId: "thread", cwd: "." })).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    协议.close();
    输出.end();
  });

  it("原生运行在登记确认前不得接受终态", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出);
    const 调用 = new 原生目标调用(传输, 协议);
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: "." }, 1000, undefined, {
      resumeParams: { threadId: "thread" }, settingsParams: { threadId: "thread" },
      model: "model", modelProvider: "provider", reasoningEffort: null
    });
    调用.处理事件({ type: "goal/event", operationId: 命令[0]!.operationId, threadId: "thread", generation: "7", event: { type: "result", result: { threadId: "thread", status: "completed", text: "wrong" } } });
    await expect(结果).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    协议.close();
    输出.end();
  });

  it.each([undefined, "8"])("拒绝已登记 Goal 的缺失或错误代次 (%s)", async (generation) => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出);
    const 调用 = new 原生目标调用(传输, 协议);
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: "." });
    const operationId = 命令[0]!.operationId;
    调用.处理事件({ type: "goal/started", operationId, threadId: "thread", generation: "7" });
    调用.处理事件({ type: "goal/event", operationId, threadId: "thread", generation, event: { type: "result", result: { threadId: "thread", status: "completed", text: "wrong" } } });
    await expect(结果).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    await expect(调用.运行目标({ threadId: "thread", cwd: "." })).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    协议.close();
    输出.end();
  });

  it("确定拒绝轮次请求后仍允许当前 Goal 继续", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出);
    const 调用 = new 原生目标调用(传输, 协议);
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: "." });
    const operationId = 命令[0]!.operationId;
    调用.处理事件({ type: "goal/started", operationId, threadId: "thread", generation: "7" });
    const 控制 = 调用.中断轮次({ threadId: "thread", turnId: "old" }, 1000);
    const requestId = 命令[1]!.requestId;
    调用.处理事件({ type: "goal/turnResponse", requestId, operationId, threadId: "thread", generation: "7", turnId: "old", command: "turn/interrupt", error: { code: "GOAL_RECOVERY_UNAVAILABLE" } });
    await expect(控制).rejects.toMatchObject({ code: "GOAL_RECOVERY_UNAVAILABLE" });
    调用.处理事件({ type: "goal/event", operationId, threadId: "thread", generation: "7", event: { type: "result", result: { threadId: "thread", status: "completed", text: "done" } } });
    await expect(结果).resolves.toMatchObject({ status: "completed" });
    协议.close();
    输出.end();
  });

  it("轮次控制携带活动操作和代次并关联响应", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出);
    const 调用 = new 原生目标调用(传输, 协议);
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: "." });
    const operationId = 命令[0]!.operationId;
    await expect(调用.引导轮次({ threadId: "thread", turnId: "turn", text: "hello" }, 1000)).rejects.toMatchObject({ code: "GOAL_RECOVERY_UNAVAILABLE" });
    调用.处理事件({ type: "goal/started", operationId, threadId: "thread", generation: "7" });
    const 控制 = 调用.引导轮次({ threadId: "thread", turnId: "turn", text: "hello" }, 1000);
    const 请求 = 命令[1]!;
    expect(请求).toMatchObject({ type: "goal/turnRequest", operationId, threadId: "thread", generation: "7", turnId: "turn", method: "turn/steer", params: { threadId: "thread", expectedTurnId: "turn", input: [{ type: "text", text: "hello" }] } });
    await expect(调用.中断轮次({ threadId: "thread", turnId: "turn" }, 1000)).rejects.toMatchObject({ code: "GOAL_RECOVERY_UNAVAILABLE" });
    let 结果已交付 = false;
    void 结果.then(() => { 结果已交付 = true; });
    调用.处理事件({ type: "goal/event", operationId, threadId: "thread", generation: "7", event: { type: "result", result: { threadId: "thread", status: "completed", text: "done" } } });
    await Promise.resolve();
    await Promise.resolve();
    expect(结果已交付).toBe(false);
    调用.处理事件({ type: "goal/turnResponse", requestId: 请求.requestId, operationId, threadId: "thread", generation: "7", turnId: "turn", command: "turn/steer", result: {} });
    await expect(控制).resolves.toBeUndefined();
    await expect(结果).resolves.toMatchObject({ status: "completed" });
    协议.close();
    输出.end();
  });

  it.each(["mismatch", "timeout"] as const)("轮次请求%s时隔离未知结果", async (场景) => {
    vi.useFakeTimers();
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出);
    const 调用 = new 原生目标调用(传输, 协议);
    try {
      const 结果 = 调用.运行目标({ threadId: "thread", cwd: "." });
      const 结果检查 = expect(结果).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
      const operationId = 命令[0]!.operationId;
      调用.处理事件({ type: "goal/started", operationId, threadId: "thread", generation: "7" });
      const 控制 = 调用.中断轮次({ threadId: "thread", turnId: "turn" }, 1000);
      const 检查 = expect(控制).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
      const 请求 = 命令[1]!;
      调用.处理事件({ type: "goal/event", operationId, threadId: "thread", generation: "7", event: { type: "result", result: { threadId: "thread", status: "completed", text: "done" } } });
      await Promise.resolve();
      if (场景 === "mismatch") 调用.处理事件({ type: "goal/turnResponse", requestId: 请求.requestId, operationId, threadId: "thread", generation: "8", turnId: "turn", command: "turn/interrupt", result: {} });
      else await vi.advanceTimersByTimeAsync(1000);
      await Promise.all([检查, 结果检查]);
      await expect(调用.运行目标({ threadId: "thread", cwd: "." })).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    } finally {
      调用.关闭();
      协议.close();
      输出.end();
      vi.useRealTimers();
    }
  });

  it("区分明确拒绝和注册结果未知", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    const 首次 = 调用.运行目标({ threadId: "thread", cwd: "." });
    await new Promise((完成) => setImmediate(完成));
    输出.write(`${JSON.stringify({ type: "goal/rejected", operationId: 命令[0]!.operationId, threadId: "thread" })}\n`);
    await expect(首次).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_FAILED" });
    const 再次 = 调用.运行目标({ threadId: "thread", cwd: "." });
    await new Promise((完成) => setImmediate(完成));
    const 运行 = [...命令].reverse().find((项) => 项.type === "goal/start")!;
    输出.write(`${JSON.stringify({ type: "goal/rejected", operationId: 运行.operationId, threadId: "thread", outcomeUnknown: true })}\n`);
    await expect(再次).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    await expect(调用.运行目标({ threadId: "thread", cwd: "." })).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    协议.close();
    输出.end();
  });

  it("原生运行发送失败后隔离同线程的重试", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 传输 = new 原生桥接传输(输出, 输入);
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出);
    const 调用 = new 原生目标调用(传输, 协议);
    vi.spyOn(传输, "发送控制").mockRejectedValue(new Error("write failed"));
    const 准备 = {
      resumeParams: { threadId: "thread" }, settingsParams: { threadId: "thread" },
      model: "model", modelProvider: "provider", reasoningEffort: null
    };
    await expect(调用.运行目标({ threadId: "thread", cwd: "." }, 1000, undefined, 准备)).rejects.toThrow("write failed");
    await expect(调用.运行目标({ threadId: "thread", cwd: "." })).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    协议.close();
    输出.end();
  });

  it("控制器报告未知结果后拒绝同线程重试", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: "." });
    await new Promise((完成) => setImmediate(完成));
    输出.write(`${JSON.stringify({ type: "goal/event", operationId: 命令[0]!.operationId, threadId: "thread", event: { type: "failure", code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" } })}\n`);
    await expect(结果).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    await expect(调用.运行目标({ threadId: "thread", cwd: "." })).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    协议.close();
    输出.end();
  });

  it("并发目标忽略线程和操作不匹配的事件", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    const 诊断 = vi.fn();
    调用 = new 原生目标调用(传输, 协议, 诊断);
    协议.start();
    const 轮次: string[] = [];
    const 甲 = 调用.运行目标({ threadId: "a", cwd: ".", onTurnStarted: (id) => { 轮次.push(`a:${id}`); } });
    const 乙 = 调用.运行目标({ threadId: "b", cwd: ".", onTurnStarted: (id) => { 轮次.push(`b:${id}`); } });
    await new Promise((resolve) => setImmediate(resolve));
    const [操作甲, 操作乙] = 命令.map((值) => 值.operationId);
    const 发送 = (operationId: unknown, threadId: string, event: unknown) => 输出.write(`${JSON.stringify({ type: "goal/event", operationId, threadId, event })}\n`);
    发送(操作甲, "b", { type: "turnStarted", turnId: "wrong" });
    发送(操作甲, "b", { type: "shortTurnDiagnostic", diagnostic: {} });
    发送(操作甲, "a", { type: "shortTurnDiagnostic", diagnostic: { turns: [] } });
    发送(操作乙, "a", { type: "result", result: { threadId: "a", status: "completed", text: "wrong" } });
    发送(操作甲, "a", { type: "turnStarted", turnId: "one" });
    发送(操作乙, "b", { type: "turnStarted", turnId: "two" });
    发送(操作乙, "b", { type: "result", result: { threadId: "b", status: "completed", text: "B" } });
    发送(操作甲, "a", { type: "result", result: { threadId: "a", status: "completed", text: "A" } });
    发送(操作甲, "a", { type: "shortTurnDiagnostic", diagnostic: {} });
    await expect(甲).resolves.toMatchObject({ threadId: "a", text: "A" });
    await expect(乙).resolves.toMatchObject({ threadId: "b", text: "B" });
    expect(轮次).toEqual(["a:one", "b:two"]);
    expect(诊断).toHaveBeenCalledOnce();
    expect(诊断).toHaveBeenCalledWith("a", { turns: [] });
    协议.close();
    输出.end();
  });

  it("把线程准备和目标派发交给 Rust 控制器", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    const 准备 = {
      resumeParams: { threadId: "thread", model: "model", modelProvider: "provider" },
      settingsParams: { threadId: "thread", collaborationMode: { mode: "default" } },
      model: "model", modelProvider: "provider", reasoningEffort: null
    };
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: ".", objective: "goal" }, 1000, undefined, 准备);
    await new Promise((resolve) => setImmediate(resolve));
    expect(命令).toHaveLength(1);
    expect(命令[0]).toMatchObject({ type: "goal/run", threadId: "thread", action: { type: "set", objective: "goal" }, ...准备 });
    输出.write(`${JSON.stringify({ type: "goal/started", operationId: 命令[0]!.operationId, threadId: "thread", generation: "7" })}\n`);
    输出.write(`${JSON.stringify({ type: "goal/event", operationId: 命令[0]!.operationId, threadId: "thread", generation: "7", event: { type: "result", result: { threadId: "thread", status: "completed", text: "done" } } })}\n`);
    await expect(结果).resolves.toMatchObject({ status: "completed", text: "done" });
    协议.close();
    输出.end();
  });

  it("准备完成后才运行线程准备并派发绑定代次的目标", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    let 完成准备!: () => void;
    const 准备 = vi.fn(() => new Promise<void>((resolve) => { 完成准备 = resolve; }));
    const 轮次: string[] = [];
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: ".", objective: "goal", onTurnStarted: (id) => { 轮次.push(id); } }, 1000, 准备);
    await new Promise((resolve) => setImmediate(resolve));
    expect(命令.map((值) => 值.type)).toEqual(["goal/prepare"]);
    const operationId = 命令[0]!.operationId;
    输出.write(`${JSON.stringify({ type: "goal/prepared", operationId, threadId: "thread", generation: "42" })}\n`);
    输出.write(`${JSON.stringify({ type: "goal/event", operationId, threadId: "thread", generation: "42", event: { type: "turnStarted", turnId: "early" } })}\n`);
    await new Promise((resolve) => setImmediate(resolve));
    expect(准备).toHaveBeenCalledOnce();
    expect(轮次).toEqual(["early"]);
    expect(命令).toHaveLength(1);
    完成准备();
    await new Promise((resolve) => setImmediate(resolve));
    expect(命令[1]).toMatchObject({ type: "goal/dispatch", operationId, generation: "42", action: { type: "set", objective: "goal" } });
    输出.write(`${JSON.stringify({ type: "goal/event", operationId, threadId: "thread", generation: "42", event: { type: "result", result: { threadId: "thread", status: "completed", text: "done" } } })}\n`);
    await expect(结果).resolves.toMatchObject({ status: "completed", text: "done" });
    协议.close();
    输出.end();
  });

  it("准备期间跟踪失败时等待准备结束并封存线程", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    let 放行!: () => void;
    let 已结束 = false;
    const 等待 = new Promise<void>((resolve) => { 放行 = resolve; });
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: "." }, 1000, () => 等待);
    void 结果.finally(() => { 已结束 = true; }).catch(() => undefined);
    const 断言 = expect(结果).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_FAILED" });
    await new Promise((resolve) => setImmediate(resolve));
    const operationId = 命令[0]!.operationId;
    输出.write(`${JSON.stringify({ type: "goal/prepared", operationId, threadId: "thread", generation: "7" })}\n`);
    await new Promise((resolve) => setImmediate(resolve));
    输出.write(`${JSON.stringify({ type: "goal/event", operationId, threadId: "thread", generation: "7", event: { type: "failure", code: "CODEX_THREAD_GOAL_FAILED" } })}\n`);
    await new Promise((resolve) => setImmediate(resolve));
    expect(已结束).toBe(false);
    expect(命令.map((值) => 值.type)).toEqual(["goal/prepare"]);
    await expect(调用.运行目标({ threadId: "thread", cwd: "." })).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    放行();
    await 断言;
    await expect(调用.运行目标({ threadId: "thread", cwd: "." })).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    expect(命令.map((值) => 值.type)).toEqual(["goal/prepare", "goal/stop"]);
    协议.close();
    输出.end();
  });

  it("准备确认超时后拒绝同线程的新跟踪", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    const 准备 = vi.fn(async () => undefined);
    await expect(调用.运行目标({ threadId: "thread", cwd: "." }, 20, 准备))
      .rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    expect(准备).not.toHaveBeenCalled();
    await expect(调用.运行目标({ threadId: "thread", cwd: "." }))
      .rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    expect(命令.map((值) => 值.type)).toEqual(["goal/prepare", "goal/stop"]);
    协议.close();
    输出.end();
  });

  it("线程准备失败时停止对应跟踪且不派发目标", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: "." }, 1000, async () => { throw new Error("resume failed"); });
    const 断言 = expect(结果).rejects.toThrow("resume failed");
    await new Promise((resolve) => setImmediate(resolve));
    const operationId = 命令[0]!.operationId;
    输出.write(`${JSON.stringify({ type: "goal/prepared", operationId, threadId: "thread", generation: "7" })}\n`);
    await 断言;
    await new Promise((resolve) => setImmediate(resolve));
    expect(命令.map((值) => 值.type)).toEqual(["goal/prepare", "goal/stop"]);
    协议.close();
    输出.end();
  });

  it("发送确认前连接结束时，不能假定请求未派发", async () => {
    const 输出 = new PassThrough();
    const 传输 = new 原生桥接传输(输出, new PassThrough());
    let 放行!: () => void;
    const 等待确认 = new Promise<void>((完成) => { 放行 = 完成; });
    vi.spyOn(传输, "发送控制").mockImplementation((命令) => 命令.type === "goal/start" ? 等待确认 : Promise.resolve());
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: "." });
    const 断言 = expect(结果).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    输出.end();
    await 协议.waitForClose();
    await new Promise((完成) => setImmediate(完成));
    放行();
    await 断言;
    await expect(调用.运行目标({ threadId: "thread", cwd: "." })).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
  });

  it("已登记目标的桥接连接关闭时保留未知状态", async () => {
    const 输出 = new PassThrough();
    const 传输 = new 原生桥接传输(输出, new PassThrough());
    let 操作: unknown;
    vi.spyOn(传输, "发送控制").mockImplementation(async (命令) => { 操作 = 命令.operationId; });
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: "." }, 1000, undefined, {
      resumeParams: {}, settingsParams: {}, model: "model", modelProvider: "provider", reasoningEffort: null
    });
    const 断言 = expect(结果).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    调用.处理事件({ type: "goal/started", operationId: 操作, threadId: "thread", generation: "7" });
    输出.end();
    await 协议.waitForClose();
    await 断言;
    await expect(调用.运行目标({ threadId: "thread", cwd: "." })).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
  });

  it("关闭后等待桥接尾部的清理报告", async () => {
    const 输出 = new PassThrough();
    const 传输 = new 原生桥接传输(输出, new PassThrough());
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    协议.close();
    const 结果 = 调用.等待清理状态(1000);
    输出.end(`${JSON.stringify({ type: "cleanup", status: "failed", code: "PROCESS_CLEANUP_FAILED" })}\n`);
    await expect(结果).resolves.toEqual({ status: "failed", code: "PROCESS_CLEANUP_FAILED" });
  });

  it("缺少清理报告或读取未结束时保持未知", async () => {
    const 输出 = new PassThrough();
    const 传输 = new 原生桥接传输(输出, new PassThrough());
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    协议.close();
    await expect(调用.等待清理状态(2_147_483_648)).rejects.toBeInstanceOf(RangeError);
    await expect(调用.等待清理状态(10)).rejects.toMatchObject({ code: "PROCESS_CLEANUP_UNKNOWN" });
    输出.end();
    await expect(调用.等待清理状态(1000)).rejects.toMatchObject({ code: "PROCESS_CLEANUP_UNKNOWN" });
  });

  it("独立记录清理未知且不将其当作目标终态", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    let 已结算 = false;
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: "." }).then((值) => { 已结算 = true; return 值; });
    await new Promise((完成) => setImmediate(完成));
    输出.write(`${JSON.stringify({ type: "cleanup", status: "unknown", code: "PROCESS_CLEANUP_UNKNOWN" })}\n`);
    await new Promise((完成) => setImmediate(完成));
    expect(调用.读取清理状态()).toEqual({ status: "unknown", code: "PROCESS_CLEANUP_UNKNOWN" });
    expect(已结算).toBe(false);
    expect(命令).toHaveLength(1);
    输出.write(`${JSON.stringify({ type: "goal/event", operationId: 命令[0]?.operationId, threadId: "thread", event: { type: "result", result: { threadId: "thread", text: "完成", status: "completed" } } })}\n`);
    expect(await 结果).toMatchObject({ status: "completed", text: "完成" });
    协议.close();
    输出.end();
  });

  it("保持回调顺序并等待回调后返回 Rust 结果", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    const 顺序: string[] = [];
    let 放行!: () => void;
    const 等待 = new Promise<void>((完成) => { 放行 = 完成; });
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: ".", objective: "任务", onTurnStarted: () => { 顺序.push("turn"); }, onAgentMessage: async () => { await 等待; 顺序.push("message"); } });
    await new Promise((完成) => setImmediate(完成));
    const operationId = 命令[0]?.operationId;
    expect(命令[0]?.completionTimeoutMs).toBe(0);
    const 发送 = (event: unknown) => 输出.write(`${JSON.stringify({ type: "goal/event", operationId, threadId: "thread", event })}\n`);
    发送({ type: "turnStarted", turnId: "turn" });
    发送({ type: "message", itemId: "item", text: "hello", phase: "final_answer" });
    发送({ type: "result", result: { threadId: "thread", turnId: "turn", text: "hello", status: "completed" } });
    await new Promise((完成) => setImmediate(完成));
    expect(顺序).toEqual(["turn"]);
    放行();
    expect(await 结果).toMatchObject({ status: "completed", text: "hello" });
    expect(顺序).toEqual(["turn", "message"]);
    协议.close();
    输出.end();
  });

  it("回调失败时停止本地跟踪并拒绝结果", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: ".", onTurnStarted: () => { throw new Error("callback failed"); } });
    await new Promise((完成) => setImmediate(完成));
    输出.write(`${JSON.stringify({ type: "goal/event", operationId: 命令[0]?.operationId, threadId: "thread", event: { type: "turnStarted", turnId: "turn" } })}\n`);
    await expect(结果).rejects.toThrow("callback failed");
    expect(命令[1]).toMatchObject({ type: "goal/stop", threadId: "thread" });
    await expect(调用.运行目标({ threadId: "thread", cwd: "." })).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    协议.close();
    输出.end();
  });

  it("同一线程不能重复跟踪且可重试错误不结束目标", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    const 错误: unknown[] = [];
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: ".", onCodexError: (事件) => { 错误.push(事件); } });
    await expect(调用.运行目标({ threadId: "thread", cwd: "." })).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_BUSY" });
    await new Promise((完成) => setImmediate(完成));
    const 发送 = (event: unknown) => 输出.write(`${JSON.stringify({ type: "goal/event", operationId: 命令[0]?.operationId, threadId: "thread", event })}\n`);
    发送({ type: "retryableError", params: { threadId: "thread", error: { message: "temporary" }, willRetry: true } });
    发送({ type: "result", result: { threadId: "thread", text: "完成", status: "completed" } });
    expect(await 结果).toMatchObject({ status: "completed" });
    expect(错误).toHaveLength(1);
    expect(命令).toHaveLength(1);
    协议.close();
    输出.end();
  });

  it("保留 Rust 报告的结果未知错误", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    const 错误: unknown[] = [];
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: ".", onCodexError: (事件) => { 错误.push(事件); } });
    await new Promise((完成) => setImmediate(完成));
    输出.write(`${JSON.stringify({ type: "goal/event", operationId: 命令[0]?.operationId, threadId: "thread", event: { type: "upstreamError", code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN", message: "Goal preparation failed; outcome is unknown" } })}\n`);
    await expect(结果).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN", message: "Goal preparation failed; outcome is unknown" });
    await expect(调用.运行目标({ threadId: "thread", cwd: "." })).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
    await new Promise((完成) => setImmediate(完成));
    expect(错误).toMatchObject([{ threadId: "thread", message: "Goal preparation failed; outcome is unknown" }]);
    协议.close();
    输出.end();
  });

  it("收到结果后断线仍等待已排队回调", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    let 放行!: () => void;
    const 等待 = new Promise<void>((完成) => { 放行 = 完成; });
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: ".", onAgentMessage: () => 等待 });
    await new Promise((完成) => setImmediate(完成));
    const 发送 = (event: unknown) => 输出.write(`${JSON.stringify({ type: "goal/event", operationId: 命令[0]?.operationId, threadId: "thread", event })}\n`);
    发送({ type: "message", itemId: "item", text: "hello" });
    发送({ type: "result", result: { threadId: "thread", text: "hello", status: "completed" } });
    await new Promise((完成) => setImmediate(完成));
    协议.close();
    放行();
    expect(await 结果).toMatchObject({ text: "hello", status: "completed" });
    输出.end();
  });

  it("终态后忽略用量积压并保留此前排队的回调", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    let 放行!: () => void;
    const 等待 = new Promise<void>((完成) => { 放行 = 完成; });
    const 用量: number[] = [];
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: ".", onAgentMessage: () => 等待, onTokenUsage: (事件) => { 用量.push(事件.totalTokens); } });
    await new Promise((完成) => setImmediate(完成));
    const 发事件 = (event: unknown) => 输出.write(`${JSON.stringify({ type: "goal/event", operationId: 命令[0]?.operationId, threadId: "thread", event })}\n`);
    const 发用量 = (总量: number, 补充 = "") => 输出.write(`${JSON.stringify({ type: "upstream", message: { method: "thread/tokenUsage/updated", params: { threadId: "thread", tokenUsage: { total: { totalTokens: 总量 } }, 补充 } } })}\n`);
    发事件({ type: "message", itemId: "item", text: "hello" });
    发用量(1);
    发事件({ type: "result", result: { threadId: "thread", text: "hello", status: "completed" } });
    发用量(2, "x".repeat(4 * 1024 * 1024));
    发用量(3, "x".repeat(4 * 1024 * 1024));
    await new Promise((完成) => setImmediate(完成));
    放行();
    expect(await 结果).toMatchObject({ status: "completed", text: "hello" });
    expect(用量).toEqual([1]);
    expect(命令).toHaveLength(1);
    协议.close();
    输出.end();
  });

  it("失败不等待挂起回调且不执行已排队的用量回调", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    let 放行!: () => void;
    const 等待 = new Promise<void>((完成) => { 放行 = 完成; });
    let 用量调用 = 0;
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: ".", onAgentMessage: () => 等待, onTokenUsage: () => { 用量调用++; } });
    const 拒绝 = expect(结果).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_FAILED" });
    await new Promise((完成) => setImmediate(完成));
    const 发送 = (event: unknown) => 输出.write(`${JSON.stringify({ type: "goal/event", operationId: 命令[0]?.operationId, threadId: "thread", event })}\n`);
    发送({ type: "message", itemId: "item", text: "hello" });
    输出.write(`${JSON.stringify({ type: "upstream", message: { method: "thread/tokenUsage/updated", params: { threadId: "thread", tokenUsage: { total: { totalTokens: 3 } } } } })}\n`);
    发送({ type: "failure", code: "CODEX_THREAD_GOAL_FAILED" });
    await 拒绝;
    放行();
    await new Promise((完成) => setImmediate(完成));
    expect(用量调用).toBe(0);
    协议.close();
    输出.end();
  });

  it("缓慢回调的积压超出字节预算时停止跟踪", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 命令: Record<string, unknown>[] = [];
    输入.on("data", (块) => 命令.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    let 调用!: 原生目标调用;
    const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: (事件) => 调用.处理事件(事件) }
    });
    调用 = new 原生目标调用(传输, 协议);
    协议.start();
    let 放行!: () => void;
    const 等待 = new Promise<void>((完成) => { 放行 = 完成; });
    const 结果 = 调用.运行目标({ threadId: "thread", cwd: ".", onAgentMessage: () => 等待 });
    const 拒绝 = expect(结果).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_BACKLOG" });
    await new Promise((完成) => setImmediate(完成));
    const 信封 = { type: "goal/event", operationId: 命令[0]?.operationId, threadId: "thread", event: { type: "message", itemId: "item", text: "a".repeat(4 * 1024 * 1024) } };
    输出.write(`${JSON.stringify(信封)}\n`);
    输出.write(`${JSON.stringify(信封)}\n`);
    await 拒绝;
    放行();
    协议.close();
    输出.end();
  });
});
