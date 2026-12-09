import { spawn } from "node:child_process";
import { once } from "node:events";
import { PassThrough, Writable } from "node:stream";
import { describe, expect, it, vi } from "vitest";
import { 原生桥接传输, 发送原生命令 } from "./原生桥接传输.js";
import { CodexProtocolClient } from "./protocol.js";

async function 在期限内<T>(任务: Promise<T>, 毫秒: number): Promise<T> {
  let 定时器: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([任务, new Promise<never>((_, 拒绝) => {
      定时器 = setTimeout(() => 拒绝(new Error("等待子进程测试超时")), 毫秒);
    })]);
  } finally {
    clearTimeout(定时器);
  }
}

function 命令夹具(输出: PassThrough, 输入: Writable) {
  const 传输 = new 原生桥接传输(输出, 输入);
  const 协议 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
    bridgeControl: { method: 传输.控制方法, onEvent: () => {} }
  });
  协议.start();
  return {
    传输,
    执行: (...参数: [string, string, number, "host" | "guest"]) => 发送原生命令(协议, 传输, ...参数),
    回复: (消息: Record<string, unknown>) => 输出.write(
      `${JSON.stringify({ method: 传输.控制方法, params: 消息 })}\n`
    ),
    关闭: () => 协议.close()
  };
}

