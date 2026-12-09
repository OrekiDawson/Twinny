import { execFileSync } from "node:child_process";
import { execa } from "execa";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { CodexAppServer } from "./appserver.js";
import { rollbackCodexThread } from "./thread.js";

const bridge = process.env.TWINNY_TEST_BRIDGE;

describe.skipIf(!bridge)("app-server native bridge WIP", () => {
  it.each([false, true])("preserves near-limit invalid name notifications with native=%s", async (native) => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-invalid-name-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: native ? bridge! : undefined,
      env: { ...process.env, TWINNY_FIXTURE_TRACE: join(dir, "trace") }, requestTimeoutMs: 30000 });
    const decisions: unknown[] = [];
    const updates: unknown[] = [];
    server.on("notification", message => {
      if (message.method === "thread/name/updated") decisions.push(server.protocol.bridgeNotificationEvent(message));
    });
    server.on("threadNameUpdated", update => updates.push(update));
    try {
      await server.start();
      await server.protocol.request("test/large-invalid-thread-name", {});
      expect(decisions).toEqual([native ? { type: "thread/nameIgnored" } : undefined]);
      expect(updates).toEqual([]);
    } finally {
      await server.stop();
      rmSync(dir, { recursive: true, force: true });
    }
  }, 60000);
  it("回滚通过真实桥使用 Rust 用量判定并忽略其他线程", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-rollback-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: join(dir, "trace") }, requestTimeoutMs: 5000 });
    try {
      await server.start();
      const decisions: unknown[] = [];
      server.protocol.on("notification", message => {
        if (message.method === "thread/tokenUsage/updated") decisions.push(server.protocol.bridgeNotificationEvent(message));
      });
      const result = await rollbackCodexThread(server.protocol, { threadId: "t", numTurns: 1 });
      expect(result.tokenUsage).toMatchObject({ threadId: "t", turnId: "turn", totalTokens: 42 });
      expect(decisions).toEqual([{ type: "thread/tokenUsageTotal", totalTokens: 42 }, { type: "thread/tokenUsageTotal", totalTokens: 99 }]);
    } finally {
      await server.stop();
      rmSync(dir, { recursive: true, force: true });
    }
  }, 30000);
  it("delivers a near-limit name through the real bridge in order", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-large-name-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: join(dir, "trace") }, requestTimeoutMs: 30000 });
    const events: Array<[string, number]> = [];
    server.on("notification", (message) => {
      if (message.method === "thread/name/updated") events.push(["raw", (message.params as { name: string }).name.length]);
    });
    server.on("threadNameUpdated", (update) => events.push([update.threadId, update.name.length]));
    try {
      await server.start();
      await server.protocol.request("test/large-thread-name", {});
      expect(events).toHaveLength(2);
      expect(events[0][0]).toBe("raw");
      expect(events[1]).toEqual(["t", events[0][1]]);
      expect(events[0][1]).toBeGreaterThan(8 * 1024 * 1024 - 512);
    } finally {
      await server.stop();
      rmSync(dir, { recursive: true, force: true });
    }
  }, 60000);
  it.each([false, true])("dispatches the name update within the notification when close=%s", async (close) => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-name-order-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: join(dir, "trace") }, requestTimeoutMs: 5000 });
    try {
      await server.start();
      const protocol = server.protocol;
      const events: string[] = [];
      const done = new Promise<void>((resolve) => {
        protocol.on("message", (message) => { if ("method" in message && message.method === "thread/name/updated" && events.length === 0) events.push("message"); });
        server.on("notification", (message) => {
          if (message.method !== "thread/name/updated" || events.includes("raw")) return;
          events.push("raw");
          if (close) protocol.close();
        });
        server.on("threadNameUpdated", () => events.push("name"));
        protocol.on("notification", (message) => {
          if (message.method !== "thread/name/updated" || events.includes("other")) return;
          events.push("other");
          resolve();
        });
      });
      const request = protocol.request("test/thread-name", {}).catch(() => undefined);
      let timer: ReturnType<typeof setTimeout> | undefined;
      try {
        await Promise.race([done, new Promise<never>((_, reject) => {
          timer = setTimeout(() => reject(new Error("Timed out waiting for thread/name/updated notification")), 5000);
        })]);
      } finally {
        clearTimeout(timer);
      }
      expect(events).toEqual(["message", "raw", "name", "other"]);
      await request;
    } finally {
      await server.stop();
      rmSync(dir, { recursive: true, force: true });
    }
  }, 30000);
  it("forwards raw thread-name notifications before Rust-derived updates", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-thread-name-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: join(dir, "trace") }, requestTimeoutMs: 5000 });
    const events: unknown[] = [];
    const decisions: unknown[] = [];
    server.on("notification", (message) => {
      if (message.method === "thread/name/updated") {
        events.push(message);
        decisions.push(server.protocol.bridgeNotificationEvent(message));
      }
    });
    server.on("threadNameUpdated", (update) => events.push(update));
    try {
      await server.start();
      await server.protocol.request("test/thread-name", {});
      expect(events).toEqual([
        { method: "thread/name/updated", params: { threadId: " ", thread_id: " t ", thread_name: " Title " } },
        { threadId: "t", name: "Title" },
        { method: "thread/name/updated", params: { threadId: " ", name: "bad" } },
      ]);
      expect(decisions).toEqual([
        { type: "thread/nameUpdated", threadId: "t", name: "Title" },
        { type: "thread/nameIgnored" }
      ]);
    } finally {
      await server.stop();
      rmSync(dir, { recursive: true, force: true });
    }
  }, 30000);

  it.skipIf(process.platform !== "win32")("starts Windows command shims through the native bridge", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny native shim "));
    const fixture = join(dir, "fixture.exe");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    try {
      for (const extension of ["cmd", "bat"]) {
        const shim = join(dir, `codex entry.${extension}`);
        const trace = join(dir, `trace-${extension}.txt`);
        writeFileSync(shim, '@echo off\r\n"%~dp0fixture.exe" %*\r\n');
        const server = new CodexAppServer({ profile: "host", binary: shim, codexHome: dir, cwd: dir,
          nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: trace }, requestTimeoutMs: 5000 });
        try {
          await server.start();
          const hooks = await server.protocol.request<{ data: Array<{ hooks: Array<{ command: string }> }> }>("hooks/list", { cwds: [dir] });
          const context = (server as unknown as { bashContext: { command: string } }).bashContext;
          expect(hooks.data[0]?.hooks[0]?.command).toBe(context.command);
          await expect(server.pauseThreadGoal("t")).rejects.toMatchObject({ code: "GOAL_RECOVERY_UNAVAILABLE" });
          expect(readFileSync(trace, "utf8")).toContain("INITIALIZED");
        } finally {
          await server.stop();
        }
      }
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  }, 30000);

  it("executes Kody commands over the real native bridge", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-command-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const trace = join(dir, "trace.txt");
    const server = new CodexAppServer({
      profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: trace }, requestTimeoutMs: 5000
    });
    const 诊断: string[] = [];
    server.on("stderr", (line) => 诊断.push(`stderr: ${line}`));
    server.on("unhealthy", (error) => 诊断.push(`unhealthy: ${error.message}`));
    server.on("exit", (code, signal) => 诊断.push(`exit: ${code} ${signal}`));
    let 业务错误: unknown;
    try {
      await server.start();
      await expect(server.执行原生命令(
        "/kody help", dir
      )).resolves.toMatchObject({
        command: {
          namespace: "kody",
          command: {
            action: "help"
          }
        }
      });
      await expect(server.执行原生命令(
        "/kody status --repo ../Twinny", dir
      )).rejects.toMatchObject({ code: "COMMAND_INVALID_ARGUMENT" });
    } catch (错误) {
      业务错误 = 错误;
      throw new Error(`${String(错误)}; diagnostics=${诊断.join(" | ")}`, { cause: 错误 });
    } finally {
      try {
        await server.stop();
      } catch (停止错误) {
        if (业务错误 !== undefined) {
          throw new AggregateError([业务错误, 停止错误], "Kody command routing and bridge cleanup both failed");
        }
        throw 停止错误;
      } finally {
        rmSync(dir, { recursive: true, force: true });
      }
    }
  }, 30000);

  it("denies guest Kody operations over the real native bridge", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-guest-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const server = new CodexAppServer({
      profile: "guest", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: join(dir, "trace.txt") }, requestTimeoutMs: 5000
    });
    try {
      await server.start();
      await expect(server.执行原生命令("/kody help", dir)).resolves.toMatchObject({ command: { namespace: "kody" } });
      for (const command of ["/kody status", "/kody findings", "/kody sync", "/kody review"]) {
        await expect(server.执行原生命令(command, dir)).rejects.toMatchObject({ code: "COMMAND_PERMISSION_DENIED" });
      }
    } finally {
      await server.stop();
      rmSync(dir, { recursive: true, force: true });
    }
  }, 30000);

  it("probes configuration and Goal events over the real bridge with a simulated upstream", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-appserver-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const trace = join(dir, "trace.txt");
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: trace, TWINNY_FIXTURE_AUTORUN: "1" }, requestTimeoutMs: 5000 });
    writeFileSync(join(dir, "config.toml"), 'model = "test-model"\nmodel_provider = "test-provider"\nmodel_reasoning_effort = "high"\n');
    const diagnostics: string[] = [];
    server.on("stderr", (line) => diagnostics.push(line));
    server.on("unhealthy", (error) => diagnostics.push(`unhealthy: ${error.message}`));
    server.on("exit", (code, signal) => diagnostics.push(`exit: ${code} ${signal}`));
    try {
      await server.start();
      const events: string[] = [];
      server.on("notification", (message) => { if (message.method === "turn/started") events.push("raw"); });
      let release!: () => void;
      let started!: () => void;
      const gate = new Promise<void>((resolve) => { release = resolve; });
      const turnStarted = new Promise<void>((resolve) => { started = resolve; });
      let finish!: () => void;
      const finishGate = new Promise<void>((resolve) => { finish = resolve; });
      const result = server.runGoal({ threadId: "t", cwd: dir, triggerOpenId: "ou_boundary",
        onRequestUserInput: async (_request, responder) => { await finishGate; responder.respond({ answers: {} }); },
        onTurnStarted: async () => { events.push("derived"); started(); await gate; }
      });
      await Promise.race([turnStarted, result.then(() => { throw new Error("Goal ended before turn started"); })])
        .catch((error: unknown) => { throw new Error(`Goal failed: ${String(error)}; trace=${readFileSync(trace, "utf8")}; stderr=${diagnostics.join("")}`); });
      const context = (server as unknown as { bashContext: { directory: string } }).bashContext;
      let hookFinished = false;
      const hookResult = execa(process.execPath, [join(context.directory, "hook.cjs")], {
        input: JSON.stringify({ tool_name: "Bash", session_id: "t", turn_id: "old", tool_input: { command: "echo ok" } })
      }).then((value) => { hookFinished = true; return value; });
      void hookResult.catch(() => undefined);
      await new Promise((resolve) => setTimeout(resolve, 400));
      expect(hookFinished).toBe(false);
      release();
      const hookOutput = JSON.parse((await hookResult.catch((error: unknown) => {
        throw new Error(`Hook failed: ${String(error)}; trace=${readFileSync(trace, "utf8")}; stderr=${diagnostics.join("")}`);
      })).stdout).hookSpecificOutput;
      expect(hookOutput.permissionDecision).toBe("allow");
      expect(hookOutput.updatedInput.command).toContain("ou_boundary");
      finish();
      expect(await result).toMatchObject({ threadId: "t", status: "interrupted" });
      expect(events.indexOf("raw")).toBeGreaterThanOrEqual(0);
      expect(events.indexOf("derived")).toBeGreaterThan(events.indexOf("raw"));
      const recorded = readFileSync(trace, "utf8");
      expect(recorded.match(/START\n/g)).toHaveLength(1);
      expect(recorded).toContain("INITIALIZED");
      const requests = recorded.split("\n").filter((line) => line.startsWith("RPC="))
        .map((line) => JSON.parse(line.slice(4)) as { method?: string; params?: Record<string, unknown> });
      const methods = requests.map((request) => request.method);
      expect(methods.slice(0, 6)).toEqual(["initialize", "initialized", "hooks/list", "thread/resume", "thread/settings/update", "thread/settings/update"]);
      const snapshots = methods.slice(6, -2);
      expect(snapshots.length).toBeGreaterThanOrEqual(1);
      expect(snapshots.length).toBeLessThanOrEqual(2);
      expect(snapshots.every((method) => method === "thread/goal/get")).toBe(true);
      expect(methods.slice(-2)).toEqual([undefined, undefined]);
      expect(methods.indexOf("hooks/list")).toBeLessThan(methods.indexOf("thread/resume"));
      expect(methods.lastIndexOf("thread/settings/update")).toBeLessThan(methods.indexOf("thread/goal/get"));
      const resume = requests.find((request) => request.method === "thread/resume");
      expect(resume?.params).toMatchObject({ threadId: "t", model: "test-model", modelProvider: "test-provider", config: {
        model_provider: "test-provider", model_reasoning_effort: "high", "hooks.state": { context: { trusted_hash: "sha256:context" } }
      } });
      const defaultMode = requests.filter((request) => request.method === "thread/settings/update").at(-1);
      const modelUpdate = requests.find((request) => request.method === "thread/settings/update");
      expect(modelUpdate?.params).toMatchObject({ threadId: "t", model: "test-model", effort: "high" });
      expect(defaultMode?.params).toMatchObject({ collaborationMode: { mode: "default", settings: { model: "test-model", reasoning_effort: "high" } } });
      expect(recorded).toContain('"id":"approval-id"');
      expect(recorded).toContain('"code":-32603');
      expect(recorded).toContain('"twinnyCode":"TWINNY_UNSUPPORTED_SERVER_REQUEST"');
      expect(recorded).toContain(`HOME=${dir}`);
      await server.stop();
      expect(diagnostics.join("\n")).toContain("[REDACTED]");
      expect(diagnostics.join("\n")).not.toContain("fixture-secret");
      expect(recorded).toContain("features.hooks=true");
      expect(recorded).toContain("hooks.PreToolUse=");
    } finally {
      await server.stop();
      rmSync(dir, { recursive: true, force: true });
    }
  }, 30000);

  it("reports repeated short turns while keeping the Goal active", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-short-turns-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    writeFileSync(join(dir, "config.toml"), 'model = "test-model"\nmodel_provider = "test-provider"\nmodel_reasoning_effort = "high"\n');
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: join(dir, "trace"), TWINNY_FIXTURE_SHORT_TURNS: "1" }, requestTimeoutMs: 5000 });
    let release!: () => void;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    let observed!: () => void;
    const diagnostic = new Promise<void>((resolve) => { observed = resolve; });
    const events: string[] = [];
    let report: unknown;
    let timer: ReturnType<typeof setTimeout> | undefined;
    server.on("notification", (message) => events.push(message.method));
    server.on("goalDiagnostic", (value) => { report = value; });
    server.on("stderr", (line) => { events.push(line); if (line.includes("GOAL_SHORT_TURN_DIAGNOSTIC")) observed(); });
    try {
      await server.start();
      const result = server.runGoal({ threadId: "t", cwd: dir,
        onRequestUserInput: async (_request, responder) => { await gate; responder.respond({ answers: {} }); } });
      await Promise.race([
        diagnostic,
        result.then(() => { throw new Error("Goal ended before diagnostic"); }),
        new Promise<never>((_, reject) => { timer = setTimeout(() => reject(new Error(`Diagnostic timed out: ${events.join(", ")}`)), 8000); })
      ]);
      expect(report).toMatchObject({ threadId: "t", report: { requestedModel: "test-model", requestedProvider: "test-provider", confirmedModel: "test-model",
        confirmedProvider: "test-provider", turns: [{ status: "completed" }, { status: "completed" }, { status: "completed" }] } });
      expect(report).toMatchObject({ report: { evidence: expect.arrayContaining([
        { source: "harness", kind: "turn_started" },
        { source: "transport", kind: "response_stream_disconnected" }
      ]) } });
      expect(JSON.stringify(report)).not.toContain("private-error");
      release();
      expect(await result).toMatchObject({ threadId: "t", status: "interrupted" });
    } finally {
      if (timer) clearTimeout(timer);
      release();
      await server.stop();
      rmSync(dir, { recursive: true, force: true });
    }
  }, 30000);

  it("routes active Goal turn controls through the native production bridge", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-turn-control-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    writeFileSync(join(dir, "config.toml"), 'model = "test-model"\nmodel_provider = "test-provider"\nmodel_reasoning_effort = "high"\n');
    const trace = join(dir, "trace.txt");
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: trace, TWINNY_FIXTURE_AUTORUN: "1", TWINNY_FIXTURE_TURN_BEFORE_GOAL: "1" }, requestTimeoutMs: 5000 });
    let finish!: () => void;
    const gate = new Promise<void>((resolve) => { finish = resolve; });
    let started!: () => void;
    const ready = new Promise<void>((resolve) => { started = resolve; });
    try {
      await server.start();
      const result = server.runGoal({ threadId: "t", cwd: dir,
        onTurnStarted: (turn) => { if (turn === "current") started(); },
        onRequestUserInput: async (_request, responder) => { await gate; responder.respond({ answers: {} }); } });
      await Promise.race([ready, result.then(() => { throw new Error("Goal ended before turn started"); })]);
      await server.steerTurn({ threadId: "t", turnId: "current", text: "continue" });
      await server.interruptTurn({ threadId: "t", turnId: "current" });
      finish();
      expect(await result).toMatchObject({ threadId: "t", status: "interrupted" });
      const requests = readFileSync(trace, "utf8").split("\n").filter((line) => line.startsWith("RPC="))
        .map((line) => JSON.parse(line.slice(4)) as { method?: string; params?: unknown });
      expect(requests.find((request) => request.method === "turn/steer")?.params)
        .toMatchObject({ threadId: "t", expectedTurnId: "current", input: [{ type: "text", text: "continue" }] });
      expect(requests.find((request) => request.method === "turn/interrupt")?.params)
        .toMatchObject({ threadId: "t", turnId: "current" });
    } finally {
      finish();
      await server.stop();
      rmSync(dir, { recursive: true, force: true });
    }
  }, 30000);

  it("blocks a new Goal after an active bridge stops with an unknown outcome", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-restart-fence-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    writeFileSync(join(dir, "config.toml"), 'model = "test-model"\nmodel_provider = "test-provider"\nmodel_reasoning_effort = "high"\n');
    const trace = join(dir, "trace.txt");
    const create = () => new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: trace }, requestTimeoutMs: 5000 });
    const first = create();
    const second = create();
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      await first.start();
      let ready!: () => void;
      const snapshot = new Promise<void>((resolve) => { ready = resolve; });
      const firstResult = first.runGoal({ threadId: "t", cwd: dir, onGoalUpdated: ready });
      const firstFailure = expect(firstResult).rejects.toThrow();
      await Promise.race([snapshot, firstResult.then(() => { throw new Error("Goal ended before snapshot"); })]);
      await first.stop();
      await firstFailure;
      const before = readFileSync(trace, "utf8").split('"method":"thread/resume"').length - 1;
      await second.start();
      await expect(Promise.race([
        second.runGoal({ threadId: "t", cwd: dir, onGoalUpdated: () => { throw new Error("restart fence allowed another Goal snapshot"); } }),
        new Promise<never>((_, reject) => { timer = setTimeout(() => reject(new Error("restart fence did not reject")), 7000); })
      ])).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
      const after = readFileSync(trace, "utf8").split('"method":"thread/resume"').length - 1;
      expect(after).toBe(before);
    } finally {
      if (timer) clearTimeout(timer);
      await first.stop();
      await second.stop();
      rmSync(dir, { recursive: true, force: true });
    }
  }, 30000);

  it("settles an active Goal when stopped", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-stop-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: join(dir, "trace") }, requestTimeoutMs: 5000 });
    writeFileSync(join(dir, "config.toml"), 'model = "test-model"\nmodel_provider = "test-provider"\nmodel_reasoning_effort = "high"\n');
    try {
      await server.start();
      let ready!: () => void;
      const snapshot = new Promise<void>((resolve) => { ready = resolve; });
      const result = server.runGoal({ threadId: "t", cwd: dir, onGoalUpdated: ready });
      const rejected = expect(result).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
      await Promise.race([snapshot, result.then(() => { throw new Error("Goal ended before snapshot"); })]);
      await server.stop();
      await rejected;
      await expect(server.runGoal({ threadId: "t", cwd: dir })).rejects.toMatchObject({
        code: "CODEX_THREAD_GOAL_UNAVAILABLE"
      });
    } finally { await server.stop(); rmSync(dir, { recursive: true, force: true }); }
  }, 30000);

  it("does not dispatch a Goal when the resumed provider differs", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-provider-fail-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const trace = join(dir, "trace.txt");
    writeFileSync(join(dir, "config.toml"), 'model = "test-model"\nmodel_provider = "test-provider"\nmodel_reasoning_effort = "high"\n');
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: trace, TWINNY_FIXTURE_WRONG_PROVIDER: "1" }, requestTimeoutMs: 5000 });
    try {
      await server.start();
      await expect(server.runGoal({ threadId: "t", cwd: dir })).rejects.toThrow();
      const recorded = readFileSync(trace, "utf8");
      expect(recorded).toContain('"method":"thread/resume"');
      expect(recorded).not.toContain('"method":"thread/settings/update"');
      expect(recorded).not.toContain('"method":"thread/goal/get"');
      expect(recorded).not.toContain('"method":"thread/goal/set"');
    } finally { await server.stop(); rmSync(dir, { recursive: true, force: true }); }
  }, 30000);

  it("does not dispatch a Goal when model settings are rejected", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-model-fail-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const trace = join(dir, "trace.txt");
    writeFileSync(join(dir, "config.toml"), 'model = "test-model"\nmodel_provider = "test-provider"\nmodel_reasoning_effort = "high"\n');
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: trace, TWINNY_FIXTURE_FAIL_MODEL: "1" }, requestTimeoutMs: 5000 });
    try {
      await server.start();
      await expect(server.runGoal({ threadId: "t", cwd: dir })).rejects.toThrow();
      await expect(server.runGoal({ threadId: "t", cwd: dir })).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
      const recorded = readFileSync(trace, "utf8");
      expect(recorded).toContain('"method":"thread/settings/update"');
      expect(recorded.match(/"method":"thread\/resume"/g)).toHaveLength(1);
      expect(recorded).not.toContain('"method":"thread/goal/get"');
      expect(recorded).not.toContain('"method":"thread/goal/set"');
      expect(recorded).not.toContain('"collaborationMode"');
    } finally { await server.stop(); rmSync(dir, { recursive: true, force: true }); }
  }, 30000);

  it("does not dispatch a Goal when native default mode is rejected", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-mode-fail-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const trace = join(dir, "trace.txt");
    writeFileSync(join(dir, "config.toml"), 'model = "test-model"\nmodel_provider = "test-provider"\nmodel_reasoning_effort = "high"\n');
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: trace, TWINNY_FIXTURE_FAIL_DEFAULT: "1" }, requestTimeoutMs: 5000 });
    try {
      await server.start();
      await expect(server.runGoal({ threadId: "t", cwd: dir })).rejects.toThrow();
      const recorded = readFileSync(trace, "utf8");
      expect(recorded).toContain('"collaborationMode"');
      expect(recorded).not.toContain('"method":"thread/goal/get"');
      expect(recorded).not.toContain('"method":"thread/goal/set"');
    } finally { await server.stop(); rmSync(dir, { recursive: true, force: true }); }
  }, 30000);

  it("blocks unconnected native Goal control operations before upstream writes", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-goal-blocked-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const trace = join(dir, "trace.txt");
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: trace }, requestTimeoutMs: 5000 });
    try {
      await server.start();
      await expect(server.setThreadGoal("t", "objective")).rejects.toMatchObject({ code: "GOAL_RECOVERY_UNAVAILABLE" });
      await expect(server.clearThreadGoal("t")).rejects.toMatchObject({ code: "GOAL_RECOVERY_UNAVAILABLE" });
      await expect(server.pauseThreadGoal("t")).rejects.toMatchObject({ code: "GOAL_RECOVERY_UNAVAILABLE" });
      await server.stop();
      const recorded = readFileSync(trace, "utf8");
      expect(recorded).not.toContain('"method":"thread/resume"');
      expect(recorded).not.toContain('"method":"hooks/list"');
      expect(recorded).not.toContain('"method":"thread/goal/');
    } finally { await server.stop(); rmSync(dir, { recursive: true, force: true }); }
  }, 30000);

  it("reads a Goal through the native production entry under the Rust lease", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-goal-read-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const trace = join(dir, "trace.txt");
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: trace, TWINNY_FIXTURE_RECOVERY: "1" }, requestTimeoutMs: 5000 });
    try {
      await server.start();
      await expect(server.getThreadGoal("t")).resolves.toMatchObject({ threadId: "t", objective: "recover", status: "active" });
      const recorded = readFileSync(trace, "utf8");
      expect(recorded).toContain('"method":"thread/goal/get"');
      expect(recorded).not.toContain('"method":"thread/goal/set"');
      expect(recorded).not.toContain('"method":"thread/resume"');
    } finally { await server.stop(); rmSync(dir, { recursive: true, force: true }); }
  }, 30000);

  it("recovers a Goal through the native production entry with ordered approval", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-recovery-live-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const trace = join(dir, "trace.txt");
    writeFileSync(join(dir, "config.toml"), 'model = "test-model"\nmodel_provider = "test-provider"\nmodel_reasoning_effort = "high"\n');
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: trace, TWINNY_FIXTURE_RECOVERY: "1" }, requestTimeoutMs: 5000 });
    const turns: string[] = [];
    let approvals = 0;
    try {
      await server.start();
      const result = await server.resumeGoal({ threadId: "t", cwd: dir,
        onTurnStarted: (turn) => { turns.push(turn); },
        onRequestUserInput: async (_request, responder) => { approvals++; responder.respond({ answers: {} }); }
      });
      expect(result).toMatchObject({ threadId: "t", status: "interrupted" });
      expect(turns).toContain("current");
      expect(approvals).toBe(1);
      const requests = readFileSync(trace, "utf8").split("\n").filter((line) => line.startsWith("RPC="))
        .map((line) => JSON.parse(line.slice(4)) as { method?: string; params?: Record<string, unknown> });
      const mutations = requests.filter((request) => request.method === "thread/goal/set").map((request) => request.params);
      expect(mutations).toEqual([
        expect.objectContaining({ threadId: "t", status: "paused", origin: "automatic" }),
        expect.objectContaining({ threadId: "t", status: "active", origin: "automatic" })
      ]);
      expect(requests.findIndex((request) => request.method === "thread/resume"))
        .toBeGreaterThan(requests.findIndex((request) => request.method === "thread/goal/set"));
    } finally { await server.stop(); rmSync(dir, { recursive: true, force: true }); }
  }, 30000);

  it("reports a missing Goal from native recovery and blocks an unverified retry", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-recovery-missing-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const trace = join(dir, "trace.txt");
    writeFileSync(join(dir, "config.toml"), 'model = "test-model"\nmodel_provider = "test-provider"\nmodel_reasoning_effort = "high"\n');
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: trace, TWINNY_FIXTURE_RECOVERY: "1", TWINNY_FIXTURE_MISSING_GOAL: "1" }, requestTimeoutMs: 5000 });
    try {
      await server.start();
      await expect(server.resumeGoal({ threadId: "t", cwd: dir })).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_MISSING" });
      await expect(server.resumeGoal({ threadId: "t", cwd: dir })).rejects.toMatchObject({ code: "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" });
      const recorded = readFileSync(trace, "utf8");
      expect(recorded).not.toContain('"method":"thread/goal/set"');
      expect(recorded).not.toContain('"method":"thread/resume"');
    } finally { await server.stop(); rmSync(dir, { recursive: true, force: true }); }
  }, 30000);

  it("serializes a user pause with native recovery and preserves its origin", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-recovery-pause-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const trace = join(dir, "trace.txt");
    writeFileSync(join(dir, "config.toml"), 'model = "test-model"\nmodel_provider = "test-provider"\nmodel_reasoning_effort = "high"\n');
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: trace, TWINNY_FIXTURE_RECOVERY: "1" }, requestTimeoutMs: 5000 });
    let paused: ReturnType<typeof server.pauseThreadGoal> | undefined;
    try {
      await server.start();
      const result = await server.resumeGoal({ threadId: "t", cwd: dir,
        onRequestUserInput: async (_request, responder) => {
          paused = server.pauseThreadGoal("t");
          try { await paused; } finally { responder.respond({ answers: {} }); }
        }
      });
      expect(result).toMatchObject({ threadId: "t", status: "interrupted" });
      expect(await paused).toMatchObject({ threadId: "t", status: "paused" });
      const requests = readFileSync(trace, "utf8").split("\n").filter((line) => line.startsWith("RPC="))
        .map((line) => JSON.parse(line.slice(4)) as { method?: string; params?: Record<string, unknown> });
      expect(requests.filter((request) => request.method === "thread/goal/set").map((request) => request.params))
        .toEqual([
          expect.objectContaining({ status: "paused", origin: "automatic" }),
          expect.objectContaining({ status: "active", origin: "automatic" }),
          expect.objectContaining({ status: "paused", origin: "user" })
        ]);
    } finally { await server.stop(); rmSync(dir, { recursive: true, force: true }); }
  }, 30000);

  it("updates a running Goal through the native production entry", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-run-update-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const trace = join(dir, "trace.txt");
    writeFileSync(join(dir, "config.toml"), 'model = "test-model"\nmodel_provider = "test-provider"\nmodel_reasoning_effort = "high"\n');
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: trace, TWINNY_FIXTURE_RECOVERY: "1" }, requestTimeoutMs: 5000 });
    let updated: ReturnType<typeof server.setThreadGoal> | undefined;
    try {
      await server.start();
      const result = await server.runGoal({ threadId: "t", cwd: dir, objective: "run",
        onRequestUserInput: async (_request, responder) => {
          updated = server.setThreadGoal("t", "new objective");
          try { await updated; } finally { responder.respond({ answers: {} }); }
        }
      });
      expect(result).toMatchObject({ threadId: "t", status: "interrupted" });
      expect(await updated).toMatchObject({ threadId: "t", objective: "new objective" });
      const requests = readFileSync(trace, "utf8").split("\n").filter((line) => line.startsWith("RPC="))
        .map((line) => JSON.parse(line.slice(4)) as { method?: string; params?: Record<string, unknown> });
      expect(requests.filter((request) => request.method === "thread/goal/set").map((request) => request.params))
        .toContainEqual(expect.objectContaining({ threadId: "t", objective: "new objective" }));
    } finally { await server.stop(); rmSync(dir, { recursive: true, force: true }); }
  }, 30000);

  it("pauses a running Goal through the native production entry", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-run-pause-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const trace = join(dir, "trace.txt");
    writeFileSync(join(dir, "config.toml"), 'model = "test-model"\nmodel_provider = "test-provider"\nmodel_reasoning_effort = "high"\n');
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: trace, TWINNY_FIXTURE_RECOVERY: "1" }, requestTimeoutMs: 5000 });
    let paused: ReturnType<typeof server.pauseThreadGoal> | undefined;
    try {
      await server.start();
      const result = await server.runGoal({ threadId: "t", cwd: dir, objective: "run",
        onRequestUserInput: async (_request, responder) => {
          paused = server.pauseThreadGoal("t");
          try { await paused; } finally { responder.respond({ answers: {} }); }
        }
      });
      expect(result).toMatchObject({ threadId: "t", status: "interrupted" });
      expect(await paused).toMatchObject({ threadId: "t", status: "paused" });
      const requests = readFileSync(trace, "utf8").split("\n").filter((line) => line.startsWith("RPC="))
        .map((line) => JSON.parse(line.slice(4)) as { method?: string; params?: Record<string, unknown> });
      expect(requests.filter((request) => request.method === "thread/goal/set").map((request) => request.params))
        .toEqual([expect.objectContaining({ objective: "run", origin: "user" }), expect.objectContaining({ status: "paused", origin: "user" })]);
    } finally { await server.stop(); rmSync(dir, { recursive: true, force: true }); }
  }, 30000);

  it("does not use legacy recovery when the native bridge is selected", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-recovery-"));
    const server = new CodexAppServer({ profile: "host", binary: "unused", codexHome: dir, nativeBridgeBinary: bridge! });
    try {
      await expect(server.resumeGoal({ threadId: "t", cwd: dir })).rejects.toMatchObject({ code: "GOAL_RECOVERY_UNAVAILABLE" });
      expect(() => server.protocol).toThrow("not started");
    } finally { rmSync(dir, { recursive: true, force: true }); }
  });

  it("cleans up when the upstream rejects initialize without starting another upstream", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-init-fail-"));
    const fixture = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/appserver_native_fixture.rs", import.meta.url));
    execFileSync("rustc", [source, "-o", fixture]);
    const trace = join(dir, "trace.txt");
    const server = new CodexAppServer({ profile: "host", binary: fixture, codexHome: dir, cwd: dir,
      nativeBridgeBinary: bridge!, env: { ...process.env, TWINNY_FIXTURE_TRACE: trace, TWINNY_FIXTURE_FAIL_INITIALIZE: "1" }, requestTimeoutMs: 5000 });
    try {
      await expect(server.start()).rejects.toMatchObject({ code: "CODEX_REQUEST_FAILED" });
      const recorded = readFileSync(trace, "utf8");
      expect(recorded.match(/START\n/g)).toHaveLength(1);
      expect(recorded).not.toContain("INITIALIZED");
      expect(() => server.protocol).toThrow("not started");
    } finally { await server.stop(); rmSync(dir, { recursive: true, force: true }); }
  }, 30000);

  it("fails without falling back when the bridge binary is missing", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-native-missing-"));
    const server = new CodexAppServer({ profile: "host", binary: join(dir, "must-not-run"), codexHome: dir,
      nativeBridgeBinary: join(dir, "missing-bridge"), requestTimeoutMs: 1000 });
    try { await expect(server.start()).rejects.toThrow(); }
    finally { await server.stop(); rmSync(dir, { recursive: true, force: true }); }
  }, 15000);
});
