import { PassThrough } from "node:stream";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { CodexProtocolClient } from "./protocol.js";
import { 原生桥接传输 } from "./原生桥接传输.js";

describe("原生桥接客户端请求取消", () => {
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
  it("超时后回收外部名额，迟到响应不影响后续请求", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-rpc-cancel-"));
    const exe = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    execFileSync("rustc", [join(process.cwd(), "crates/twinny-core/tests/fixtures/cancel_upstream.rs"), "-o", exe]);
    const child = spawn(process.env.TWINNY_TEST_BRIDGE!, ["--codex", exe, "--cwd", dir], { stdio: ["pipe", "pipe", "pipe"] });
    let stderr = "";
    child.stderr.on("data", (chunk) => { stderr += String(chunk); });
    const transport = new 原生桥接传输(child.stdout, child.stdin);
    const protocol = new CodexProtocolClient(transport.协议输入, transport.协议输出, { requestTimeoutMs: 30 });
    protocol.start();
    try {
      for (let i = 0; i < 40; i++) {
        await expect(protocol.request("test/hold")).rejects.toMatchObject({ code: "CODEX_REQUEST_TIMEOUT" });
      }
      const released = new Promise<void>((resolve) => protocol.on("notification", (message) => { if (message.method === "test/released") resolve(); }));
      protocol.notify("test/release");
      await released;
      await expect(protocol.request("test/new", {}, { timeoutMs: 5000 })).resolves.toBe("new");
      protocol.close();
      const [code] = await once(child, "exit");
      expect(code, stderr).toBe(0);
    } finally {
      if (child.exitCode === null && child.signalCode === null) { const exited = once(child, "exit"); child.kill(); await exited; }
      rmSync(dir, { recursive: true, force: true });
    }
  }, 30000);
});