describe("原生桥接传输", () => {
  it("封装请求并让协议客户端按顺序交付跨块响应和控制事件", async () => {
    const 上游输出 = new PassThrough();
    const 上游输入 = new PassThrough();
    const 已写入: Array<{ ticket?: number; message?: { id: string } }> = [];
    上游输入.on("data", (块) => 已写入.push(JSON.parse(块.toString())));
    const 标识 = "a2".repeat(16);
    const 传输 = new 原生桥接传输(上游输出, 上游输入, 标识);
    const 顺序: string[] = [];
    const 客户端 = new CodexProtocolClient(传输.协议输入, 传输.协议输出, {
      bridgeControl: { method: 传输.控制方法, onEvent: () => 顺序.push("goal") }
    });
    客户端.on("notification", () => 顺序.push("turn"));
    客户端.on("response", () => 顺序.push("response"));
    客户端.start();
    const 结果 = 客户端.request("initialize");
    await 传输.发送控制({ type: "goal/start", operationId: "one" });
    expect(已写入).toEqual([
      { type: "sendCancelable", ticket: expect.any(Number), message: { id: expect.any(String), method: "initialize" } },
      { type: "goal/start", operationId: "one" }
    ]);
    const 行 = Buffer.from(JSON.stringify({
      id: 已写入[0]!.message!.id,
      result: { text: "中文" },
      [`__twinny_ticket_${标识}`]: 已写入[0]!.ticket,
    }) + "\n");
    const 分界 = 行.indexOf(Buffer.from("中")) + 1;
    上游输出.write('{"method":"turn/started","params":{}}\n');
    上游输出.write(行.subarray(0, 分界));
    上游输出.write(行.subarray(分界));
    上游输出.end(JSON.stringify({ method: 传输.控制方法, params: { type: "goal/started", operationId: "one" } }) + "\n");
    await expect(结果).resolves.toEqual({ text: "中文" });
    await 客户端.waitForDrain();
    expect(顺序).toEqual(["turn", "response", "goal"]);
  });

  it.each(["过长", "缺少换行", "无效 JSON"])("拒绝原生协议帧异常并关闭请求流 (%s)", async (情况) => {
    const 上游输出 = new PassThrough();
    const 传输 = new 原生桥接传输(上游输出, new PassThrough());
    const 客户端 = new CodexProtocolClient(传输.协议输入, 传输.协议输出);
    客户端.start();
    const 请求 = 客户端.request("initialize");
    const 已拒绝 = expect(请求).rejects.toMatchObject({ code: "CODEX_PROTOCOL_READ_ERROR" });
    const 输出 = 情况 === "过长"
      ? Buffer.alloc(8 * 1024 * 1024 + 1, 120)
      : Buffer.from(情况 === "缺少换行" ? '{"method":"uncommitted"}' : '{"syntheticSecret":"private"\n');
    if (情况 === "过长") {
      for (let offset = 0; offset < 输出.length; offset += 64 * 1024) {
        上游输出.write(输出.subarray(offset, offset + 64 * 1024));
      }
      上游输出.end();
    } else 上游输出.end(输出);
    await 已拒绝;
    await expect(客户端.waitForDrain()).rejects.toMatchObject({ code: "CODEX_PROTOCOL_READ_ERROR" });
  });

  it("Kody 原生命令按请求编号关联 Rust 响应", async () => {
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 已写入: Record<string, unknown>[] = [];
    输入.on("data", (块) => 已写入.push(JSON.parse(块.toString())));
    const 调用 = 命令夹具(输出, 输入);
    await expect(调用.执行("/kody status", "C:/work", 25_000, undefined as never))
      .rejects.toMatchObject({ code: "COMMAND_INVALID_ARGUMENT" });
    await expect(调用.执行("/kody status", "C:/work", 120_001, "host"))
      .rejects.toMatchObject({ code: "COMMAND_INVALID_ARGUMENT" });
    expect(已写入).toHaveLength(0);
    const 开始 = Date.now();
    const 结果 = 调用.执行("/kody status --pr 63", "C:/work", 120_000, "host");
    const 请求编号 = 已写入[0]!.requestId;
    expect(已写入[0]).toMatchObject({
      type: "command/execute",
      input: "/kody status --pr 63",
      cwd: "C:/work",
      actorProfile: "host",
      deadlineEpochMs: expect.any(Number),
      reviewStartDeadlineEpochMs: expect.any(Number)
    });
    expect(已写入[0]!.reviewStartDeadlineEpochMs).toBeLessThanOrEqual(Number(已写入[0]!.deadlineEpochMs));
    expect(已写入[0]!.deadlineEpochMs).toBeGreaterThanOrEqual(开始 + 120_000);
    调用.回复({
      type: "command/executeResponse",
      requestId: "other",
      result: { ok: true }
    });
    输出.write(JSON.stringify({ id: 请求编号, result: { display: "原始上游响应" } }) + "\n");
    调用.回复({
      type: "command/executeResponse",
      requestId: 请求编号,
      result: { status: "current", pullRequest: { number: 63 }, display: "Kody 状态" }
    });
    await expect(结果).resolves.toMatchObject({ status: "current", pullRequest: { number: 63 } });
    输出.end();
  });

  it("Kody 原生命令拒绝无效响应和超时并回收等待", async () => {
    vi.useFakeTimers();
    const 输出 = new PassThrough();
    const 输入 = new PassThrough();
    const 已写入: Record<string, unknown>[] = [];
    输入.on("data", (块) => 已写入.push(JSON.parse(块.toString())));
    const 调用 = 命令夹具(输出, 输入);
    try {
      const 无效 = 调用.执行("/kody help", "C:/work", 1_000, "guest");
      调用.回复({ type: "command/executeResponse", requestId: 已写入[0]!.requestId, result: "invalid" });
      await expect(无效).rejects.toMatchObject({ code: "COMMAND_OUTCOME_UNKNOWN" });
      const 空结果 = 调用.执行("/kody review", "C:/work", 1_000, "host");
      调用.回复({ type: "command/executeResponse", requestId: 已写入[1]!.requestId, result: {} });
      await expect(空结果).rejects.toMatchObject({ code: "COMMAND_OUTCOME_UNKNOWN" });
      const 冲突响应 = 调用.执行("/kody review", "C:/work", 1_000, "host");
      调用.回复({ type: "command/executeResponse", requestId: 已写入[2]!.requestId,
        result: { display: "已提交" }, error: { code: "COMMAND_UNAVAILABLE", message: "unavailable" } });
      await expect(冲突响应).rejects.toMatchObject({ code: "COMMAND_OUTCOME_UNKNOWN" });
      const 延迟响应 = 调用.执行("/kody review", "C:/work", 1_000, "host");
      await vi.advanceTimersByTimeAsync(1_000);
      调用.回复({ type: "command/executeResponse", requestId: 已写入[3]!.requestId,
        error: { code: "COMMAND_OUTCOME_UNKNOWN", message: "write outcome unknown" } });
      await expect(延迟响应).rejects.toMatchObject({ code: "COMMAND_OUTCOME_UNKNOWN", message: "write outcome unknown" });
      const 超时 = 调用.执行("/kody status", "C:/work", 1_000, "guest");
      const 超时检查 = expect(超时).rejects.toMatchObject({ code: "COMMAND_OUTCOME_UNKNOWN" });
      await vi.advanceTimersByTimeAsync(3_000);
      await 超时检查;
      const 关闭 = 调用.执行("/kody sync", "C:/work", 1_000, "guest");
      const 关闭检查 = expect(关闭).rejects.toMatchObject({ code: "COMMAND_OUTCOME_UNKNOWN" });
      调用.关闭();
      await 关闭检查;
    } finally {
      输出.end();
      vi.useRealTimers();
    }
  });

  it("发送失败时保守报告命令结果未知", async () => {
    const 调用 = 命令夹具(new PassThrough(), new PassThrough());
    vi.spyOn(调用.传输, "发送控制").mockRejectedValue(new Error("write failed"));
    await expect(调用.执行("/kody review", "C:/work", 1_000, "host"))
      .rejects.toMatchObject({ code: "COMMAND_OUTCOME_UNKNOWN" });
  });

  it("桥接写入前拒绝时报告命令未派发", async () => {
    const 输入 = new PassThrough();
    输入.end();
    const 写入 = vi.spyOn(输入, "write");
    const 调用 = 命令夹具(new PassThrough(), 输入);
    await expect(调用.执行("/kody review", "C:/work", 1_000, "host"))
      .rejects.toMatchObject({ code: "COMMAND_UNAVAILABLE" });
    expect(写入).not.toHaveBeenCalled();
  });

  it("输入积压超限时拒绝派发命令", async () => {
    const 输入 = new Writable({ write: (_块, _编码, _完成) => {} });
    输入.write(Buffer.alloc(8 * 1024 * 1024));
    const 写入 = vi.spyOn(输入, "write");
    const 调用 = 命令夹具(new PassThrough(), 输入);
    await expect(调用.执行("/kody review", "C:/work", 1_000, "host"))
      .rejects.toMatchObject({ code: "COMMAND_UNAVAILABLE" });
    expect(写入).not.toHaveBeenCalled();
    输入.destroy();
  });
});

