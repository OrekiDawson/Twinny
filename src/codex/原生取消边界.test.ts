import { PassThrough, Writable } from "node:stream";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { CodexProtocolClient } from "./protocol.js";
import { 原生桥接传输 } from "./原生桥接传输.js";

describe("原生桥接客户端请求取消", () => {
  it("紧凑范围帧使用 Rust 指定的 UTF-16 范围并保持原始通知", async () => {
    const output = new PassThrough();
    const input = new PassThrough();
    const transport = new 原生桥接传输(output, input);
    const chunks: Buffer[] = [];
    transport.协议输入.on("data", (chunk: Buffer) => chunks.push(chunk));
    const ended = new Promise<void>((resolve) => transport.协议输入.once("end", resolve));
    const message = { method: "thread/name/updated", params: { threadId: " t ", name: " 😀 " } };
    output.end(`${JSON.stringify(["NABCBD", message])}\n`);
    await ended;
    expect(JSON.parse(Buffer.concat(chunks).toString())).toEqual({ method: transport.控制方法, params: {
      type: "upstream/notification", message, event: { type: "thread/nameRange", field: 0, range: [1, 2, 1, 3] }
    } });
  });
  it("拒绝无效的紧凑范围帧", async () => {
    const output = new PassThrough();
    const transport = new 原生桥接传输(output, new PassThrough());
    transport.协议输入.on("error", () => {});
    transport.协议输出.on("error", () => {});
    const closed = new Promise<void>((resolve) => transport.协议输入.once("close", resolve));
    output.end(`${JSON.stringify(["NABCBE", { params: { threadId: " t ", name: "x" } }])}\n`);
    await closed;
    expect(transport.协议输入.readableLength).toBe(0);
  });
  it("排队的超限输入块立即拒绝且不分发", async () => {
    const output = new PassThrough();
    const input = new PassThrough();
    const transport = new 原生桥接传输(output, input);
    transport.协议输入.on("error", () => {});
    transport.协议输出.on("error", () => {});
    const 内部 = transport as unknown as { 等待排空: boolean; 输入块: Buffer[]; 消费(): void };
    内部.等待排空 = true;
    const 超限块 = Buffer.alloc(8 * 1024 * 1024 + 1, 120);
    const 关闭 = new Promise<void>((resolve) => transport.协议输入.once("close", resolve));
    output.write(超限块);
    await 关闭;
    expect(transport.协议输入.readableLength).toBe(0);
    expect(内部.输入块).toHaveLength(0);
  });
  it("背压期间上游复用输入块不会改变排队消息", async () => {
    const output = new PassThrough();
    const transport = new 原生桥接传输(output, new PassThrough());
    const 内部 = transport as unknown as { 等待排空: boolean; 消费(): void };
    内部.等待排空 = true;
    const 块 = Buffer.from(`${JSON.stringify({ type: "upstream", message: { method: "original" } })}\n`);
    const chunks: Buffer[] = [];
    transport.协议输入.on("data", (chunk: Buffer) => chunks.push(chunk));
    output.write(块);
    块.fill(120);
    内部.等待排空 = false;
    内部.消费();
    output.end();
    await once(transport.协议输入, "end");
    expect(JSON.parse(Buffer.concat(chunks).toString())).toEqual({ method: "original" });
  });
  it("同一块在首帧背压后保留剩余帧的独立副本", async () => {
    const output = new PassThrough();
    const transport = new 原生桥接传输(output, new PassThrough());
    const first = { type: "upstream", message: { method: "first", params: { data: "x".repeat(32 * 1024) } } };
    const second = { type: "upstream", message: { method: "second" } };
    const chunk = Buffer.from(`${JSON.stringify(first)}\n${JSON.stringify(second)}\n`);
    output.write(chunk);
    chunk.fill(120);
    const parts: Buffer[] = [];
    transport.协议输入.on("data", (part: Buffer) => parts.push(part));
    output.end();
    await once(transport.协议输入, "end");
    expect(Buffer.concat(parts).toString().trimEnd().split("\n").map((line) => JSON.parse(line).method)).toEqual(["first", "second"]);
  });
  it("重入时重复发出同一块并复用内存，保留每次排队的内容", async () => {
    const output = new PassThrough();
    const transport = new 原生桥接传输(output, new PassThrough());
    const 内部 = transport as unknown as { 等待排空: boolean; 消费(): void };
    const frame = (method: string) => `${JSON.stringify({ type: "upstream", message: { method } })}\n`;
    const chunk = Buffer.from(frame("first") + frame("second"));
    const parts: Buffer[] = [];
    transport.协议输入.on("data", (part: Buffer) => {
      parts.push(part);
      if (parts.length === 1) {
        内部.等待排空 = true;
        output.emit("data", chunk);
        chunk.fill(120);
      }
    });
    transport.协议输入.on("error", () => {});
    transport.协议输出.on("error", () => {});
    output.emit("data", chunk);
    内部.等待排空 = false;
    内部.消费();
    output.end();
    await once(transport.协议输入, "end");
    expect(Buffer.concat(parts).toString().trimEnd().split("\n").map((line) => JSON.parse(line).method))
      .toEqual(["first", "second", "first", "second"]);
  });
  it("名称帧在原有 8 MiB 边界完整交付，超限时不交付", async () => {
    const max = 8 * 1024 * 1024;
    for (const [compact, extra] of [[false, 0], [false, 1], [true, 0], [true, 1]] as const) {
      const output = new PassThrough();
      const input = new PassThrough();
      const transport = new 原生桥接传输(output, input);
      const chunks: Buffer[] = [];
      transport.协议输入.on("data", (chunk: Buffer) => chunks.push(chunk));
      const name = "n".repeat(4 * 1024 * 1024);
      const message = { method: "thread/name/updated", params: { threadId: " t ", name: ` ${name} `, padding: "" } };
      const marker = "NABCBhgggE";
      const encode = () => JSON.stringify(compact ? [marker, message] : { type: "name/00_", message });
      const empty = `${encode()}\n`;
      message.params.padding = "x".repeat(max - Buffer.byteLength(empty) + extra);
      const frame = `${encode()}\n`;
      expect(Buffer.byteLength(frame)).toBe(max + extra);
      transport.协议输入.on("error", () => {});
      transport.协议输出.on("error", () => {});
      const finished = new Promise<void>((resolve) => transport.协议输入.once(extra ? "close" : "end", resolve));
      output.end(frame);
      await finished;
      const lines = Buffer.concat(chunks).toString().trimEnd().split("\n");
      if (extra) expect(chunks).toHaveLength(0);
      else {
        expect(lines).toHaveLength(1);
        const event = compact
          ? { type: "thread/nameRange", field: 0, range: [1, 2, 1, name.length + 1] }
          : { type: "thread/nameUpdated", threadId: "t", name };
        expect(JSON.parse(lines[0])).toEqual({ method: transport.控制方法, params: { type: "upstream/notification", message, event } });
        if (compact) expect(Buffer.byteLength(lines[0])).toBeLessThan(max + 512);
      }
    }
  }, 30000);
  it("上游 EOF 后仍交付已缓冲的有效票据响应", async () => {
    const output = new PassThrough();
    const input = new PassThrough();
    const frames: Record<string, unknown>[] = [];
    input.on("data", (chunk) => frames.push(JSON.parse(chunk.toString())));
    const transport = new 原生桥接传输(output, input);
    const client = new CodexProtocolClient(transport.协议输入, transport.协议输出, { requestTimeoutMs: 0 });
    const result = client.request("test");
    const id = (frames[0].message as { id: string }).id;
    output.end(`${JSON.stringify({ type: "upstream", ticket: frames[0].ticket, message: { id, result: "ok" } })}\n`);
    await new Promise((resolve) => setImmediate(resolve));
    client.start();
    await expect(result).resolves.toBe("ok");
    await client.waitForClose();
  });
  it("end 先于末尾响应分发时票据仍有效", async () => {
    const output = new PassThrough();
    const input = new PassThrough();
    const frames: Record<string, unknown>[] = [];
    input.on("data", (chunk) => frames.push(JSON.parse(chunk.toString())));
    const transport = new 原生桥接传输(output, input);
    const client = new CodexProtocolClient(transport.协议输入, transport.协议输出, { requestTimeoutMs: 0 });
    const result = client.request("test");
    const id = (frames[0].message as { id: string }).id;
    let ticketAtEnd: number | undefined;
    transport.协议输入.once("end", () => {
      ticketAtEnd = (transport as unknown as { 票据: Map<string, number> }).票据.get(id);
    });
    const originalIterator = transport.协议输入[Symbol.asyncIterator].bind(transport.协议输入);
    transport.协议输入[Symbol.asyncIterator] = async function* () {
      for await (const chunk of { [Symbol.asyncIterator]: originalIterator }) {
        if (!transport.协议输入.readableEnded) await once(transport.协议输入, "end");
        yield chunk;
      }
    };
    client.start();
    output.end(`${JSON.stringify({ type: "upstream", ticket: frames[0].ticket, message: { id, result: "ok" } })}\n`);
    await expect(result).resolves.toBe("ok");
    await client.waitForClose();
    expect(ticketAtEnd).toBe(frames[0].ticket);
  });

  it("阻塞期间取消排队请求不会发送，复用 ID 的新请求仍可完成", async () => {
    const output = new PassThrough();
    const frames: Record<string, unknown>[] = [];
    let release!: () => void;
    const input = new Writable({ write(chunk, _encoding, done) {
      frames.push(JSON.parse(chunk.toString()));
      if (frames.length === 1) release = done; else done();
    } });
    const transport = new 原生桥接传输(output, input);
    const client = new CodexProtocolClient(transport.协议输入, transport.协议输出, { requestTimeoutMs: 0 });
    client.start();
    const first = client.request("block");
    const abort = new AbortController();
    const old = expect(client.request("old", undefined, { signal: abort.signal })).rejects.toMatchObject({ code: "CODEX_REQUEST_CANCELLED" });
    abort.abort();
    await old;
    (client as unknown as { nextRequestId: number }).nextRequestId = 2;
    const next = client.request("new");
    release();
    await new Promise((resolve) => setImmediate(resolve));
    expect(frames.map((frame) => (frame.message as { method?: string })?.method)).toEqual(["block", "new"]);
    for (const frame of frames) {
      const message = frame.message as { id: string; method: string };
      output.write(`${JSON.stringify({ type: "upstream", ticket: frame.ticket, message: { id: message.id, result: message.method } })}\n`);
    }
    await expect(first).resolves.toBe("block");
    await expect(next).resolves.toBe("new");
    client.close(); output.end();
  });

  it("阻塞时外层队列超过字节上限即关闭连接", async () => {
    const output = new PassThrough();
    const input = new Writable({ write(_chunk, _encoding, _done) {} });
    const transport = new 原生桥接传输(output, input);
    const client = new CodexProtocolClient(transport.协议输入, transport.协议输出, { requestTimeoutMs: 0 });
    client.start();
    const pending = expect(client.request("block")).rejects.toBeDefined();
    for (let i = 0; i < 10 && !transport.协议输出.destroyed; i++) {
      client.notify("fill", { padding: "x".repeat(1024 * 1024) });
    }
    await pending;
    expect(transport.协议输出.destroyed).toBe(true);
    expect(transport.协议输出.writableLength).toBeLessThanOrEqual(8 * 1024 * 1024);
  });
  it("阻塞期间重复排队取消也受外层字节上限约束", async () => {
    const output = new PassThrough();
    const input = new Writable({ write(_chunk, _encoding, _done) {} });
    const transport = new 原生桥接传输(output, input);
    const client = new CodexProtocolClient(transport.协议输入, transport.协议输出, { requestTimeoutMs: 0 });
    client.start();
    const blocked = expect(client.request("block")).rejects.toBeDefined();
    const cancelled: Promise<unknown>[] = [];
    for (let i = 0; i < 12 && !transport.协议输出.destroyed; i++) {
      const abort = new AbortController();
      cancelled.push(client.request("queued", { padding: "x".repeat(1024 * 1024) }, { signal: abort.signal }).catch(() => undefined));
      abort.abort();
    }
    await Promise.all(cancelled);
    await blocked;
    expect(transport.协议输出.destroyed).toBe(true);
    expect(transport.协议输出.writableLength).toBeLessThanOrEqual(8 * 1024 * 1024);
  });
  it("旧响应已进入可读流但未分发时仍不能完成新请求", async () => {
    const output = new PassThrough();
    const input = new PassThrough();
    const frames: Record<string, unknown>[] = [];
    input.on("data", (chunk) => frames.push(JSON.parse(chunk.toString())));
    const transport = new 原生桥接传输(output, input);
    const client = new CodexProtocolClient(transport.协议输入, transport.协议输出, { requestTimeoutMs: 0 });
    const abort = new AbortController();
    const old = expect(client.request("old", undefined, { signal: abort.signal })).rejects.toMatchObject({ code: "CODEX_REQUEST_CANCELLED" });
    const id = (frames[0].message as { id: string }).id;
    output.write(`${JSON.stringify({ type: "upstream", ticket: frames[0].ticket, message: { id, result: "old" } })}\n`);
    abort.abort();
    await old;
    (client as unknown as { nextRequestId: number }).nextRequestId = 1;
    let settled = false;
    const next = client.request("new").then((value) => { settled = true; return value; });
    client.start();
    await new Promise((resolve) => setImmediate(resolve));
    expect(settled).toBe(false);
    output.write(`${JSON.stringify({ type: "upstream", ticket: frames[2].ticket, message: { id, result: "new" } })}\n`);
    await expect(next).resolves.toBe("new");
    client.close();
    output.end();
  });
  it("取消帧等待写入时旧响应也不能完成复用编号的 Promise", async () => {
    const output = new PassThrough();
    const frames: Record<string, unknown>[] = [];
    let release!: () => void;
    const input = new Writable({ write(chunk, _encoding, done) {
      frames.push(JSON.parse(chunk.toString()));
      if (frames.length === 1) release = done;
      else done();
    } });
    const transport = new 原生桥接传输(output, input);
    const client = new CodexProtocolClient(transport.协议输入, transport.协议输出, { requestTimeoutMs: 0 });
    client.start();
    const abort = new AbortController();
    const old = expect(client.request("old", undefined, { signal: abort.signal })).rejects.toMatchObject({ code: "CODEX_REQUEST_CANCELLED" });
    abort.abort();
    await old;
    (client as unknown as { nextRequestId: number }).nextRequestId = 1;
    let settled = false;
    const next = client.request("new").then((value) => { settled = true; return value; });
    const id = (frames[0].message as { id: string }).id;
    output.write(`${JSON.stringify({ type: "upstream", ticket: frames[0].ticket, message: { id, result: "old" } })}\n`);
    await new Promise((resolve) => setImmediate(resolve));
    expect(settled).toBe(false);
    release();
    await new Promise((resolve) => setImmediate(resolve));
    expect(frames[1]).toEqual({ type: "cancelRequest", ticket: frames[0].ticket });
    output.write(`${JSON.stringify({ type: "upstream", ticket: frames[2].ticket, message: { id, result: "new" } })}\n`);
    await expect(next).resolves.toBe("new");
    client.close();
    output.end();
  });
  it("旧票据响应不能完成复用同一编号的新 Promise", async () => {
    const output = new PassThrough();
    const input = new PassThrough();
    const frames: Record<string, unknown>[] = [];
    input.on("data", (chunk) => frames.push(JSON.parse(chunk.toString())));
    const transport = new 原生桥接传输(output, input);
    const client = new CodexProtocolClient(transport.协议输入, transport.协议输出, { requestTimeoutMs: 0 });
    client.start();
    const abort = new AbortController();
    const old = expect(client.request("old", undefined, { signal: abort.signal })).rejects.toMatchObject({ code: "CODEX_REQUEST_CANCELLED" });
    abort.abort();
    await old;
    // Force the otherwise monotonically allocated ID to reproduce transport reuse.
    (client as unknown as { nextRequestId: number }).nextRequestId = 1;
    let settled = false;
    const next = client.request("new").then((value) => { settled = true; return value; });
    await new Promise((resolve) => setImmediate(resolve));
    const id = (frames[0].message as { id: string }).id;
    output.write(`${JSON.stringify({ type: "upstream", ticket: frames[0].ticket, message: { id, result: "old" } })}\n`);
    await new Promise((resolve) => setImmediate(resolve));
    expect(settled).toBe(false);
    output.write(`${JSON.stringify({ type: "upstream", ticket: frames[2].ticket, message: { id, result: "new" } })}\n`);
    await expect(next).resolves.toBe("new");
    client.close();
    output.end();
  });

  it("序列化期间取消不会发送请求或取消帧", async () => {
    const output = new PassThrough();
    const input = new PassThrough();
    const frames: unknown[] = [];
    input.on("data", (chunk) => frames.push(JSON.parse(chunk.toString())));
    const transport = new 原生桥接传输(output, input);
    const client = new CodexProtocolClient(transport.协议输入, transport.协议输出);
    const abort = new AbortController();
    await expect(client.request("test", { toJSON() { abort.abort(); return {}; } }, { signal: abort.signal }))
      .rejects.toMatchObject({ code: "CODEX_REQUEST_CANCELLED" });
    expect(frames).toEqual([]);
    client.close();
    output.end();
  });

  it.each(["message", "response"] as const)("%s 回调同步取消不会改变已收到的响应", async (event) => {
    const output = new PassThrough();
    const input = new PassThrough();
    const frames: Record<string, unknown>[] = [];
    input.on("data", (chunk) => frames.push(JSON.parse(chunk.toString())));
    const transport = new 原生桥接传输(output, input);
    const client = new CodexProtocolClient(transport.协议输入, transport.协议输出);
    const abort = new AbortController();
    client.on(event, () => abort.abort());
    client.start();
    const request = client.request("test", undefined, { signal: abort.signal });
    const id = (frames[0].message as { id: string }).id;
    output.write(`${JSON.stringify({ type: "upstream", ticket: frames[0].ticket, message: { id, result: "ok" } })}\n`);
    await expect(request).resolves.toBe("ok");
    expect(frames).toHaveLength(1);
    client.close();
    output.end();
  });

  it("旧响应晚到时不删除同编号新请求的票据", async () => {
    const output = new PassThrough();
    const input = new PassThrough();
    const frames: Record<string, unknown>[] = [];
    input.on("data", (chunk) => frames.push(JSON.parse(chunk.toString())));
    const transport = new 原生桥接传输(output, input);
    transport.协议输入.resume();
    const writer = transport.协议输出 as typeof transport.协议输出 & { cancelRequest(id: string): void };
    writer.write(JSON.stringify({ id: "same", method: "old" }));
    writer.cancelRequest("same");
    writer.write(JSON.stringify({ id: "same", method: "new" }));
    await new Promise((resolve) => setImmediate(resolve));
    output.write(`${JSON.stringify({ type: "upstream", ticket: frames[0].ticket, message: { id: "same", result: "old" } })}\n`);
    writer.cancelRequest("same");
    await new Promise((resolve) => setImmediate(resolve));
    expect(frames[3]).toEqual({ type: "cancelRequest", ticket: frames[2].ticket });
    expect(frames[2].ticket).not.toEqual(frames[0].ticket);
    output.end();
  });
  it("超时和显式取消按发送顺序携带各自的唯一票据，通知及审批仍透传", async () => {
    const output = new PassThrough();
    const input = new PassThrough();
    const frames: Record<string, unknown>[] = [];
    input.on("data", (chunk) => frames.push(JSON.parse(chunk.toString())));
    const transport = new 原生桥接传输(output, input);
    const client = new CodexProtocolClient(transport.协议输入, transport.协议输出, { requestTimeoutMs: 10 });
    client.start();
    const timeout = expect(client.request("one")).rejects.toMatchObject({ code: "CODEX_REQUEST_TIMEOUT" });
    await timeout;
    const controller = new AbortController();
    const aborted = expect(client.request("two", {}, { signal: controller.signal, timeoutMs: 0 })).rejects.toMatchObject({ code: "CODEX_REQUEST_CANCELLED" });
    controller.abort();
    await aborted;
    client.notify("test/notification");
    client.respond("approval-id", { decision: "accept" });
    await new Promise((resolve) => setImmediate(resolve));
    expect(frames).toHaveLength(6);
    expect(frames[0]).toMatchObject({ type: "sendCancelable", message: { method: "one" } });
    expect(frames[1]).toEqual({ type: "cancelRequest", ticket: frames[0].ticket });
    expect(frames[2]).toMatchObject({ type: "sendCancelable", message: { method: "two" } });
    expect(frames[3]).toEqual({ type: "cancelRequest", ticket: frames[2].ticket });
    expect(frames[0].ticket).not.toEqual(frames[2].ticket);
    expect(frames[4]).toMatchObject({ type: "send", message: { method: "test/notification" } });
    expect(frames[5]).toMatchObject({ type: "send", message: { id: "approval-id", result: { decision: "accept" } } });
    client.close();
    output.end();
  });
});

