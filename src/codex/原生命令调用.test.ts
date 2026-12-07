import { PassThrough } from "node:stream";
import { describe, expect, it, vi } from "vitest";
import { 原生桥接传输 } from "./原生桥接传输.js";
import { 原生命令调用 } from "./原生命令调用.js";

describe("原生命令调用", () => {
  it("按请求编号解析 Rust 返回的 Kody 命令", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 已写入: Record<string, unknown>[] = [];
    输入.on("data", (块) => 已写入.push(JSON.parse(块.toString())));
    const 传输 = new 原生桥接传输(输出, 输入);
    const 调用 = new 原生命令调用(传输);
    const 结果 = 调用.解析("/kody status --pr 63");
    const requestId = 已写入[0]!.requestId;
    expect(已写入[0]).toMatchObject({
      type: "command/parse",
      input: "/kody status --pr 63"
    });
    expect(调用.处理事件({
      type: "command/parseResponse",
      requestId: "other",
      result: { command: { namespace: "kody", command: { action: "status" } } }
    })).toBe(true);
    expect(调用.处理事件({
      type: "command/parseResponse",
      requestId,
      result: { command: { namespace: "kody", command: { action: "status", target: { pullRequest: 63 } } } }
    })).toBe(true);
    await expect(结果).resolves.toMatchObject({
      namespace: "kody",
      command: { action: "status", target: { pullRequest: 63 } }
    });
    输出.end();
  });

  it("拒绝无效响应和超时，并在关闭时回收等待", async () => {
    vi.useFakeTimers();
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 已写入: Record<string, unknown>[] = [];
    输入.on("data", (块) => 已写入.push(JSON.parse(块.toString())));
    const 调用 = new 原生命令调用(new 原生桥接传输(输出, 输入));
    try {
      const 无效 = 调用.解析("/kody help", 1_000);
      调用.处理事件({ type: "command/parseResponse", requestId: 已写入[0]!.requestId, result: {} });
      await expect(无效).rejects.toMatchObject({ code: "COMMAND_PROTOCOL_INVALID" });
      const 超时 = 调用.解析("/kody status", 1_000);
      const 超时检查 = expect(超时).rejects.toMatchObject({ code: "COMMAND_TIMEOUT" });
      await vi.advanceTimersByTimeAsync(1_000);
      await 超时检查;
      const 关闭 = 调用.解析("/kody sync", 1_000);
      const 关闭检查 = expect(关闭).rejects.toMatchObject({ code: "COMMAND_UNAVAILABLE" });
      调用.关闭();
      await 关闭检查;
    } finally {
      输出.end();
      vi.useRealTimers();
    }
  });
});