describe("原生桥接协议流", () => {
  it("协议客户端逐帧消费总量超过 8 MiB 的有效批次", async () => {
    const 输出 = new PassThrough();
    const 传输 = new 原生桥接传输(输出, new PassThrough());
    const 客户端 = new CodexProtocolClient(传输.协议输入, 传输.协议输出);
    const 方法: string[] = [];
    客户端.on("notification", (消息) => 方法.push(消息.method));
    客户端.start();
    const 内容 = "x".repeat(3 * 1024 * 1024);
    const 帧 = [1, 2, 3].map((编号) =>
      JSON.stringify({ method: `message/${编号}`, params: { 内容 } }) + "\n"
    );
    输出.end(帧.join(""));
    await 客户端.waitForDrain();
    expect(方法).toEqual(["message/1", "message/2", "message/3"]);
  });

  it("真实子进程 stdout 在背压和 EOF 后保留消息顺序", async () => {
    const script = `const f = i => JSON.stringify({id:i,text:'x'.repeat(256*1024)})+'\\n'; for(let i=0;i<40;i++) process.stdout.write(f(i));`;
    const child = spawn(process.execPath, ["-e", script], { stdio: ["pipe", "pipe", "pipe"], windowsHide: true });
    const exited = once(child, "exit");
    const transport = new 原生桥接传输(child.stdout, child.stdin);
    try {
      const parts = await 在期限内((async () => {
        const collected: Buffer[] = [];
        for await (const part of transport.协议输入) collected.push(Buffer.from(part));
        return collected;
      })(), 10000);
      const messages = Buffer.concat(parts).toString().trimEnd().split("\n").map((line) => JSON.parse(line));
      expect(messages.map((message) => message.id)).toEqual(Array.from({ length: 40 }, (_, i) => i));
      expect(messages.every((message) => message.text.length === 256 * 1024)).toBe(true);
      expect((await 在期限内(exited, 10000))[0]).toBe(0);
    } finally {
      transport.协议输入.destroy();
      child.stdin.destroy();
      child.stdout.destroy();
      child.stderr.destroy();
      if (child.exitCode === null && child.signalCode === null) child.kill();
    }
  }, 30000);
});
