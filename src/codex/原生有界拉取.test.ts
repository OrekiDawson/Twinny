import { spawn } from "node:child_process";
import { once } from "node:events";
import { PassThrough } from "node:stream";
import { describe, expect, it, vi } from "vitest";
import { 原生桥接传输 } from "./原生桥接传输.js";

describe("原生桥接独占拉取", () => {
  it("有界读取超过 8 MiB 的多帧块并在背压后按顺序交付", async () => {
    const output = new PassThrough();
    const read = vi.spyOn(output, "read");
    const transport = new 原生桥接传输(output, new PassThrough(), true);
    const payload = "x".repeat(3 * 1024 * 1024);
    const frame = (id: number) => JSON.stringify({ type: "upstream", message: { id, payload } }) + "\n";
    const chunk = Buffer.from(frame(1) + frame(2) + frame(3));
    output.end(chunk);
    await new Promise<void>((resolve) => setImmediate(resolve));
    expect(output.readableLength).toBeGreaterThan(0);
    const parts: Buffer[] = [];
    for await (const part of transport.协议输入) parts.push(Buffer.from(part));
    const messages = Buffer.concat(parts).toString().trimEnd().split("\n").map((line) => JSON.parse(line));
    expect(messages.map((message) => message.id)).toEqual([1, 2, 3]);
    expect(messages.every((message) => message.payload === payload)).toBe(true);
    expect(read.mock.calls.every(([size]) => typeof size !== "number" || size <= 64 * 1024)).toBe(true);
  }, 30000);

  it("短帧无需等待填满读取页且 EOF 的残帧报错", async () => {
    const output = new PassThrough();
    const transport = new 原生桥接传输(output, new PassThrough(), true);
    transport.协议输出.on("error", () => {});
    const first = once(transport.协议输入, "data");
    output.write('{"type":"upstream","message":{"method":"ready"}}\n');
    expect(JSON.parse(String((await first)[0]))).toEqual({ method: "ready" });
    const error = once(transport.协议输入, "error");
    output.end('{"type":"upstream"');
    expect(((await error)[0] as Error).message).toBe("invalid or unavailable bridge stream");
  });

  it("单帧超限时关闭传输", async () => {
    const output = new PassThrough();
    const transport = new 原生桥接传输(output, new PassThrough(), true);
    transport.协议输出.on("error", () => {});
    const error = once(transport.协议输入, "error");
    output.end(Buffer.alloc(8 * 1024 * 1024 + 1, 120));
    expect(((await error)[0] as Error).message).toBe("invalid or unavailable bridge stream");
  });

  it("下游同步重入写入时按原顺序处理", async () => {
    const output = new PassThrough();
    const transport = new 原生桥接传输(output, new PassThrough(), true);
    const frame = (method: string) => JSON.stringify({ type: "upstream", message: { method } }) + "\n";
    const methods: string[] = [];
    transport.协议输入.on("data", (chunk: Buffer) => {
      const method = JSON.parse(chunk.toString()).method as string;
      methods.push(method);
      if (method === "first") output.write(frame("third"));
    });
    const ended = once(transport.协议输入, "end");
    output.write(frame("first") + frame("second"));
    await new Promise<void>((resolve) => setImmediate(resolve));
    output.end();
    await ended;
    expect(methods).toEqual(["first", "second", "third"]);
  });

  it("真实子进程 stdout 在背压和 EOF 后保留消息顺序", async () => {
    const script = `const f = i => JSON.stringify({type:'upstream',message:{id:i,text:'x'.repeat(256*1024)}})+'\\n'; for(let i=0;i<40;i++) process.stdout.write(f(i));`;
    const child = spawn(process.execPath, ["-e", script], { stdio: ["pipe", "pipe", "pipe"], windowsHide: true });
    const exited = once(child, "exit");
    const transport = new 原生桥接传输(child.stdout, child.stdin, true);
    try {
      const parts: Buffer[] = [];
      for await (const part of transport.协议输入) parts.push(Buffer.from(part));
      const messages = Buffer.concat(parts).toString().trimEnd().split("\n").map((line) => JSON.parse(line));
      expect(messages.map((message) => message.id)).toEqual(Array.from({ length: 40 }, (_, i) => i));
      expect(messages.every((message) => message.text.length === 256 * 1024)).toBe(true);
      expect((await exited)[0]).toBe(0);
    } finally {
      if (child.exitCode === null) child.kill();
    }
  }, 30000);
});
