import { execFileSync, spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { once } from "node:events";
import { describe, expect, it } from "vitest";
import { CodexProtocolClient } from "./protocol.js";
import { 原生桥接传输 } from "./原生桥接传输.js";
import { 原生目标调用 } from "./原生目标调用.js";

// Use an explicitly built bridge; the upstream fixture is not Codex and needs no credentials.
const bridge = process.env.TWINNY_TEST_BRIDGE;


describe.skipIf(!bridge)("Rust bridge and native Goal adapter", () => {
  it("delivers only the current retryable error once, retaining params and continuing to result", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-goal-e2e-"));
    const 夹具源码路径 = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/goal_adapter_fixture.rs", import.meta.url));
    const exe = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    execFileSync("rustc", [夹具源码路径, "-o", exe]);
    const 客户端协议 = "c1".repeat(16);
    const child = spawn(bridge!, ["--codex", exe, "--cwd", dir, "--codex-home", dir, "--client-protocol", 客户端协议], { stdio: ["pipe", "pipe", "pipe"] });
    let stderr = "";
    child.stderr.on("data", (part) => { stderr += String(part); });
    const transport = new 原生桥接传输(child.stdout, child.stdin, 客户端协议);
    let goal!: 原生目标调用;
    const protocol = new CodexProtocolClient(transport.协议输入, transport.协议输出, {
      bridgeControl: { method: transport.控制方法, onEvent: (event) => goal.处理事件(event) }
    });
    goal = new 原生目标调用(transport, protocol);
    protocol.start();
    try {
      await protocol.initialize({ clientInfo: { name: "test", title: null, version: "1" }, capabilities: { experimentalApi: true } });
      let ready!: () => void;
      const snapshot = new Promise<void>((resolve) => { ready = resolve; });
      let release!: () => void;
      const gate = new Promise<void>((resolve) => { release = resolve; });
      const errors: unknown[] = [];
      const result = goal.运行目标({ threadId: "t", cwd: dir, onGoalUpdated: () => { ready(); }, onCodexError: (error) => { errors.push(error); }, onRequestUserInput: async (_request, responder) => { await gate; responder.respond({ answers: {} }); } }, 10_000, undefined, {
        resumeParams: { threadId: "t", model: "m", modelProvider: "p" },
        settingsParams: { threadId: "t", collaborationMode: { mode: "default", settings: { model: "m", reasoning_effort: null } } },
        model: "m", modelProvider: "p", reasoningEffort: null
      });
      await snapshot;
      release();
      expect(await result).toMatchObject({ threadId: "t", turnId: "current" });
      expect(errors).toHaveLength(1);
      expect(errors[0]).toMatchObject({ message: "accepted", willRetry: true, raw: { threadId: "t", turnId: "current", willRetry: true, error: { message: "accepted", codexErrorInfo: { kind: "network" } }, extra: { attempt: 2 } } });
      protocol.close();
      const [code] = await once(child, "exit");
      expect(code, stderr).toBe(0);
      await expect(goal.等待清理状态(5_000)).resolves.toEqual({ status: "unknown", code: "PROCESS_CLEANUP_UNKNOWN" });
    } finally {
      if (child.exitCode === null) child.kill();
      rmSync(dir, { recursive: true, force: true });
    }
  }, 30000);
});
