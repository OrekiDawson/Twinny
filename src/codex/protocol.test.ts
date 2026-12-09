import { PassThrough } from "node:stream";
import { describe, expect, it, vi } from "vitest";
import { TWINNY_VERSION } from "../version.js";
import { CodexProtocolClient, createInitializeParams } from "./protocol.js";

describe("CodexProtocolClient", () => {
  it("原生命令同步抛错后释放名额，关停拥有独立回执名额", async () => {
    const 输入 = new PassThrough();
    const 协议 = new CodexProtocolClient(输入, new PassThrough(), {
      bridgeControl: { method: "bridge/control", onEvent: vi.fn() }
    });
    协议.start();
    const 执行 = (send: (id: string) => Promise<void>) => 协议.request("command/execute", undefined, {
      timeoutMs: 0, control: { response: "command/executeResponse", send }
    });
    await expect(执行(() => { throw new Error("sync"); }))
      .rejects.toMatchObject({ code: "COMMAND_OUTCOME_UNKNOWN" });
    const 在途 = Array.from({ length: 64 }, () => 执行(async () => undefined));
    const 等待拒绝 = Promise.allSettled(在途);
    await expect(执行(async () => undefined)).rejects.toMatchObject({ code: "COMMAND_BUSY" });
    await expect(协议.request("command/drain", undefined, {
      timeoutMs: 0,
      control: { response: "command/drainResponse", send: async (requestId) => {
        输入.write(JSON.stringify({
          method: "bridge/control", params: { type: "command/drainResponse", requestId, drained: true }
        }) + "\n");
      } }
    })).resolves.toMatchObject({ drained: true });
    协议.close();
    expect((await 等待拒绝).every((结果) => 结果.status === "rejected")).toBe(true);
    输入.end();
    await 协议.waitForDrain();
  });

  it("读取循环未启动时不声称已排空", async () => {
    const protocol = new CodexProtocolClient(new PassThrough(), new PassThrough());
    await expect(protocol.waitForDrain()).rejects.toMatchObject({ code: "CODEX_PROTOCOL_NOT_STARTED" });
  });

  it("本地关闭后读取失败不能被当作已排空", async () => {
    const readable = new PassThrough();
    const protocol = new CodexProtocolClient(readable, new PassThrough());
    protocol.start();
    protocol.close();
    readable.destroy(new Error("read failed"));
    await expect(protocol.waitForDrain()).rejects.toMatchObject({ code: "CODEX_PROTOCOL_READ_ERROR" });
  });

  it("本地关闭后仅继续分发桥接清理状态直到流排空", async () => {
    const readable = new PassThrough();
    const 控制事件 = vi.fn();
    const 通知 = vi.fn();
    const protocol = new CodexProtocolClient(readable, new PassThrough(), {
      bridgeControl: { method: "bridge/control", onEvent: 控制事件 }
    });
    protocol.on("notification", 通知);
    protocol.start();
    protocol.close();
    readable.write(`${JSON.stringify({ method: "bridge/control", params: { type: "goal/event" } })}\n`);
    readable.write(`${JSON.stringify({ method: "turn/started", params: {} })}\n`);
    readable.end(`${JSON.stringify({ method: "bridge/control", params: { type: "cleanup", status: "unknown", code: "PROCESS_CLEANUP_UNKNOWN" } })}\n`);
    await protocol.waitForDrain();
    expect(控制事件).toHaveBeenCalledOnce();
    expect(控制事件).toHaveBeenCalledWith({ type: "cleanup", status: "unknown", code: "PROCESS_CLEANUP_UNKNOWN" });
    expect(通知).not.toHaveBeenCalled();
    await expect(protocol.request("next")).rejects.toMatchObject({ code: "CODEX_PROTOCOL_CLOSED" });
  });

  it("does not close the connection when one request cannot be serialized", async () => {
    const readable = new PassThrough();
    const protocol = new CodexProtocolClient(readable, new PassThrough(), { requestTimeoutMs: 0 });
    protocol.start();
    const first = protocol.request("one");
    await expect(protocol.request("invalid", { value: 1n })).rejects.toMatchObject({
      code: "CODEX_PROTOCOL_SERIALIZATION_ERROR"
    });
    readable.write(JSON.stringify({ id: "twinny-1", result: "ok" }) + "\n");
    await expect(first).resolves.toBe("ok");
    readable.end();
    await protocol.waitForClose();
  });

  it("closes the protocol and rejects future requests when the read stream fails", async () => {
    const readable = new PassThrough();
    const writable = new PassThrough();
    const protocol = new CodexProtocolClient(readable, writable, { requestTimeoutMs: 0 });
    const errors = vi.fn();
    const closed = vi.fn();
    protocol.on("error", errors);
    protocol.on("close", closed);
    protocol.start();
    const pending = expect(protocol.request("one")).rejects.toMatchObject({ code: "CODEX_PROTOCOL_READ_ERROR" });
    readable.destroy(new Error("read failed"));
    await pending;
    await protocol.waitForClose();
    await expect(protocol.request("two")).rejects.toMatchObject({ code: "CODEX_PROTOCOL_CLOSED" });
    expect(errors).toHaveBeenCalledTimes(1);
    expect(closed).toHaveBeenCalledTimes(1);
  });

  it("distinguishes a message handler failure from a stream failure", async () => {
    const readable = new PassThrough();
    const protocol = new CodexProtocolClient(readable, new PassThrough(), { requestTimeoutMs: 0 });
    const errors = vi.fn();
    protocol.on("error", errors);
    protocol.on("notification", () => { throw new Error("handler failed"); });
    protocol.start();
    const pending = expect(protocol.request("one")).rejects.toMatchObject({ code: "CODEX_PROTOCOL_CALLBACK_ERROR" });
    readable.write(JSON.stringify({ method: "event" }) + "\n");
    await pending;
    await protocol.waitForClose();
    expect(errors).toHaveBeenCalledWith(expect.objectContaining({ code: "CODEX_PROTOCOL_CALLBACK_ERROR" }));
    await expect(protocol.request("two")).rejects.toMatchObject({ code: "CODEX_PROTOCOL_CLOSED" });
  });

  it("rejects every pending request when stdin fails", async () => {
    const readable = new PassThrough();
    const writable = new PassThrough();
    const protocol = new CodexProtocolClient(readable, writable, { requestTimeoutMs: 0 });
    const errors = vi.fn();
    const closed = vi.fn();
    protocol.on("error", errors);
    protocol.on("close", closed);
    protocol.start();
    const first = protocol.request("one");
    const second = protocol.request("two");
    const firstResult = expect(first).rejects.toMatchObject({ code: "CODEX_PIPE_WRITE_ERROR" });
    const secondResult = expect(second).rejects.toMatchObject({ code: "CODEX_PIPE_WRITE_ERROR" });
    writable.destroy(Object.assign(new Error("broken pipe"), { code: "EPIPE" }));
    await Promise.all([firstResult, secondResult]);
    expect(errors).toHaveBeenCalledTimes(1);
    expect(closed).toHaveBeenCalledTimes(1);
    await expect(protocol.request("three")).rejects.toMatchObject({ code: "CODEX_PROTOCOL_CLOSED" });
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      await Promise.race([
        protocol.waitForClose(),
        new Promise<never>((_resolve, reject) => { timer = setTimeout(() => reject(new Error("close wait timed out")), 200); })
      ]);
    } finally {
      clearTimeout(timer);
    }
    readable.end();
    await protocol.waitForClose();
    expect(closed).toHaveBeenCalledTimes(1);
  });

  it("emits an error for unknown responses while open", async () => {
    const readable = new PassThrough();
    const writable = new PassThrough();
    const logger = { warn: vi.fn() };
    const protocol = new CodexProtocolClient(readable, writable, {
      logger,
      requestIdPrefix: "twinny-test"
    });
    const errors = vi.fn();
    protocol.on("error", errors);
    protocol.start();

    readable.write(JSON.stringify({ id: "twinny-test-1", result: {} }) + "\n");
    readable.end();

    await expect(protocol.waitForClose()).resolves.toBeUndefined();
    expect(errors).toHaveBeenCalledWith(expect.objectContaining({ code: "CODEX_UNKNOWN_RESPONSE" }));
    expect(logger.warn).not.toHaveBeenCalled();
  });

  it("logs and discards a late response after the request times out", async () => {
    vi.useFakeTimers();
    try {
      const readable = new PassThrough();
      const writable = new PassThrough();
      const logger = { warn: vi.fn() };
      const protocol = new CodexProtocolClient(readable, writable, {
        logger,
        requestIdPrefix: "twinny-test",
        requestTimeoutMs: 10
      });
      const errors = vi.fn();
      const responses = vi.fn();
      protocol.on("error", errors);
      protocol.on("response", responses);
      protocol.start();

      const request = expect(protocol.request("turn/interrupt")).rejects.toMatchObject({
        code: "CODEX_REQUEST_TIMEOUT"
      });
      await vi.advanceTimersByTimeAsync(10);
      await request;

      readable.write(JSON.stringify({ id: "twinny-test-1", result: {} }) + "\n");
      readable.end();

      await expect(protocol.waitForClose()).resolves.toBeUndefined();
      expect(logger.warn).toHaveBeenCalledWith(
        { requestId: "twinny-test-1", responseHasError: false },
        "discarded late Codex response for a request that is no longer pending"
      );
      expect(responses).not.toHaveBeenCalled();
      expect(errors).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it("ignores late inbound messages after local close", async () => {
    const readable = new PassThrough();
    const writable = new PassThrough();
    const protocol = new CodexProtocolClient(readable, writable, {
      requestIdPrefix: "twinny-test"
    });
    const errors = vi.fn();
    protocol.on("error", errors);
    protocol.start();

    const request = protocol.request("turn/start").catch((error: unknown) => error);
    protocol.close();
    readable.write(JSON.stringify({ id: "twinny-test-1", result: {} }) + "\n");
    readable.end();

    await expect(request).resolves.toMatchObject({ code: "CODEX_PROTOCOL_CLOSED" });
    await expect(protocol.waitForClose()).resolves.toBeUndefined();
    expect(errors).not.toHaveBeenCalled();
  });

  it("uses the injected Twinny version in initialize params by default", () => {
    expect(createInitializeParams().clientInfo.version).toBe(TWINNY_VERSION);
  });

  it("accepts explicit initialize client info", () => {
    expect(createInitializeParams({ name: "codex-tui", title: null, version: "1.2.3" }).clientInfo).toEqual({
      name: "codex-tui",
      title: null,
      version: "1.2.3"
    });
  });
});