describe.skipIf(!process.env.TWINNY_TEST_BRIDGE)("取消通过真实 Rust 桥接进程", () => {
  it("提前响应遇到取消后仍按序交付通知和原始审批", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-early-cancel-"));
    const exe = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    execFileSync("rustc", [join(process.cwd(), "crates/twinny-core/tests/fixtures/bridge_early_response_upstream.rs"), "-o", exe]);
    const child = spawn(process.env.TWINNY_TEST_BRIDGE!, ["--codex", exe, "--cwd", dir, "--codex-home", dir], { stdio: ["pipe", "pipe", "pipe"] });
    let stderr = "";
    child.stderr.on("data", (chunk) => { stderr += String(chunk); });
    const transport = new 原生桥接传输(child.stdout, child.stdin);
    const cleanup: unknown[] = [];
    const client = new CodexProtocolClient(transport.协议输入, transport.协议输出, {
      requestTimeoutMs: 0,
      bridgeControl: { method: transport.控制方法, onEvent: (event) => { cleanup.push(event); } }
    });
    const seen: string[] = [];
    client.on("response", () => seen.push("response"));
    client.on("notification", (message) => seen.push(message.method));
    client.on("serverRequest", (message) => { seen.push(`${message.method}:${message.id}`); client.respond(message.id, { decision: "accept" }); });
    const received = new Promise<void>((resolve) => client.on("notification", (message) => { if (message.method === "test/approvalReceived") resolve(); }));
    client.start();
    try {
      const abort = new AbortController();
      const result = expect(client.request("test/early", { padding: "x".repeat(2 * 1024 * 1024) }, { signal: abort.signal })).rejects.toMatchObject({ code: "CODEX_REQUEST_CANCELLED" });
      const deadline = Date.now() + 5000;
      while (!existsSync(join(dir, "early"))) {
        if (Date.now() >= deadline) throw new Error("fixture did not send early response");
        await new Promise((resolve) => setTimeout(resolve, 5));
      }
      abort.abort();
      await result;
      writeFileSync(join(dir, "gate"), "open");
      await received;
      expect(seen).toEqual(["test/after", "test/approval:approval-id", "test/approvalReceived"]);
      client.close();
      const [code] = await once(child, "exit");
      await client.waitForDrain();
      expect(code, stderr).toBe(0);
      expect(cleanup).toContainEqual({ type: "cleanup", status: "unknown", code: "PROCESS_CLEANUP_UNKNOWN" });
    } finally {
      if (child.exitCode === null && child.signalCode === null) { const exited = once(child, "exit"); child.kill(); await exited; }
      rmSync(dir, { recursive: true, force: true });
    }
  }, 20000);
  it("超时后回收外部名额，迟到响应不影响后续请求", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-rpc-cancel-"));
    const exe = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    execFileSync("rustc", [join(process.cwd(), "crates/twinny-core/tests/fixtures/cancel_upstream.rs"), "-o", exe]);
    const child = spawn(process.env.TWINNY_TEST_BRIDGE!, ["--codex", exe, "--cwd", dir, "--codex-home", dir], { stdio: ["pipe", "pipe", "pipe"] });
    let stderr = "";
    child.stderr.on("data", (chunk) => { stderr += String(chunk); });
    const transport = new 原生桥接传输(child.stdout, child.stdin);
    const cleanup: unknown[] = [];
    const protocol = new CodexProtocolClient(transport.协议输入, transport.协议输出, {
      requestTimeoutMs: 30,
      bridgeControl: { method: transport.控制方法, onEvent: (event) => { cleanup.push(event); } }
    });
    protocol.start();
    try {
      for (let i = 0; i < 40; i++) {
        const held = new Promise<void>((resolve) => {
          protocol.once("notification", (message) => {
            if (message.method === "test/held") resolve();
          });
        });
        const request = protocol.request("test/hold", { threadId: `old-${i}` }, { timeoutMs: 250 });
        void request.catch(() => undefined);
        await Promise.race([
          held,
          new Promise<never>((_, reject) => setTimeout(() => reject(new Error(`fixture did not receive request ${i}`)), 2000))
        ]);
        try {
          await expect(request).rejects.toMatchObject({ code: "CODEX_REQUEST_TIMEOUT" });
        } catch (error) {
          throw new Error(`request ${i} did not time out as expected: ${stderr}`, { cause: error });
        }
      }
      const released = new Promise<void>((resolve) => protocol.on("notification", (message) => { if (message.method === "test/released") resolve(); }));
      protocol.notify("test/release", { threadId: "release" });
      await released;
      await expect(protocol.request("test/new", { threadId: "new" }, { timeoutMs: 5000 })).resolves.toBe("new");
      protocol.close();
      const [code] = await once(child, "exit");
      await protocol.waitForDrain();
      expect(code, stderr).toBe(0);
      expect(cleanup).toContainEqual({ type: "cleanup", status: "unknown", code: "PROCESS_CLEANUP_UNKNOWN" });
    } finally {
      if (child.exitCode === null && child.signalCode === null) { const exited = once(child, "exit"); child.kill(); await exited; }
      rmSync(dir, { recursive: true, force: true });
    }
  }, 30000);
});
