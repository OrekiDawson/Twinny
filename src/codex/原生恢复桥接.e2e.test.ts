import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { CodexProtocolClient } from "./protocol.js";
import { 原生桥接传输 } from "./原生桥接传输.js";

const bridge = process.env.TWINNY_TEST_BRIDGE;
type Frame = Record<string, unknown>;

describe.skipIf(!bridge)("recovery over the TS transport and Rust bridge", () => {
  it("stops a pending resume and isolates its late response", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-recovery-e2e-"));
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/goal_recovery_fixture.rs", import.meta.url));
    const exe = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    execFileSync("rustc", [source, "-o", exe]);
    const child = spawn(bridge!, ["--codex", exe, "--cwd", dir, "--codex-home", dir], { stdio: ["pipe", "pipe", "pipe"] });
    let stderr = "";
    child.stderr.on("data", (part) => { stderr += String(part); });
    const transport = new 原生桥接传输(child.stdout, child.stdin);
    const frames: Frame[] = [];
    let wake = () => {};
    const record = (frame: Frame) => { frames.push(frame); wake(); };
    const protocol = new CodexProtocolClient(transport.协议输入, transport.协议输出, {
      bridgeControl: { method: transport.控制方法, onEvent: (event) => record(event as Frame) }
    });
    protocol.on("notification", (message) => record({ type: "notification", ...message }));
    protocol.on("serverRequest", (message) => {
      record({ type: "approval", ...message });
      protocol.respond(message.id, { decision: "accept" });
    });
    const wait = async (match: (frame: Frame) => boolean) => {
      for (;;) {
        const found = frames.find(match);
        if (found) return found;
        await new Promise<void>((resolve, reject) => {
          const timeout = setTimeout(() => reject(new Error(`timed out: ${JSON.stringify(frames)} stderr=${stderr}`)), 10000);
          wake = () => { clearTimeout(timeout); resolve(); };
        });
      }
    };
    protocol.start();
    try {
      await protocol.initialize({ clientInfo: { name: "test", title: null, version: "1" }, capabilities: { experimentalApi: true } });
      await transport.发送控制({
        type: "goal/resume", operationId: "op", threadId: "t", resumeParams: {},
        model: "m", modelProvider: "p", reasoningEffort: null,
        requestTimeoutMs: 10000, completionTimeoutMs: 0
      });
      expect(await wait((frame) => frame.operationId === "op" && (frame.type === "goal/started" || frame.type === "goal/rejected"))).toMatchObject({ type: "goal/started" });
      await wait((frame) => frame.method === "test/pending");
      await wait((frame) => frame.method === "test/approval-received");
      expect(frames.find((frame) => frame.type === "approval")?.id).toBe("approval-original");
      const raw = frames.findIndex((frame) => frame.method === "turn/started");
      const derived = frames.findIndex((frame) => frame.type === "goal/event" && (frame.event as Frame)?.type === "turnStarted");
      expect(raw).toBeGreaterThanOrEqual(0);
      expect(derived).toBeGreaterThan(raw);
      await transport.发送控制({ type: "goal/stop", operationId: "op", threadId: "t" });
      expect(await wait((frame) => frame.type === "goal/stopped" && frame.operationId === "op")).toMatchObject({ tracked: true });
      const count = frames.filter((frame) => frame.type === "goal/event" && frame.operationId === "op").length;
      protocol.notify("test/release", { threadId: "other" });
      await wait((frame) => frame.method === "test/released");
      expect(frames.filter((frame) => frame.type === "goal/event" && frame.operationId === "op")).toHaveLength(count);
      expect(await protocol.request("test/ping", { threadId: "independent" })).toEqual({ ok: true });
    } finally {
      protocol.close();
      if (child.exitCode === null && child.signalCode === null) {
        const exited = once(child, "exit");
        child.kill();
        await exited;
      }
      rmSync(dir, { recursive: true, force: true });
    }
  }, 30000);
});
