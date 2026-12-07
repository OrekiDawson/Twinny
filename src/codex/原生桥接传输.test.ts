import { PassThrough } from "node:stream";
import { describe, expect, it, vi } from "vitest";
import { 原生桥接传输, 原生命令调用 } from "./原生桥接传输.js";
import { CodexProtocolClient } from "./protocol.js";

describe("原生桥接传输", () => {
  it("封装协议请求并按顺序转发响应和控制事件", async () => {
    const 上游输出 = new PassThrough();
    const 上游输入 = new PassThrough();
    const 已写入: string[] = [];
    const 协议: string[] = [];
    上游输入.on("data", (块) => 已写入.push(块.toString()));
    const 传输 = new 原生桥接传输(上游输出, 上游输入);
    传输.协议输入.on("data", (块) => 协议.push(块.toString()));
    传输.协议输出.write('{"id":"client","method":"initialize"}\n');
    await 传输.发送控制({ type: "goal/start", operationId: "one" });
    expect(已写入.map((行) => JSON.parse(行))).toEqual([
      { type: "sendCancelable", ticket: expect.any(Number), message: { id: "client", method: "initialize" } },
      { type: "goal/start", operationId: "one" }
    ]);
    const 行 = Buffer.from('{"type":"upstream","message":{"id":"client","result":{"text":"中文"}}}\n');
    const 分界 = 行.indexOf(Buffer.from("中")) + 1;
    上游输出.write(行.subarray(0, 分界));
    上游输出.write(行.subarray(分界));
    上游输出.write('{"type":"goal/started","operationId":"one"}\n');
    expect(协议.map((项) => JSON.parse(项))).toEqual([
      { id: "client", result: { text: "中文" } },
      { method: 传输.控制方法, params: { type: "goal/started", operationId: "one" } }
    ]);
    上游输出.end();
  });

  it("消费端变慢时保留全部有序消息并等待排空", async () => {
    const 上游输出 = new PassThrough();
    const 传输 = new 原生桥接传输(上游输出, new PassThrough());
    const 行 = Array.from({ length: 512 }, (_, id) => JSON.stringify({ type: "upstream", message: { id, text: "x".repeat(100) } }) + "\n").join("");
    上游输出.end(行);
    const 块: Buffer[] = [];
    for await (const 项 of 传输.协议输入) 块.push(Buffer.from(项));
    const 消息 = Buffer.concat(块).toString("utf8").trim().split("\n").map((项) => JSON.parse(项));
    expect(消息.map((项) => 项.id)).toEqual(Array.from({ length: 512 }, (_, id) => id));
  });

  it("背压期间保留的数据不受上游复用缓冲区影响", async () => {
    const 上游输出 = new PassThrough();
    const 传输 = new 原生桥接传输(上游输出, new PassThrough());
    const 行 = Array.from({ length: 512 }, (_, id) => JSON.stringify({ type: "upstream", message: { id, text: "x".repeat(100) } }) + "\n").join("");
    const 块 = Buffer.from(行);
    上游输出.write(块);
    块.fill(120);
    上游输出.end();
    const 已读: Buffer[] = [];
    for await (const 项 of 传输.协议输入) 已读.push(Buffer.from(项));
    const 消息 = Buffer.concat(已读).toString("utf8").trim().split("\n").map((项) => JSON.parse(项));
    expect(消息.map((项) => 项.id)).toEqual(Array.from({ length: 512 }, (_, id) => id));
  });

  it("按块接收大帧并保留同一块后续消息", async () => {
    const 上游输出 = new PassThrough();
    const 传输 = new 原生桥接传输(上游输出, new PassThrough());
    const 消息: unknown[] = [];
    传输.协议输入.on("data", (块) => 消息.push(JSON.parse(块.toString())));
    const 内容 = "x".repeat(7 * 1024 * 1024);
    const 帧 = Buffer.from(JSON.stringify({ type: "upstream", message: { method: "large", params: { 内容 } } }) + "\n" + JSON.stringify({ type: "upstream", message: { method: "next" } }) + "\n");
    for (let 位置 = 0; 位置 < 帧.length; 位置 += 64 * 1024) 上游输出.write(帧.subarray(位置, 位置 + 64 * 1024));
    上游输出.end();
    expect(消息).toEqual([{ method: "large", params: { 内容 } }, { method: "next" }]);
  });

  it("跨块的未完成帧超限时关闭传输", async () => {
    const 上游输出 = new PassThrough();
    const 传输 = new 原生桥接传输(上游输出, new PassThrough());
    const 失败 = new Promise<Error>((完成) => 传输.协议输入.once("error", 完成));
    传输.协议输出.on("error", () => undefined);
    const 块 = Buffer.alloc(64 * 1024, 120);
    for (let 计数 = 0; 计数 < 129; 计数++) 上游输出.write(块);
    expect((await 失败).message).toBe("invalid or unavailable bridge stream");
  });

  it("未完成帧不受上游缓冲区复用影响", () => {
    const 上游输出 = new PassThrough();
    const 传输 = new 原生桥接传输(上游输出, new PassThrough());
    const 消息: unknown[] = [];
    传输.协议输入.on("data", (块) => 消息.push(JSON.parse(块.toString())));
    const 前半 = Buffer.from('{"type":"upstream","message":{"method":"');
    上游输出.write(前半);
    前半.fill(120);
    上游输出.end('ready"}}\n');
    expect(消息).toEqual([{ method: "ready" }]);
  });

  it("拒绝不完整的信封而不把原文写入错误", async () => {
    const 上游输出 = new PassThrough();
    const 上游输入 = new PassThrough();
    const 传输 = new 原生桥接传输(上游输出, 上游输入);
    const 失败 = new Promise<Error>((完成) => 传输.协议输入.once("error", 完成));
    传输.协议输出.on("error", () => undefined);
    上游输出.end('{"secret":"private"');
    expect((await 失败).message).toBe("invalid or unavailable bridge stream");
  });

  it("协议通知先于后续控制结果分发", async () => {
    const 上游输出 = new PassThrough();
    const 传输 = new 原生桥接传输(上游输出, new PassThrough());
    const 顺序: string[] = [];
    const 客户端 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: () => 顺序.push("goal") }
    });
    客户端.on("notification", () => 顺序.push("turn"));
    客户端.start();
    上游输出.write('{"type":"upstream","message":{"method":"turn/started","params":{}}}\n{"type":"goal/event","event":{"type":"result"}}\n');
    上游输出.end();
    await 客户端.waitForClose();
    expect(顺序).toEqual(["turn", "goal"]);
  });

  it("Kody 原生命令按请求编号关联 Rust 响应", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 已写入: Record<string, unknown>[] = [];
    输入.on("data", (块) => 已写入.push(JSON.parse(块.toString())));
    const 调用 = new 原生命令调用(new 原生桥接传输(输出, 输入));
    await expect(调用.执行("/kody status", "C:/work", 25_000, undefined as never))
      .rejects.toMatchObject({ code: "COMMAND_INVALID_ARGUMENT" });
    expect(已写入).toHaveLength(0);
    const 结果 = 调用.执行("/kody status --pr 63", "C:/work", 25_000, "host");
    const 请求编号 = 已写入[0]!.requestId;
    expect(已写入[0]).toMatchObject({
      type: "command/execute",
      input: "/kody status --pr 63",
      cwd: "C:/work",
      actorProfile: "host",
      deadlineEpochMs: expect.any(Number)
    });
    expect(调用.处理事件({
      type: "command/executeResponse",
      requestId: "other",
      result: { ok: true }
    })).toBe(true);
    expect(调用.处理事件({
      type: "command/executeResponse",
      requestId: 请求编号,
      result: { status: "current", pullRequest: { number: 63 } }
    })).toBe(true);
    await expect(结果).resolves.toMatchObject({ status: "current", pullRequest: { number: 63 } });
    输出.end();
  });

  it("Kody 原生命令拒绝无效响应和超时并回收等待", async () => {
    vi.useFakeTimers();
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 已写入: Record<string, unknown>[] = [];
    输入.on("data", (块) => 已写入.push(JSON.parse(块.toString())));
    const 调用 = new 原生命令调用(new 原生桥接传输(输出, 输入));
    try {
      const 无效 = 调用.执行("/kody help", "C:/work", 1_000, "guest");
      调用.处理事件({ type: "command/executeResponse", requestId: 已写入[0]!.requestId, result: "invalid" });
      await expect(无效).rejects.toMatchObject({ code: "COMMAND_PROTOCOL_INVALID" });
      const 超时 = 调用.执行("/kody status", "C:/work", 1_000, "guest");
      const 超时检查 = expect(超时).rejects.toMatchObject({ code: "COMMAND_TIMEOUT" });
      await vi.advanceTimersByTimeAsync(1_000);
      await 超时检查;
      const 关闭 = 调用.执行("/kody sync", "C:/work", 1_000, "guest");
      const 关闭检查 = expect(关闭).rejects.toMatchObject({ code: "COMMAND_UNAVAILABLE" });
      调用.关闭();
      await 关闭检查;
    } finally {
      输出.end();
      vi.useRealTimers();
    }
  });
});
