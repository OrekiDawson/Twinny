import { PassThrough } from "node:stream";
import { describe, expect, it } from "vitest";
import { CodexProtocolClient } from "./protocol.js";
import { 原生桥接传输 } from "./原生桥接传输.js";
import { 原生恢复IPC } from "./原生恢复IPC.js";

function 环境() {
  const 输出 = new PassThrough();
  const 输入 = new PassThrough();
  const 命令: Record<string, unknown>[] = [];
  输入.on("data", (chunk) => 命令.push(JSON.parse(chunk.toString())));
  const 传输 = new 原生桥接传输(输出, 输入);
  let 客户端!: 原生恢复IPC;
  const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
    bridgeControl: { method: 传输.控制方法, onEvent: (event) => 客户端.处理事件(event) }
  });
  客户端 = new 原生恢复IPC(传输, 协议, "thread");
  协议.start();
  const 帧 = (value: Record<string, unknown>) => 输出.write(`${JSON.stringify({ operationId: 客户端.操作, threadId: "thread", ...value })}\n`);
  const 清理 = () => { 客户端.关闭(); 协议.close(); 输出.end(); };
  return { 客户端, 协议, 命令, 帧, 清理 };
}

async function 启动(e: ReturnType<typeof 环境>) {
  const 开始 = e.客户端.开始(1000);
  expect(e.命令[0]).toMatchObject({ type: "goal/start", action: { type: "recover" }, completionTimeoutMs: 0 });
  e.帧({ type: "goal/started" });
  await 开始;
}

describe("原生恢复 IPC 薄客户端", () => {
  it("按操作、线程、请求和命令关联响应，并保留事件流顺序", async () => {
    const e = 环境();
    try {
      await 启动(e);
      const a = e.客户端.请求("thread/goal/get", { threadId: "thread" }, 1000);
      const b = e.客户端.开始激活();
      const idA = e.命令[1].requestId;
      const idB = e.命令[2].requestId;
      expect(idA).not.toBe(idB);
      e.帧({ type: "goal/recoveryResponse", threadId: "other", requestId: idA, command: "goal/recoveryRequest", result: { wrong: true } });
      e.帧({ type: "goal/recoveryResponse", requestId: idB, command: "goal/recoveryBegin", result: {} });
      e.帧({ type: "goal/recoveryResponse", requestId: idA, command: "goal/recoveryRequest", result: { goal: null } });
      await expect(b).resolves.toEqual({});
      await expect(a).resolves.toEqual({ goal: null });
    } finally { e.清理(); }
  });

  it("显式失权或停止不丢弃已发请求的结果，且拒绝新操作", async () => {
    for (const 模式 of ["失权", "停止"] as const) {
      const e = 环境();
      try {
        await 启动(e);
        const pending = e.客户端.请求("thread/goal/get", { threadId: "thread" }, 1000);
        const pendingResult = expect(pending).rejects.toMatchObject({ code: "GOAL_RECOVERY_LEASE_LOST" });
        const end = 模式 === "失权" ? e.客户端.失权() : e.客户端.停止();
        await expect(e.客户端.就绪()).rejects.toMatchObject({ code: "GOAL_RECOVERY_UNAVAILABLE" });
        e.帧({ type: "goal/recoveryResponse", requestId: e.命令[1].requestId, command: "goal/recoveryRequest", error: { code: "GOAL_RECOVERY_LEASE_LOST", message: "remote secret" } });
        if (模式 === "失权") e.帧({ type: "goal/recoveryResponse", requestId: e.命令[2].requestId, command: "goal/recoveryLeaseLost", result: { tracked: true } });
        else e.帧({ type: "goal/stopped", tracked: true });
        await pendingResult;
        await expect(end).resolves.toEqual(模式 === "失权" ? { tracked: true } : true);
      } finally { e.清理(); }
    }
  });

  it("关闭时拒绝等待中的请求，错误不包含上游消息", async () => {
    const e = 环境();
    try {
      await 启动(e);
      const failed = e.客户端.请求("thread/goal/get", { threadId: "thread" }, 1000);
      const failedCheck = expect(failed).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_FAILED", message: "Recovery request failed" });
      e.帧({ type: "goal/recoveryResponse", requestId: e.命令[1].requestId, command: "goal/recoveryRequest", error: { code: "CODEX_THREAD_GOAL_FAILED", message: "secret" } });
      await failedCheck;
      const pending = e.客户端.就绪();
      const closedCheck = expect(pending).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
      e.客户端.关闭();
      await closedCheck;
    } finally { e.清理(); }
  });
});
