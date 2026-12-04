import fs from "node:fs";
import { EventEmitter } from "node:events";
import os from "node:os";
import path from "node:path";
import { parse, type TomlTable } from "smol-toml";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  CodexAppServer,
  ProfileCodexAppServerPool,
  buildCodexAppServerSpawnOptions,
  buildCodexAppServerEnv,
  createCodexAppServerProcessTreeTarget,
  parseCodexCliVersionOutput,
  resolveCodexTuiClientInfoVersion,
  terminateCodexAppServerProcessTree
} from "./appserver.js";

const tempDirs: string[] = [];

afterEach(() => {
  for (const dir of tempDirs.splice(0)) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

describe("buildCodexAppServerEnv", () => {
  it("inherits daemon environment and always sets profile-specific CODEX_HOME", () => {
    const daemonBin = path.join(os.tmpdir(), "twinny-daemon-bin");
    const codexHome = path.resolve("/tmp/twinny/profiles/guest/codex");
    const env = buildCodexAppServerEnv(codexHome, {
      PATH: daemonBin,
      HOME: "/Users/example",
      LANG: "en_US.UTF-8",
      TWINNY_LARK_APP_SECRET: "secret",
      OPENAI_API_KEY: "also-secret",
      CODEX_HOME: "/tmp/source-codex-home",
      NO_COLOR: "0"
    });

    expect(env).toMatchObject({
      HOME: "/Users/example",
      LANG: "en_US.UTF-8",
      TWINNY_LARK_APP_SECRET: "secret",
      OPENAI_API_KEY: "also-secret",
      CODEX_HOME: codexHome,
      NO_COLOR: "0"
    });
    expect(env.PATH?.split(path.delimiter)).toContain(path.dirname(process.execPath));
    expect(env.PATH?.split(path.delimiter)).toContain(daemonBin);
  });

  it("keeps the current Node executable available for npm-style Codex shims", () => {
    const daemonBin = path.join(os.tmpdir(), "twinny-daemon-bin");
    const env = buildCodexAppServerEnv("/tmp/twinny/profiles/guest/codex", { PATH: daemonBin });

    const pathEntries = env.PATH?.split(path.delimiter) ?? [];
    expect(pathEntries[0]).toBe(path.dirname(process.execPath));
    expect(pathEntries).toContain(daemonBin);
  });
});

describe("Codex app-server process tree", () => {
  it("spawns POSIX app-servers in an isolated process group without applying POSIX semantics on Windows", () => {
    const base = { cwd: "/tmp/twinny", env: { PATH: "/usr/bin" } };

    expect(buildCodexAppServerSpawnOptions(base, "darwin")).toMatchObject({
      detached: true,
      windowsHide: false,
      stdio: ["pipe", "pipe", "pipe"]
    });
    expect(buildCodexAppServerSpawnOptions(base, "linux")).toMatchObject({ detached: true, windowsHide: false });
    expect(buildCodexAppServerSpawnOptions(base, "win32")).toMatchObject({ detached: false, windowsHide: true });
  });

  it("signals a POSIX process group by negative PGID and deduplicates repeated cleanup", async () => {
    const killProcess = vi.fn((): true => true);
    const killChild = vi.fn(() => true);
    const target = createCodexAppServerProcessTreeTarget({ pid: 43210, kill: killChild }, "darwin", true);

    await expect(terminateCodexAppServerProcessTree(target, "SIGTERM", { killProcess })).resolves.toBe(true);
    await expect(terminateCodexAppServerProcessTree(target, "SIGTERM", { killProcess })).resolves.toBe(true);

    expect(killProcess).toHaveBeenCalledOnce();
    expect(killProcess).toHaveBeenCalledWith(-43210, "SIGTERM");
    expect(killChild).not.toHaveBeenCalled();
  });

  it("treats missing POSIX process groups as an idempotent successful cleanup", async () => {
    const missing = Object.assign(new Error("missing process group"), { code: "ESRCH" });
    const killProcess = vi.fn((): true => {
      throw missing;
    });
    const target = createCodexAppServerProcessTreeTarget({ pid: 43211, kill: vi.fn() }, "linux", true);

    await expect(terminateCodexAppServerProcessTree(target, "SIGKILL", { killProcess })).resolves.toBe(true);
  });

  it("rejects EPERM when the isolated POSIX process group was never reached", async () => {
    const permissionDenied = Object.assign(new Error("permission denied"), { code: "EPERM" });
    const killProcess = vi.fn((): true => {
      throw permissionDenied;
    });
    const target = createCodexAppServerProcessTreeTarget({ pid: 43215, kill: vi.fn() }, "darwin", true);

    await expect(terminateCodexAppServerProcessTree(target, "SIGKILL", { killProcess })).rejects.toBe(permissionDenied);
  });

  it("accepts Darwin's partial-success EPERM when escalating a previously reached group", async () => {
    const permissionDenied = Object.assign(new Error("permission denied"), { code: "EPERM" });
    const killProcess = vi.fn((_pid: number, signal: NodeJS.Signals): true => {
      if (signal === "SIGKILL") {
        throw permissionDenied;
      }
      return true;
    });
    const target = createCodexAppServerProcessTreeTarget({ pid: 43216, kill: vi.fn() }, "darwin", true);

    await expect(terminateCodexAppServerProcessTree(target, "SIGTERM", { killProcess })).resolves.toBe(true);
    await expect(terminateCodexAppServerProcessTree(target, "SIGKILL", { killProcess })).resolves.toBe(true);

    expect(killProcess).toHaveBeenNthCalledWith(1, -43216, "SIGTERM");
    expect(killProcess).toHaveBeenNthCalledWith(2, -43216, "SIGKILL");
  });

  it("does not apply Darwin's process-group EPERM semantics on Linux", async () => {
    const permissionDenied = Object.assign(new Error("permission denied"), { code: "EPERM" });
    const killProcess = vi.fn((_pid: number, signal: NodeJS.Signals): true => {
      if (signal === "SIGKILL") {
        throw permissionDenied;
      }
      return true;
    });
    const target = createCodexAppServerProcessTreeTarget({ pid: 43217, kill: vi.fn() }, "linux", true);

    await expect(terminateCodexAppServerProcessTree(target, "SIGTERM", { killProcess })).resolves.toBe(true);
    await expect(terminateCodexAppServerProcessTree(target, "SIGKILL", { killProcess })).rejects.toBe(permissionDenied);
  });

  it("does not let stale cleanup kill a new process tree that reused the old PID", async () => {
    const killProcess = vi.fn((): true => true);
    const oldTarget = createCodexAppServerProcessTreeTarget({ pid: 43212, kill: vi.fn() }, "darwin", true);
    const currentTarget = createCodexAppServerProcessTreeTarget({ pid: 43212, kill: vi.fn() }, "darwin", true);

    await expect(
      terminateCodexAppServerProcessTree(oldTarget, "SIGKILL", { killProcess, currentTarget })
    ).resolves.toBe(false);
    expect(killProcess).not.toHaveBeenCalled();
  });

  it("refuses to target Twinny's own PID as a process group", async () => {
    const killProcess = vi.fn((): true => true);
    const killChild = vi.fn(() => true);
    const target = createCodexAppServerProcessTreeTarget({ pid: process.pid, kill: killChild }, "darwin", true);

    await expect(terminateCodexAppServerProcessTree(target, "SIGKILL", { killProcess })).resolves.toBe(false);
    expect(killProcess).not.toHaveBeenCalled();
    expect(killChild).not.toHaveBeenCalled();
  });

  it("uses the Windows tree terminator and falls back to the direct child on taskkill failure", async () => {
    const killChild = vi.fn(() => true);
    const treeKill = vi.fn(async () => undefined);
    const target = createCodexAppServerProcessTreeTarget({ pid: 43213, kill: killChild }, "win32", false);

    await expect(
      terminateCodexAppServerProcessTree(target, "SIGTERM", { killWindowsTree: treeKill })
    ).resolves.toBe(true);
    expect(treeKill).toHaveBeenCalledWith(43213, "SIGTERM");
    expect(killChild).not.toHaveBeenCalled();

    const fallbackTarget = createCodexAppServerProcessTreeTarget({ pid: 43214, kill: killChild }, "win32", false);
    await expect(
      terminateCodexAppServerProcessTree(fallbackTarget, "SIGKILL", {
        killWindowsTree: vi.fn(async () => {
          throw new Error("taskkill unavailable");
        })
      })
    ).resolves.toBe(true);
    expect(killChild).toHaveBeenCalledWith("SIGKILL");
  });
});

describe("CodexAppServer", () => {
  it("retries model settings after loading a cold thread", async () => {
    const tempDir = makeTempDir();
    const captureFile = path.join(tempDir, "requests.ndjson");
    const codexHome = path.join(tempDir, "codex-home");
    const workspace = path.join(tempDir, "workspace");
    fs.mkdirSync(workspace, { recursive: true });
    writeCodexModelConfig(codexHome);
    const server = new CodexAppServer({
      profile: "guest", binary: createFakeCodexBinary(tempDir, captureFile, { coldThread: true }),
      codexHome, requestTimeoutMs: 2_000, clientVersion: "test",
      env: { PATH: process.env.PATH, HOME: tempDir }
    });
    try {
      await server.start();
      const resumed = await server.resumeThread("thread-existing", workspace);
      expect(resumed).toMatchObject({ model: "gpt-6.1-terra", reasoningEffort: "high" });
      await server.startTurn({ threadId: "thread-existing", text: "hello", cwd: workspace });
      const requests = readCapturedMessages(captureFile);
      const methods = requests.map((request) => request.method);
      const resume = methods.indexOf("thread/resume");
      expect(methods.indexOf("thread/settings/update")).toBeLessThan(resume);
      expect(methods.lastIndexOf("thread/settings/update")).toBeGreaterThan(resume);
      expect(methods.lastIndexOf("thread/settings/update")).toBeLessThan(methods.indexOf("turn/start"));
      expect(requests.find((request) => request.method === "turn/start")).toBeDefined();
    } finally {
      await server.stop();
    }
  });

  it("reapplies model and effort after a warm resume resets server settings", async () => {
    const tempDir = makeTempDir();
    const captureFile = path.join(tempDir, "requests.ndjson");
    const codexHome = path.join(tempDir, "codex-home");
    const workspace = path.join(tempDir, "workspace");
    fs.mkdirSync(workspace, { recursive: true });
    writeCodexModelConfig(codexHome);
    const server = new CodexAppServer({
      profile: "guest", binary: createFakeCodexBinary(tempDir, captureFile, { resetSettingsOnResume: true }),
      codexHome, requestTimeoutMs: 2_000, clientVersion: "test",
      env: { PATH: process.env.PATH, HOME: tempDir }
    });
    try {
      await server.start();
      const resumed = await server.resumeThread("thread-existing", workspace);
      expect(resumed).toMatchObject({ model: "gpt-6.1-terra", reasoningEffort: "high" });
      await server.startTurn({ threadId: "thread-existing", text: "hello", cwd: workspace });
      const requests = readCapturedMessages(captureFile);
      const methods = requests.map((request) => request.method);
      expect(methods.indexOf("thread/resume")).toBeLessThan(methods.lastIndexOf("thread/settings/update"));
      expect(methods.lastIndexOf("thread/settings/update")).toBeLessThan(methods.indexOf("turn/start"));
      expect(requests.find((request) => request.method === "observed/effective"))
        .toMatchObject({ model: "gpt-6.1-terra", effort: "high" });
    } finally {
      await server.stop();
    }
  });

  it("applies settings to the thread returned by resume when its ID changes", async () => {
    const tempDir = makeTempDir();
    const captureFile = path.join(tempDir, "requests.ndjson");
    const codexHome = path.join(tempDir, "codex-home");
    const workspace = path.join(tempDir, "workspace");
    fs.mkdirSync(workspace, { recursive: true });
    writeCodexModelConfig(codexHome);
    const server = new CodexAppServer({
      profile: "guest", binary: createFakeCodexBinary(tempDir, captureFile, { resumeThreadId: "thread-new", resetSettingsOnResume: true }),
      codexHome, requestTimeoutMs: 2_000, clientVersion: "test",
      env: { PATH: process.env.PATH, HOME: tempDir }
    });
    try {
      await server.start();
      const resumed = await server.resumeThread("thread-existing", workspace);
      expect(resumed).toMatchObject({ thread: { id: "thread-new" }, model: "gpt-6.1-terra", reasoningEffort: "high" });
      const updates = readCapturedMessages(captureFile).filter((request) => request.method === "thread/settings/update");
      expect(updates.map((request) => (request.params as { threadId: string }).threadId)).toEqual(["thread-existing", "thread-new"]);
      await server.startTurn({ threadId: "thread-new", text: "hello", cwd: workspace });
    } finally {
      await server.stop();
    }
  });

  it("does not update the returned thread when its provider differs", async () => {
    const tempDir = makeTempDir();
    const captureFile = path.join(tempDir, "requests.ndjson");
    const codexHome = path.join(tempDir, "codex-home");
    const workspace = path.join(tempDir, "workspace");
    fs.mkdirSync(workspace, { recursive: true });
    writeCodexModelConfig(codexHome);
    const server = new CodexAppServer({
      profile: "guest", binary: createFakeCodexBinary(tempDir, captureFile, { resumeThreadId: "thread-new", resumeProvider: "other" }),
      codexHome, requestTimeoutMs: 2_000, clientVersion: "test",
      env: { PATH: process.env.PATH, HOME: tempDir }
    });
    try {
      await server.start();
      await expect(server.resumeThread("thread-existing", workspace)).rejects.toThrow("different provider");
      const updates = readCapturedMessages(captureFile).filter((request) => request.method === "thread/settings/update");
      expect(updates.map((request) => (request.params as { threadId: string }).threadId)).toEqual(["thread-existing"]);
    } finally {
      await server.stop();
    }
  });

  it("invalidates the returned thread cache when implicit resume changes its ID", async () => {
    const tempDir = makeTempDir();
    const captureFile = path.join(tempDir, "requests.ndjson");
    const codexHome = path.join(tempDir, "codex-home");
    const workspace = path.join(tempDir, "workspace");
    fs.mkdirSync(workspace, { recursive: true });
    writeCodexModelConfig(codexHome);
    const server = new CodexAppServer({
      profile: "guest", binary: createFakeCodexBinary(tempDir, captureFile, { resumeThreadId: "thread-new" }),
      codexHome, requestTimeoutMs: 2_000, clientVersion: "test",
      env: { PATH: process.env.PATH, HOME: tempDir }
    });
    try {
      await server.start();
      const cache = (server as unknown as { appliedThreadModelSettings: Map<string, string> }).appliedThreadModelSettings;
      cache.set("thread-new", "old cached signature");
      await expect(server.startTurn({ threadId: "thread-existing", text: "hello", cwd: workspace })).rejects.toThrow("different thread");
      expect(cache.has("thread-new")).toBe(false);
      expect(readCapturedMessages(captureFile).some((request) => request.method === "turn/start")).toBe(false);
    } finally {
      await server.stop();
    }
  });

  it("preserves a successful resume but blocks a turn when post-resume settings cannot be confirmed", async () => {
    const tempDir = makeTempDir();
    const captureFile = path.join(tempDir, "requests.ndjson");
    const codexHome = path.join(tempDir, "codex-home");
    const workspace = path.join(tempDir, "workspace");
    fs.mkdirSync(workspace, { recursive: true });
    writeCodexModelConfig(codexHome);
    const server = new CodexAppServer({
      profile: "guest", binary: createFakeCodexBinary(tempDir, captureFile, { failSettingsAfterResume: true }),
      codexHome, requestTimeoutMs: 2_000, clientVersion: "test",
      env: { PATH: process.env.PATH, HOME: tempDir }
    });
    try {
      await server.start();
      await expect(server.resumeThread("thread-existing", workspace)).resolves.toMatchObject({
        thread: { id: "thread-existing" }
      });
      await expect(server.startTurn({ threadId: "thread-existing", text: "hello", cwd: workspace }))
        .rejects.toMatchObject({ code: "CODEX_MODEL_SETTINGS_UNCONFIRMED" });
      expect(readCapturedMessages(captureFile).some((request) => request.method === "turn/start")).toBe(false);
    } finally {
      await server.stop();
    }
  });

  it("retries settings before starting a turn on a cold thread", async () => {
    const tempDir = makeTempDir();
    const captureFile = path.join(tempDir, "requests.ndjson");
    const codexHome = path.join(tempDir, "codex-home");
    const workspace = path.join(tempDir, "workspace");
    fs.mkdirSync(workspace, { recursive: true });
    writeCodexModelConfig(codexHome);
    const server = new CodexAppServer({
      profile: "guest", binary: createFakeCodexBinary(tempDir, captureFile, { coldThread: true }),
      codexHome, requestTimeoutMs: 2_000, clientVersion: "test",
      env: { PATH: process.env.PATH, HOME: tempDir }
    });
    try {
      await server.start();
      await expect(server.startTurn({ threadId: "thread-existing", text: "hello", cwd: workspace }))
        .resolves.toMatchObject({ status: "completed" });
      const methods = readCapturedMessages(captureFile).map((request) => request.method);
      expect(methods.filter((method) => method === "thread/settings/update")).toHaveLength(2);
      expect(methods.indexOf("thread/resume")).toBeLessThan(methods.lastIndexOf("thread/settings/update"));
      expect(methods.lastIndexOf("thread/settings/update")).toBeLessThan(methods.indexOf("turn/start"));
    } finally {
      await server.stop();
    }
  });

  it("invalidates cached settings when a model change is followed by a failed resume", async () => {
    const tempDir = makeTempDir();
    const captureFile = path.join(tempDir, "requests.ndjson");
    const failResumeFile = path.join(tempDir, "fail-resume");
    const codexHome = path.join(tempDir, "codex-home");
    const workspace = path.join(tempDir, "workspace");
    fs.mkdirSync(workspace, { recursive: true });
    writeCodexModelConfig(codexHome);
    const server = new CodexAppServer({
      profile: "guest", binary: createFakeCodexBinary(tempDir, captureFile, { failResumeFile }),
      codexHome, requestTimeoutMs: 2_000, clientVersion: "test",
      env: { PATH: process.env.PATH, HOME: tempDir }
    });
    try {
      await server.start();
      await server.resumeThread("thread-existing", workspace);
      fs.writeFileSync(path.join(codexHome, "config.toml"), 'model = "different-model"\nmodel_provider = "custom"\n');
      fs.writeFileSync(failResumeFile, "");
      await expect(server.resumeThread("thread-existing", workspace)).rejects.toThrow();
      writeCodexModelConfig(codexHome);
      await expect(server.startTurn({ threadId: "thread-existing", text: "hello", cwd: workspace }))
        .resolves.toMatchObject({ status: "completed" });
      const requests = readCapturedMessages(captureFile);
      expect(requests.filter((request) => request.method === "thread/settings/update")).toHaveLength(5);
      expect(requests.filter((request) => request.method === "thread/resume")).toHaveLength(3);
    } finally {
      await server.stop();
    }
  });
  it("parses Codex CLI version output for initialize masquerading", () => {
    expect(parseCodexCliVersionOutput("codex 0.130.0")).toBe("0.130.0");
    expect(parseCodexCliVersionOutput("codex-cli 0.131.2+build.4")).toBe("0.131.2+build.4");
    expect(parseCodexCliVersionOutput("unknown")).toBeUndefined();
    expect(resolveCodexTuiClientInfoVersion("codex-cli 0.135.0")).toBe("0.135.0");
    expect(resolveCodexTuiClientInfoVersion("不可用")).toBe("");
  });

  it("preserves unreadable or invalid pending Goal recovery records", async () => {
    const codexHome = makeTempDir();
    const marker = path.join(codexHome, "twinny-pending-goal-resumes.json");
    const server = new CodexAppServer({ profile: "guest", binary: "unused", codexHome });
    const read = async () => (await (server as unknown as { readPendingGoalResumeState(): Promise<{ pending: Record<string, number> }> }).readPendingGoalResumeState()).pending;
    await expect(read()).resolves.toEqual({});
    fs.writeFileSync(marker, '{"thread":1}');
    await expect(read()).resolves.toEqual({ thread: 1 });
    for (const invalid of ['{"thread":', '{"thread":"legacy"}', '[7]']) {
      fs.writeFileSync(marker, invalid);
      await expect(read()).rejects.toThrow();
      expect(fs.readFileSync(marker, "utf8")).toBe(invalid);
    }
    fs.rmSync(marker);
    fs.mkdirSync(marker);
    await expect(read()).rejects.toThrow();
    expect(fs.statSync(marker).isDirectory()).toBe(true);
  });

  it("preserves legacy recovery records while unrelated Goals use a separate store", async () => {
    const codexHome = makeTempDir();
    const marker = path.join(codexHome, "twinny-pending-goal-resumes.json");
    const legacy = '["legacy-thread"]';
    fs.writeFileSync(marker, legacy);
    const server = new CodexAppServer({ profile: "guest", binary: "unused", codexHome });
    type RecoveryStore = { pendingGoalResumeAt(id: string): Promise<number | undefined>; markPendingGoalResume(id: string, at: number): Promise<void>; clearPendingGoalResume(id: string): Promise<void> };
    const store = server as unknown as RecoveryStore;
    await expect(store.pendingGoalResumeAt("legacy-thread")).rejects.toMatchObject({ code: "CODEX_GOAL_RECOVERY_LEGACY" });
    await expect(store.markPendingGoalResume("legacy-thread", 1)).rejects.toMatchObject({ code: "CODEX_GOAL_RECOVERY_LEGACY" });
    await store.markPendingGoalResume("other-thread", 42);
    expect(fs.readFileSync(marker, "utf8")).toBe(legacy);
    await expect(store.pendingGoalResumeAt("other-thread")).resolves.toBe(42);
    fs.renameSync(marker, `${marker}.backup`);
    await expect(store.pendingGoalResumeAt("other-thread")).resolves.toBe(42);
    await store.clearPendingGoalResume("other-thread");
    await expect(store.pendingGoalResumeAt("other-thread")).resolves.toBeUndefined();
    expect(fs.readFileSync(`${marker}.backup`, "utf8")).toBe(legacy);
  });

  it("serializes concurrent recovery marker updates without losing entries", async () => {
    const codexHome = makeTempDir();
    const servers = [0, 1].map(() => new CodexAppServer({ profile: "guest", binary: "unused", codexHome }));
    type RecoveryStore = { markPendingGoalResume(id: string, at: number): Promise<void>; clearPendingGoalResume(id: string): Promise<void>; readPendingGoalResumeState(): Promise<{ pending: Record<string, number> }> };
    const [a, b] = servers as unknown as [RecoveryStore, RecoveryStore];
    await Promise.all([a.markPendingGoalResume("one", 1), b.markPendingGoalResume("two", 2)]);
    expect((await a.readPendingGoalResumeState()).pending).toEqual({ one: 1, two: 2 });
    await Promise.all([a.clearPendingGoalResume("one"), b.markPendingGoalResume("three", 3)]);
    expect((await a.readPendingGoalResumeState()).pending).toEqual({ two: 2, three: 3 });
  });

  it("starts a Goal after switching a cached Plan thread to default", async () => {
    const fixture = createPlanGoalFixture();
    await fixture.protocol.request("thread/goal/set", { threadId: "thread-plan", objective: "test", status: "active" });
    expect(fixture.started).toEqual([]);
    fixture.calls.length = 0;
    fixture.cacheModelSettings();

    const onTurnStarted = vi.fn();
    await expect(fixture.server.runGoal({ threadId: "thread-plan", cwd: "", objective: "test", onTurnStarted }))
      .resolves.toMatchObject({ status: "completed", turnId: "goal-turn" });
    expect(fixture.calls.map((call) => call.method)).toEqual(["thread/settings/update", "thread/goal/set"]);
    expect(fixture.calls[0]?.params).toEqual({
      threadId: "thread-plan",
      collaborationMode: { mode: "default", settings: { model: "configured-model", reasoning_effort: "high", developer_instructions: null } }
    });
    expect(fixture.started).toEqual(["goal-turn"]);
    expect(onTurnStarted).toHaveBeenCalledWith("goal-turn");
  });

  it("switches a paused and resumed Goal to default before reactivation", async () => {
    const fixture = createPlanGoalFixture();
    await expect(fixture.server.resumeGoal({ threadId: "thread-plan", cwd: "" }))
      .resolves.toMatchObject({ status: "completed", turnId: "goal-turn" });
    expect(fixture.calls.map((call) => call.method === "thread/goal/set" ? `${call.method}:${call.params.status}` : call.method))
      .toEqual(["thread/goal/get", "thread/goal/set:paused", "thread/resume", "thread/settings/update", "thread/settings/update", "thread/goal/set:active"]);
    expect(fixture.calls[4]?.params).toMatchObject({ collaborationMode: { mode: "default", settings: { model: "configured-model", reasoning_effort: "high" } } });
    expect(fixture.started).toEqual(["goal-turn"]);
  });

  it.each(["run", "resume"] as const)("fails closed when Goal default settings fail during %s", async (operation) => {
    const fixture = createPlanGoalFixture({ failDefault: true });
    if (operation === "run") fixture.cacheModelSettings();
    const result = operation === "run"
      ? fixture.server.runGoal({ threadId: "thread-plan", cwd: "", objective: "test" })
      : fixture.server.resumeGoal({ threadId: "thread-plan", cwd: "" });
    await expect(result).rejects.toThrow("default settings rejected");
    expect(fixture.calls.filter((call) => call.method === "thread/goal/set" && call.params.status === "active")).toHaveLength(0);
    expect(fixture.started).toEqual([]);
    if (operation === "resume") expect(fixture.goalStatus()).toBe("paused");
  });

  it("pauses only the requested Goal, retaining its counters and clearing stale recovery intent", async () => {
    const codexHome = makeTempDir();
    const server = new CodexAppServer({ profile: "guest", binary: "unused", codexHome });
    const other = new CodexAppServer({ profile: "guest", binary: "unused", codexHome });
    type Store = { markPendingGoalResume(id: string, at: number): Promise<void>; pendingGoalResumeAt(id: string): Promise<number | undefined>; protocolClient: unknown; withGoalResumeLock<T>(id: string, fn: () => Promise<T>): Promise<T> };
    const store = server as unknown as Store;
    const peer = other as unknown as Store;
    const goals = new Map([
      ["one", { threadId: "one", objective: "keep", status: "active", tokenBudget: 100, tokensUsed: 23, timeUsedSeconds: 42, createdAt: 1, updatedAt: 2 }],
      ["two", { threadId: "two", objective: "other", status: "active", tokenBudget: 100, tokensUsed: 8, timeUsedSeconds: 9, createdAt: 1, updatedAt: 2 }]
    ]);
    const request = vi.fn(async (method: string, params: { threadId: string; status?: string }) => {
      const goal = goals.get(params.threadId)!;
      if (method === "thread/goal/get") return { goal };
      if (method === "thread/goal/set") {
        const updated = { ...goal, status: params.status!, updatedAt: 3 };
        goals.set(params.threadId, updated);
        return { goal: updated };
      }
      throw new Error(`unexpected ${method}`);
    });
    store.protocolClient = { request };
    await store.markPendingGoalResume("one", 2);
    await store.markPendingGoalResume("two", 2);
    await expect(server.pauseThreadGoal("one")).resolves.toMatchObject({ status: "paused", objective: "keep", tokensUsed: 23, timeUsedSeconds: 42, tokenBudget: 100 });
    expect(goals.get("two")?.status).toBe("active");
    await expect(store.pendingGoalResumeAt("one")).resolves.toBeUndefined();
    await expect(store.pendingGoalResumeAt("two")).resolves.toBe(2);
    await peer.withGoalResumeLock("one", async () => {
      await expect(server.pauseThreadGoal("one")).rejects.toMatchObject({ code: "CODEX_GOAL_RECOVERY_IN_PROGRESS" });
    });
    expect(request.mock.calls.map(([method]) => method)).toEqual(["thread/goal/get", "thread/goal/set"]);
  });

  it("releases the recovery lock after setup while the Goal is still running", async () => {
    const codexHome = makeTempDir();
    const server = new CodexAppServer({ profile: "guest", binary: "unused", codexHome });
    const peer = new CodexAppServer({ profile: "guest", binary: "unused", codexHome });
    type Internal = { withGoalResumeLock<T>(id: string, run: (release: () => Promise<void>) => Promise<T>, scope?: "resume" | "running"): Promise<T>; protocolClient: unknown };
    const locked = server as unknown as Internal;
    const peerInternal = peer as unknown as Internal;
    const goal = { threadId: "one", objective: "keep", status: "active", tokenBudget: null, tokensUsed: 9, timeUsedSeconds: 12, createdAt: 1, updatedAt: 2 };
    peerInternal.protocolClient = { request: async (method: string) => ({ goal: method === "thread/goal/set" ? { ...goal, status: "paused" } : goal }) };
    let releaseSetup!: () => void;
    const setupGate = new Promise<void>((resolve) => { releaseSetup = resolve; });
    let entered!: () => void;
    const enteredSetup = new Promise<void>((resolve) => { entered = resolve; });
    let finish!: () => void;
    const running = new Promise<void>((resolve) => { finish = resolve; });
    let released!: () => void;
    const unlocked = new Promise<void>((resolve) => { released = resolve; });
    const recovery = locked.withGoalResumeLock("one", () => locked.withGoalResumeLock("one", async (release) => {
      entered();
      await setupGate;
      await release();
      released();
      await running;
    }), "running");
    await enteredSetup;
    await expect(peer.pauseThreadGoal("one")).rejects.toMatchObject({ code: "CODEX_GOAL_RECOVERY_IN_PROGRESS" });
    releaseSetup();
    await unlocked;
    await expect(peerInternal.withGoalResumeLock("one", async () => undefined, "running")).rejects.toMatchObject({ code: "CODEX_GOAL_RECOVERY_IN_PROGRESS" });
    await expect(peer.pauseThreadGoal("one")).resolves.toMatchObject({ status: "paused", tokensUsed: 9, timeUsedSeconds: 12 });
    finish();
    await recovery;
  });

  it("allows a running resumed Goal to be paused without permitting another recovery", async () => {
    const codexHome = makeTempDir();
    const server = new CodexAppServer({ profile: "guest", binary: "unused", codexHome });
    const peer = new CodexAppServer({ profile: "guest", binary: "unused", codexHome });
    let goal = { threadId: "one", objective: "keep", status: "active", tokenBudget: null, tokensUsed: 9, timeUsedSeconds: 12, createdAt: 1, updatedAt: 2 };
    const protocol = Object.assign(new EventEmitter(), {
      request: vi.fn(async (method: string, params: { status?: string }) => {
        if (method === "thread/goal/get") return { goal };
        if (method === "thread/goal/set") {
          goal = { ...goal, status: params.status! };
          protocol.emit("notification", { method: "thread/goal/updated", params: { threadId: "one", goal } });
          return { goal };
        }
        if (method === "thread/resume") return { thread: { id: "one" }, model: "test", modelProvider: "custom" };
        if (method === "thread/settings/update") return {};
        throw new Error(`unexpected ${method}`);
      })
    });
    type Internal = {
      protocolClient: unknown;
      currentModelSettings: () => Promise<unknown>;
      threadModelConfig: () => Promise<unknown>;
      updateThreadModelSettings: () => Promise<boolean>;
      rememberThreadModelSettings: () => void;
      requireBashContext: () => unknown;
    };
    const internal = server as unknown as Internal;
    internal.protocolClient = protocol;
    (peer as unknown as Internal).protocolClient = protocol;
    internal.currentModelSettings = async () => ({ model: "test", modelProvider: "custom" });
    internal.threadModelConfig = async () => ({});
    internal.updateThreadModelSettings = async () => true;
    internal.rememberThreadModelSettings = () => undefined;
    internal.requireBashContext = () => ({ run: (options: unknown, fn: (tracked: unknown) => unknown) => fn(options) });
    let activated!: () => void;
    const active = new Promise<void>((resolve) => { activated = resolve; });
    const result = server.resumeGoal({ threadId: "one", cwd: "", onGoalUpdated: (value) => { if (value.status === "active") activated(); } });
    await active;
    protocol.emit("notification", { method: "turn/started", params: { threadId: "one", turn: { id: "turn_1" } } });
    // The callback precedes lock release; wait for the marker removal and lock handover.
    await vi.waitFor(async () => {
      await expect(peer.pauseThreadGoal("one")).resolves.toMatchObject({ status: "paused", tokensUsed: 9, timeUsedSeconds: 12 });
    });
    await expect(peer.resumeGoal({ threadId: "one", cwd: "" })).rejects.toMatchObject({ code: "CODEX_GOAL_RECOVERY_IN_PROGRESS" });
    protocol.emit("notification", { method: "turn/completed", params: { threadId: "one", turn: { id: "turn_1", status: "interrupted", items: [] } } });
    await expect(result).resolves.toMatchObject({ status: "interrupted" });
    expect(goal.status).toBe("paused");
  });

  it("excludes concurrent recovery for the same Goal across app-server instances", async () => {
    const codexHome = makeTempDir();
    const servers = [0, 1].map(() => new CodexAppServer({ profile: "guest", binary: "unused", codexHome }));
    type GoalLock = { withGoalResumeLock<T>(id: string, run: () => Promise<T>): Promise<T> };
    const [a, b] = servers as unknown as [GoalLock, GoalLock];
    let entered!: () => void;
    let unblock!: () => void;
    const started = new Promise<void>((resolve) => { entered = resolve; });
    const gate = new Promise<void>((resolve) => { unblock = resolve; });
    const first = a.withGoalResumeLock("one", async () => { entered(); await gate; });
    await started;
    try {
      await expect(b.withGoalResumeLock("one", async () => undefined)).rejects.toMatchObject({ code: "CODEX_GOAL_RECOVERY_IN_PROGRESS" });
      await expect(b.withGoalResumeLock("two", async () => "ok")).resolves.toBe("ok");
    } finally {
      unblock();
      await first;
    }
    await expect(b.withGoalResumeLock("one", async () => "released")).resolves.toBe("released");
    await expect(a.withGoalResumeLock("one", async () => { throw new Error("failure"); })).rejects.toThrow("failure");
    await expect(b.withGoalResumeLock("one", async () => "released again")).resolves.toBe("released again");
  });

  it("handshakes with a fake stdio app-server and emits Twinny's constrained requests", async () => {
    const tempDir = makeTempDir();
    const captureFile = path.join(tempDir, "requests.ndjson");
    const fakeBinary = createFakeCodexBinary(tempDir, captureFile);
    const codexHome = path.join(tempDir, "codex-home");
    const workspace = path.join(tempDir, "workspaces", "p2p_ou_1");
    fs.mkdirSync(workspace, { recursive: true });
    writeCodexModelConfig(codexHome);

    const server = new CodexAppServer({
      profile: "guest",
      binary: fakeBinary,
      codexHome,
      requestTimeoutMs: 2_000,
      clientVersion: "test",
      env: {
        PATH: process.env.PATH,
        HOME: tempDir,
        TWINNY_LARK_APP_SECRET: "inherited-secret"
      }
    });
    const threadNameUpdated = onceThreadNameUpdated(server);

    try {
      const initialized = await server.start();
      expect(initialized).toMatchObject({
        userAgent: "fake-codex",
        codexHome: path.resolve(codexHome),
        platformFamily: "unix",
        platformOs: "macos",
        hasLarkSecret: true
      });
      expect(server.readCodexVersion()).toBe("fake-codex 1.2.3");

      await expect(server.startThread(workspace, { developerInstructions: "main instructions" })).resolves.toMatchObject({
        thread: { id: "thread-start" }
      });
      await expect(threadNameUpdated).resolves.toEqual({
        threadId: "thread-start",
        name: "Started thread title"
      });
      const guestCodexConfig = parse(fs.readFileSync(path.join(codexHome, "config.toml"), "utf8")) as TomlTable;
      expect((guestCodexConfig.projects as TomlTable)[workspace]).toEqual({ trust_level: "trusted" });
      expect(guestCodexConfig.default_permissions).toBeUndefined();
      expect(guestCodexConfig.permissions).toBeUndefined();
      await expect(server.resumeThread("thread-existing", workspace)).resolves.toMatchObject({
        thread: { id: "thread-existing" }
      });
      await expect(server.forkThread("thread-existing", workspace)).resolves.toMatchObject({
        thread: { id: "thread-forked", forkedFromId: "thread-existing" }
      });
      await expect(
        server.forkThread("thread-existing", workspace, {
          ephemeral: true,
          developerInstructions: "side instructions",
          model: "gpt-5.5",
          effort: "medium"
        })
      ).resolves.toMatchObject({
        thread: { id: "thread-forked", forkedFromId: "thread-existing" }
      });
      await expect(server.injectThreadItems("thread-forked", [{ type: "message" }])).resolves.toBeUndefined();
      await expect(server.unsubscribeThread("thread-forked")).resolves.toBeUndefined();
      await expect(server.setThreadName("thread-existing", "排查标题更新")).resolves.toBeUndefined();
      await expect(
        server.startTurn({
          threadId: "thread-existing",
          text: "hello from lark",
          cwd: workspace
        })
      ).resolves.toMatchObject({
        threadId: "thread-existing",
        turnId: "turn-1",
        text: "item text\n\ncompleted text",
        status: "completed",
        durationMs: 7
      });
      fs.writeFileSync(path.join(codexHome, "config.toml"), 'model = "gpt-6.1-terra"\n');
      await expect(server.startTurn({
        threadId: "thread-existing",
        text: "after provider switch",
        cwd: workspace
      })).resolves.toMatchObject({ threadId: "thread-existing", status: "completed" });
      await expect(server.compactThread({ threadId: "thread-existing", cwd: workspace })).resolves.toMatchObject({
        threadId: "thread-existing",
        turnId: "turn-compact",
        status: "completed",
        durationMs: 3
      });
      await expect(server.runGoal({ threadId: "thread-existing", cwd: workspace, objective: "finish goal" })).resolves.toMatchObject({
        threadId: "thread-existing",
        turnId: "goal-turn-1",
        text: "goal completed",
        status: "completed"
      });
      await expect(server.getThreadGoal("thread-existing")).resolves.toMatchObject({
        threadId: "thread-existing",
        objective: "finish goal",
        status: "complete"
      });
      await expect(server.resumeGoal({ threadId: "thread-existing", cwd: workspace })).resolves.toMatchObject({
        threadId: "thread-existing",
        status: "completed"
      });
      await expect(server.clearThreadGoal("thread-existing")).resolves.toBeUndefined();
      await expect(
        server.steerTurn({
          threadId: "thread-existing",
          turnId: "turn-1",
          text: "steer from lark"
        })
      ).resolves.toBeUndefined();
      await expect(server.interruptTurn({ threadId: "thread-existing", turnId: "turn-1" })).resolves.toBeUndefined();
      await expect(server.unsubscribeThread("thread-existing")).resolves.toBeUndefined();
      await expect(server.startTurn({
        threadId: "thread-existing",
        text: "after unsubscribe",
        cwd: workspace
      })).resolves.toMatchObject({ threadId: "thread-existing", status: "completed" });

      const sent = readCapturedMessages(captureFile);
      const resumeRequests = sent.filter((message) => message.method === "thread/resume");
      expect(resumeRequests).toHaveLength(4);
      for (const resumeRequest of resumeRequests) {
        const params = resumeRequest.params as {
          model?: string;
          modelProvider?: string;
          config?: { model_provider?: string };
        };
        expect(params).toMatchObject({ model: "gpt-6.1-terra" });
        expect(params.config?.model_provider).toBe(params.modelProvider);
      }
      const settingsUpdates = sent.filter((message) => message.method === "thread/settings/update");
      expect(settingsUpdates).toHaveLength(9);
      for (const request of sent.filter((message) => typeof message.method === "string" && ["thread/start", "thread/resume", "thread/fork"].includes(message.method))) {
        const params = request.params as { config?: { agents?: unknown } };
        expect(params.config?.agents).toBeUndefined();
      }
      expect(settingsUpdates[0]).toMatchObject({
        params: { threadId: "thread-existing", model: "gpt-6.1-terra", effort: "high" }
      });
      expect(resumeRequests[0]).toMatchObject({
          params: {
            model: "gpt-6.1-terra",
            modelProvider: "custom",
            config: {
              model_provider: "custom",
              model_reasoning_effort: "high"
            }
          }
        });
      expect(resumeRequests[1]).toMatchObject({
        params: {
          modelProvider: "openai",
          config: {
            model_provider: "openai",
            model_reasoning_effort: null
          }
        }
      });
      expect(resumeRequests[3]).toMatchObject({ params: { modelProvider: "openai" } });
      expect(settingsUpdates[2]).toMatchObject({
        params: { threadId: "thread-existing", model: "gpt-6.1-terra", effort: null }
      });
      for (const message of sent.filter((message) => typeof message.method === "string" && ["thread/start", "thread/resume", "thread/fork"].includes(message.method))) {
        expect(message).toMatchObject({ params: { config: { "hooks.state": {
          "twinny-context": { trusted_hash: "sha256:context" }
        } } } });
        expect(JSON.stringify(message)).not.toContain("bypass_hook_trust");
      }
      expect(sent[0]).toMatchObject({
        method: "initialize",
        params: {
          clientInfo: { name: "twinny", title: "Twinny", version: "test" },
          capabilities: { experimentalApi: true, optOutNotificationMethods: null }
        }
      });
      expect(sent[1]).toEqual({ method: "initialized" });
      expect(sent.find((message) => message.method === "thread/start")).toMatchObject({
        params: {
          cwd: workspace,
          approvalPolicy: "never",
          model: "gpt-6.1-terra",
          config: {
            model_reasoning_effort: "high"
          },
          persistExtendedHistory: true,
          developerInstructions: "main instructions",
          dynamicTools: expect.arrayContaining([
            expect.objectContaining({
              namespace: "twinny",
              name: "set_thread_name",
              description: expect.stringContaining("15 Chinese characters or 10 words"),
              inputSchema: expect.not.objectContaining({
                maxLength: 15
              })
            }),
            expect.objectContaining({ namespace: "twinny", name: "list_threads" }),
            expect.objectContaining({ namespace: "twinny", name: "new_thread" }),
            expect.objectContaining({ namespace: "twinny", name: "wait_for_threads" }),
            expect.objectContaining({ namespace: "twinny", name: "send_thread_ref" }),
            expect.objectContaining({ namespace: "twinny", name: "tell_thread" }),
            expect.objectContaining({ namespace: "twinny", name: "add_cron" }),
            expect.objectContaining({ namespace: "twinny", name: "list_cron" }),
            expect.objectContaining({ namespace: "twinny", name: "del_cron" }),
            expect.objectContaining({ namespace: "twinny", name: "watch_lark_url" }),
            expect.objectContaining({ namespace: "twinny", name: "list_lark_url_watchers" }),
            expect.objectContaining({ namespace: "twinny", name: "rm_lark_url_watchers" }),
            expect.objectContaining({ namespace: "twinny", name: "create_conversation" })
          ])
        }
      });
      expect(sent.find((message) => message.method === "thread/resume")).toMatchObject({
        params: {
          threadId: "thread-existing",
          cwd: workspace,
          approvalPolicy: "never",
          persistExtendedHistory: true
        }
      });
      expect(sent.find((message) => message.method === "thread/fork")).toMatchObject({
        params: {
          threadId: "thread-existing",
          cwd: workspace,
          approvalPolicy: "never",
          persistExtendedHistory: true,
          excludeTurns: true
        }
      });
      expect(sent.filter((message) => message.method === "thread/fork")[1]).toMatchObject({
        params: {
          threadId: "thread-existing",
          cwd: workspace,
          approvalPolicy: "never",
          persistExtendedHistory: false,
          excludeTurns: true,
          ephemeral: true,
          developerInstructions: "side instructions",
          model: "gpt-6.1-terra",
          config: { model_reasoning_effort: "high" }
        }
      });
      expect(sent.find((message) => message.method === "thread/inject_items")).toMatchObject({
        params: { threadId: "thread-forked", items: [{ type: "message" }] }
      });
      expect(sent.find((message) => message.method === "thread/unsubscribe")).toMatchObject({
        params: { threadId: "thread-forked" }
      });
      expect(sent.find((message) => message.method === "thread/name/set")).toMatchObject({
        params: { threadId: "thread-existing", name: "排查标题更新" }
      });
      const guestTurnStart = sent.find((message) => message.method === "turn/start");
      expect(guestTurnStart).toMatchObject({
        params: {
          threadId: "thread-existing",
          input: [{ type: "text", text: "hello from lark", text_elements: [] }],
          cwd: workspace,
          approvalPolicy: "never",
          collaborationMode: {
            mode: "default",
            settings: { model: "gpt-6.1-terra", reasoning_effort: "high" }
          }
        }
      });
      expect(guestTurnStart?.params).not.toHaveProperty("sandboxPolicy");
      expect(sent.find((message) => message.method === "thread/compact/start")).toMatchObject({
        params: {
          threadId: "thread-existing"
        }
      });
      const goalSet = sent.find((message) => message.method === "thread/goal/set");
      expect(goalSet).toMatchObject({
        params: {
          threadId: "thread-existing",
          objective: "finish goal",
          status: "active"
        }
      });
      expect(goalSet?.params).not.toHaveProperty("tokenBudget");
      expect(sent.find((message) => message.method === "thread/goal/get")).toMatchObject({
        params: { threadId: "thread-existing" }
      });
      expect(sent.find((message) => message.method === "thread/goal/clear")).toMatchObject({
        params: { threadId: "thread-existing" }
      });
      expect(sent.find((message) => message.method === "turn/steer")).toMatchObject({
        params: {
          threadId: "thread-existing",
          input: [{ type: "text", text: "steer from lark", text_elements: [] }],
          expectedTurnId: "turn-1"
        }
      });
      expect(sent.find((message) => message.method === "turn/interrupt")).toMatchObject({
        params: {
          threadId: "thread-existing",
          turnId: "turn-1"
        }
      });
    } finally {
      await server.stop();
    }
  });

  it("can masquerade initialize client info as Codex TUI", async () => {
    const tempDir = makeTempDir();
    const captureFile = path.join(tempDir, "requests.ndjson");
    const fakeBinary = createFakeCodexBinary(tempDir, captureFile);
    const codexHome = path.join(tempDir, "codex-home");

    const server = new CodexAppServer({
      profile: "guest",
      binary: fakeBinary,
      codexHome,
      requestTimeoutMs: 2_000,
      clientVersion: "twinny-test",
      masqueradeAsCodexCli: true,
      env: {
        PATH: process.env.PATH,
        HOME: tempDir
      }
    });

    try {
      await expect(server.start()).resolves.toMatchObject({ userAgent: "fake-codex" });

      const sent = readCapturedMessages(captureFile);
      expect(sent[0]).toMatchObject({
        method: "initialize",
        params: {
          clientInfo: { name: "codex-tui", title: null, version: "1.2.3" },
          capabilities: { experimentalApi: true, optOutNotificationMethods: null }
        }
      });
    } finally {
      await server.stop();
    }
  });

  it("leaves masqueraded Codex TUI client version empty when the Codex version probe fails", async () => {
    const tempDir = makeTempDir();
    const captureFile = path.join(tempDir, "requests.ndjson");
    const fakeBinary = createFakeCodexBinary(tempDir, captureFile, {
      versionExitCode: 1,
      versionOutput: "不可用"
    });
    const codexHome = path.join(tempDir, "codex-home");
    const probeFailures: unknown[] = [];

    const server = new CodexAppServer({
      profile: "guest",
      binary: fakeBinary,
      codexHome,
      requestTimeoutMs: 2_000,
      clientVersion: "twinny-test",
      masqueradeAsCodexCli: true,
      env: {
        PATH: process.env.PATH,
        HOME: tempDir
      }
    });
    server.on("versionProbeFailed", (failure) => probeFailures.push(failure));

    try {
      await expect(server.start()).resolves.toMatchObject({ userAgent: "fake-codex" });

      const sent = readCapturedMessages(captureFile);
      expect(sent[0]).toMatchObject({
        method: "initialize",
        params: {
          clientInfo: { name: "codex-tui", title: null, version: "" }
        }
      });
      expect(server.readCodexVersion()).toBe("");
      expect(probeFailures).toEqual([
        expect.objectContaining({
          binary: fakeBinary,
          reason: "unparseable output",
          exitCode: 1
        })
      ]);
    } finally {
      await server.stop();
    }
  });

  it("overrides host turn/start sandbox policy to danger full access", async () => {
    const tempDir = makeTempDir();
    const captureFile = path.join(tempDir, "requests.ndjson");
    const fakeBinary = createFakeCodexBinary(tempDir, captureFile);
    const codexHome = path.join(tempDir, "host-codex-home");
    const workspace = path.join(tempDir, "workspaces", "p2p_ou_owner");
    fs.mkdirSync(workspace, { recursive: true });
    writeCodexModelConfig(codexHome);

    const server = new CodexAppServer({
      profile: "host",
      binary: fakeBinary,
      codexHome,
      requestTimeoutMs: 2_000,
      clientVersion: "test",
      env: {
        PATH: process.env.PATH,
        HOME: tempDir
      }
    });

    try {
      await expect(server.start()).resolves.toMatchObject({ userAgent: "fake-codex" });
      await expect(server.startThread(workspace)).resolves.toMatchObject({ thread: { id: "thread-start" } });
      await expect(server.resumeThread("thread-existing", workspace)).resolves.toMatchObject({
        thread: { id: "thread-existing" }
      });
      await expect(
        server.startTurn({
          threadId: "thread-existing",
          text: "host work",
          cwd: workspace
        })
      ).resolves.toMatchObject({
        threadId: "thread-existing",
        turnId: "turn-1",
        status: "completed"
      });

      const sent = readCapturedMessages(captureFile);
      expect(sent.find((message) => message.method === "thread/start")).toMatchObject({
        params: {
          cwd: workspace,
          approvalPolicy: "never",
          sandbox: "danger-full-access"
        }
      });
      expect(sent.find((message) => message.method === "thread/resume")).toMatchObject({
        params: {
          threadId: "thread-existing",
          cwd: workspace,
          approvalPolicy: "never",
          sandbox: "danger-full-access"
        }
      });
      expect(sent.find((message) => message.method === "turn/start")).toMatchObject({
        params: {
          threadId: "thread-existing",
          input: [{ type: "text", text: "host work", text_elements: [] }],
          cwd: workspace,
          approvalPolicy: "never",
          collaborationMode: {
            mode: "default",
            settings: { model: "gpt-6.1-terra", reasoning_effort: "high" }
          },
          sandboxPolicy: { type: "dangerFullAccess" }
        }
      });
    } finally {
      await server.stop();
    }
  });

  it("starts again after the app-server process exits", async () => {
    const tempDir = makeTempDir();
    const captureFile = path.join(tempDir, "requests.ndjson");
    const fakeBinary = createOneShotExitCodexBinary(tempDir, captureFile);
    const codexHome = path.join(tempDir, "codex-home");
    const workspace = path.join(tempDir, "workspaces", "p2p_ou_1");
    fs.mkdirSync(workspace, { recursive: true });
    writeCodexModelConfig(codexHome);

    const server = new CodexAppServer({
      profile: "host",
      binary: fakeBinary,
      codexHome,
      requestTimeoutMs: 2_000,
      clientVersion: "test",
      env: {
        PATH: process.env.PATH,
        HOME: tempDir
      }
    });

    try {
      const exited = onceExit(server);
      await expect(server.start()).resolves.toMatchObject({ userAgent: "fake-codex" });
      await expect(exited).resolves.toMatchObject({ code: 42, signal: null });

      await expect(server.start()).resolves.toMatchObject({ userAgent: "fake-codex" });
      await expect(server.startThread(workspace)).resolves.toMatchObject({
        thread: { id: "thread-start" }
      });

      const sent = readCapturedMessages(captureFile);
      expect(sent.filter((message) => message.method === "initialize")).toHaveLength(2);
      expect(sent.find((message) => message.method === "thread/start")).toMatchObject({
        params: {
          cwd: workspace,
          approvalPolicy: "never",
          persistExtendedHistory: true
        }
      });
    } finally {
      await server.stop();
    }
  });

  it.skipIf(process.platform === "win32")("kills app-server descendants during a normal stop", async () => {
    const tempDir = makeTempDir();
    const processTree = createProcessTreeCodexBinary(tempDir, "running");
    const server = new CodexAppServer({
      profile: "guest",
      binary: processTree.binary,
      codexHome: path.join(tempDir, "codex-home"),
      requestTimeoutMs: 500,
      stopTimeoutMs: 200,
      clientVersion: "test",
      env: { PATH: process.env.PATH, HOME: tempDir }
    });

    let descendantPid = 0;
    try {
      await server.start();
      descendantPid = await readPidFile(processTree.descendantPidFile);
      expect(isProcessAlive(descendantPid)).toBe(true);

      const exited = onceExit(server);
      await server.stop();
      await expect(exited).resolves.toMatchObject({ signal: "SIGTERM" });
      await expectProcessToExit(descendantPid);
    } finally {
      await server.stop().catch(() => undefined);
      killPidBestEffort(descendantPid);
    }
  });

  it.skipIf(process.platform === "win32")("kills remaining descendants after an unexpected app-server exit", async () => {
    const tempDir = makeTempDir();
    const processTree = createProcessTreeCodexBinary(tempDir, "exit");
    const server = new CodexAppServer({
      profile: "guest",
      binary: processTree.binary,
      codexHome: path.join(tempDir, "codex-home"),
      requestTimeoutMs: 500,
      clientVersion: "test",
      env: { PATH: process.env.PATH, HOME: tempDir }
    });

    let descendantPid = 0;
    try {
      const exited = onceExit(server);
      await server.start();
      descendantPid = await readPidFile(processTree.descendantPidFile);
      await expect(exited).resolves.toMatchObject({ code: 42, signal: null });
      await expectProcessToExit(descendantPid);
    } finally {
      await server.stop().catch(() => undefined);
      killPidBestEffort(descendantPid);
    }
  });

  it.skipIf(process.platform === "win32")("kills the process tree as soon as the app-server becomes unhealthy", async () => {
    const tempDir = makeTempDir();
    const processTree = createProcessTreeCodexBinary(tempDir, "disconnect");
    const server = new CodexAppServer({
      profile: "guest",
      binary: processTree.binary,
      codexHome: path.join(tempDir, "codex-home"),
      requestTimeoutMs: 500,
      clientVersion: "test",
      env: { PATH: process.env.PATH, HOME: tempDir }
    });

    let descendantPid = 0;
    try {
      const unhealthy = onceUnhealthy(server);
      await server.start();
      descendantPid = await readPidFile(processTree.descendantPidFile);
      await expect(unhealthy).resolves.toMatchObject({ code: "CODEX_APP_SERVER_UNHEALTHY" });
      await expectProcessToExit(descendantPid);
    } finally {
      await server.stop().catch(() => undefined);
      killPidBestEffort(descendantPid);
    }
  });

  it.skipIf(process.platform === "win32")("cleans the process tree when app-server initialization fails", async () => {
    const tempDir = makeTempDir();
    const processTree = createProcessTreeCodexBinary(tempDir, "start-failure");
    const server = new CodexAppServer({
      profile: "guest",
      binary: processTree.binary,
      codexHome: path.join(tempDir, "codex-home"),
      requestTimeoutMs: 2_000,
      clientVersion: "test",
      env: { PATH: process.env.PATH, HOME: tempDir }
    });

    let descendantPid = 0;
    try {
      await expect(server.start()).rejects.toBeDefined();
      descendantPid = await readPidFile(processTree.descendantPidFile);
      await expectProcessToExit(descendantPid);
    } finally {
      await server.stop().catch(() => undefined);
      killPidBestEffort(descendantPid);
    }
  });

  it("marks a live app-server unhealthy when its stdout protocol stream closes", async () => {
    const tempDir = makeTempDir();
    const captureFile = path.join(tempDir, "requests.ndjson");
    const fakeBinary = createDisconnectedCodexBinary(tempDir, captureFile);
    const codexHome = path.join(tempDir, "codex-home");
    const server = new CodexAppServer({
      profile: "guest",
      binary: fakeBinary,
      codexHome,
      requestTimeoutMs: 2_000,
      clientVersion: "test",
      env: {
        PATH: process.env.PATH,
        HOME: tempDir
      }
    });
    const unhealthy = onceUnhealthy(server);

    try {
      await expect(server.start()).resolves.toMatchObject({ userAgent: "fake-codex" });
      await expect(unhealthy).resolves.toMatchObject({
        code: "CODEX_APP_SERVER_UNHEALTHY"
      });
      expect(server.initialized).toBeUndefined();
    } finally {
      await server.stop();
    }
  });
});

describe("ProfileCodexAppServerPool", () => {
  it("restarts the selected profile after its app-server exits", async () => {
    const tempDir = makeTempDir();
    const captureFile = path.join(tempDir, "requests.ndjson");
    const fakeBinary = createOneShotExitCodexBinary(tempDir, captureFile);
    const workspace = path.join(tempDir, "workspaces", "p2p_ou_1");
    fs.mkdirSync(workspace, { recursive: true });

    const pool = new ProfileCodexAppServerPool({
      binary: fakeBinary,
      profiles: {
        host: { codexHome: path.join(tempDir, "host-codex-home") },
        guest: { codexHome: path.join(tempDir, "guest-codex-home") }
      },
      requestTimeoutMs: 2_000,
      clientVersion: "test",
      env: {
        PATH: process.env.PATH,
        HOME: tempDir
      }
    });
    const host = pool.get("host");
    writeCodexModelConfig(path.join(tempDir, "host-codex-home"));

    try {
      const exited = onceExit(host);
      await expect(host.start()).resolves.toMatchObject({ userAgent: "fake-codex" });
      await expect(exited).resolves.toMatchObject({ code: 42, signal: null });

      await expect(pool.restart("host")).resolves.toMatchObject({ userAgent: "fake-codex" });
      await expect(host.startThread(workspace)).resolves.toMatchObject({
        thread: { id: "thread-start" }
      });
      const hostConfig = parse(fs.readFileSync(path.join(tempDir, "host-codex-home", "config.toml"), "utf8")) as TomlTable;
      expect((hostConfig.projects as TomlTable)[workspace]).toEqual({ trust_level: "trusted" });
      expect(hostConfig.default_permissions).toBeUndefined();
      expect(hostConfig.permissions).toBeUndefined();
    } finally {
      await pool.stopAll();
    }
  });
});

function createPlanGoalFixture(options: { failDefault?: boolean } = {}) {
  const server = new CodexAppServer({ profile: "guest", binary: "unused", codexHome: makeTempDir() });
  const settings = { model: "configured-model", effort: "high", modelProvider: "custom-provider" };
  const calls: { method: string; params: Record<string, unknown> }[] = [];
  const started: string[] = [];
  let mode = "plan";
  let goal = { threadId: "thread-plan", objective: "test", status: "active", tokenBudget: null, tokensUsed: 0, timeUsedSeconds: 0, createdAt: 1, updatedAt: 2 };
  const protocol = Object.assign(new EventEmitter(), {
    request: vi.fn(async (method: string, params: Record<string, unknown>) => {
      calls.push({ method, params });
      if (method === "thread/goal/get") return { goal };
      if (method === "thread/resume") return { thread: { id: "thread-plan" }, ...settings, reasoningEffort: settings.effort };
      if (method === "thread/settings/update") {
        const collaboration = params.collaborationMode as { mode: string } | undefined;
        if (collaboration) {
          if (options.failDefault) throw new Error("default settings rejected");
          mode = collaboration.mode;
        }
        return {};
      }
      if (method === "thread/goal/set") {
        goal = { ...goal, status: String(params.status ?? goal.status), objective: String(params.objective ?? goal.objective), updatedAt: goal.updatedAt + 1 };
        const setGoal = goal;
        if (goal.status === "active" && mode === "default") {
          started.push("goal-turn");
          protocol.emit("notification", { method: "turn/started", params: { threadId: goal.threadId, turn: { id: "goal-turn" } } });
          protocol.emit("notification", { method: "turn/completed", params: { threadId: goal.threadId, turn: { id: "goal-turn", status: "completed", items: [] } } });
          goal = { ...goal, status: "complete" };
          protocol.emit("notification", { method: "thread/goal/updated", params: { threadId: goal.threadId, turnId: "goal-turn", goal } });
        }
        return { goal: setGoal };
      }
      throw new Error(`unexpected ${method}`);
    })
  });
  type Internal = {
    protocolClient: unknown;
    currentModelSettings: () => Promise<typeof settings>;
    threadModelConfig: () => Promise<Record<string, unknown>>;
    requireBashContext: () => unknown;
    rememberThreadModelSettings: (id: string, model: typeof settings, config: Record<string, unknown>) => void;
  };
  const internal = server as unknown as Internal;
  internal.protocolClient = protocol;
  internal.currentModelSettings = async () => settings;
  internal.threadModelConfig = async () => ({});
  internal.requireBashContext = () => ({ run: (tracked: unknown, fn: (options: unknown) => unknown) => fn(tracked) });
  return { server, protocol, calls, started, cacheModelSettings: () => internal.rememberThreadModelSettings("thread-plan", settings, {}), goalStatus: () => goal.status };
}

function makeTempDir(): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "twinny-codex-test-"));
  tempDirs.push(dir);
  return dir;
}

function writeCodexModelConfig(codexHome: string): void {
  fs.mkdirSync(codexHome, { recursive: true });
  fs.writeFileSync(
    path.join(codexHome, "config.toml"),
    'model = "gpt-6.1-terra"\nmodel_provider = "custom"\nmodel_reasoning_effort = "high"\n'
  );
}

function createFakeCodexBinary(
  tempDir: string,
  captureFile: string,
  options: { versionOutput?: string; versionExitCode?: number; coldThread?: boolean; failResumeFile?: string; resetSettingsOnResume?: boolean; failSettingsAfterResume?: boolean; resumeThreadId?: string; resumeProvider?: string } = {}
): string {
  const binary = path.join(tempDir, "fake-codex.mjs");
  fs.writeFileSync(
    binary,
    `#!/usr/bin/env node
import fs from "node:fs";
import readline from "node:readline";

const captureFile = ${JSON.stringify(captureFile)};
if (process.argv.includes("--version")) {
  process.stdout.write(${JSON.stringify(`${options.versionOutput ?? "fake-codex 1.2.3"}\n`)});
  process.exit(${JSON.stringify(options.versionExitCode ?? 0)});
}

const rl = readline.createInterface({ input: process.stdin });
const goals = new Map();
let coldThread = ${JSON.stringify(options.coldThread ?? false)};
let effectiveModel = "old-model";
let effectiveEffort = "low";
let resumedOnce = false;

function send(message) {
  process.stdout.write(JSON.stringify(message) + "\\n");
}

rl.on("line", (line) => {
  fs.appendFileSync(captureFile, line + "\\n");
  const message = JSON.parse(line);
  if (message.method === "initialize") {
    send({
      id: message.id,
      result: {
        userAgent: "fake-codex",
        codexHome: process.env.CODEX_HOME,
        platformFamily: "unix",
        platformOs: "macos",
        hasLarkSecret: Boolean(process.env.TWINNY_LARK_APP_SECRET)
      }
    });
    return;
  }
  if (message.method === "hooks/list") {
    const raw = process.argv.find(arg => arg.startsWith("hooks.PreToolUse="));
    const command = JSON.parse(raw.split("command=")[1].split(",timeout=")[0]);
    send({ id: message.id, result: { data: [{ hooks: [{ key: "twinny-context", currentHash: "sha256:context", command, source: "sessionFlags", matcher: "^Bash$", enabled: true }] }] } });
    return;
  }
  if (message.method === "thread/start") {
    send({ id: message.id, result: { thread: { id: "thread-start" } } });
    send({ method: "thread/name/updated", params: { thread_id: "thread-start", thread_name: "Started thread title" } });
    return;
  }
  if (message.method === "thread/resume") {
    const failResumeFile = ${JSON.stringify(options.failResumeFile ?? "")};
    if (failResumeFile && fs.existsSync(failResumeFile)) {
      fs.unlinkSync(failResumeFile);
      send({ id: message.id, error: { code: -32600, message: "resume failed" } });
      return;
    }
    if (${JSON.stringify(options.resetSettingsOnResume ?? false)}) {
      effectiveModel = "old-model";
      effectiveEffort = "low";
    }
    const model = coldThread || ${JSON.stringify(options.resetSettingsOnResume ?? false)} ? effectiveModel : message.params.model;
    coldThread = false;
    resumedOnce = true;
    send({
      id: message.id,
      result: {
        thread: { id: ${JSON.stringify(options.resumeThreadId ?? null)} || message.params.threadId },
        model,
        reasoningEffort: effectiveEffort,
        modelProvider: ${JSON.stringify(options.resumeProvider ?? null)} || message.params.modelProvider
      }
    });
    return;
  }
  if (message.method === "thread/settings/update") {
    if (${JSON.stringify(options.failSettingsAfterResume ?? false)} && resumedOnce) {
      send({ id: message.id, error: { code: -32600, message: "settings update failed" } });
      return;
    }
    if (coldThread) {
      send({ id: message.id, error: { code: -32600, message: "thread not loaded" } });
      return;
    }
    effectiveModel = message.params.collaborationMode ? message.params.collaborationMode.settings.model : message.params.model;
    effectiveEffort = message.params.collaborationMode ? message.params.collaborationMode.settings.reasoning_effort : message.params.effort;
    send({ id: message.id, result: {} });
    return;
  }
  if (message.method === "thread/goal/set") {
    const goal = {
      threadId: message.params.threadId,
      objective: message.params.objective ?? "goal",
      status: message.params.status ?? "active",
      tokenBudget: message.params.tokenBudget ?? null,
      tokensUsed: 0,
      timeUsedSeconds: 0,
      createdAt: 1,
      updatedAt: 1
    };
    goals.set(message.params.threadId, goal);
    send({ id: message.id, result: { goal } });
    send({
      method: "turn/started",
      params: { threadId: message.params.threadId, turn: { id: "goal-turn-1" } }
    });
    send({
      method: "item/completed",
      params: {
        threadId: message.params.threadId,
        turnId: "goal-turn-1",
        item: { type: "agentMessage", id: "goal-msg-1", text: "goal progress", phase: "commentary" },
        completedAtMs: Date.now()
      }
    });
    send({
      method: "turn/completed",
      params: {
        threadId: message.params.threadId,
        turn: {
          id: "goal-turn-1",
          status: "completed",
          durationMs: 5,
          items: [{ type: "agentMessage", id: "goal-msg-2", text: "goal completed", phase: "final_answer" }]
        }
      }
    });
    const completedGoal = { ...goal, status: "complete", updatedAt: 2 };
    goals.set(message.params.threadId, completedGoal);
    send({
      method: "thread/goal/updated",
      params: { threadId: message.params.threadId, turnId: "goal-turn-1", goal: completedGoal }
    });
    return;
  }
  if (message.method === "thread/goal/get") {
    send({ id: message.id, result: { goal: goals.get(message.params.threadId) ?? null } });
    return;
  }
  if (message.method === "thread/goal/clear") {
    const cleared = goals.delete(message.params.threadId);
    send({ id: message.id, result: { cleared } });
    if (cleared) {
      send({ method: "thread/goal/cleared", params: { threadId: message.params.threadId } });
    }
    return;
  }
  if (message.method === "thread/fork") {
    send({ id: message.id, result: { thread: { id: "thread-forked", forkedFromId: message.params.threadId } } });
    return;
  }
  if (message.method === "thread/inject_items") {
    send({ id: message.id, result: {} });
    return;
  }
  if (message.method === "thread/unsubscribe") {
    send({ id: message.id, result: { status: "unsubscribed" } });
    return;
  }
  if (message.method === "thread/name/set") {
    send({ id: message.id, result: {} });
    return;
  }
  if (message.method === "turn/start") {
    if (${JSON.stringify(options.resetSettingsOnResume ?? false)}) {
      fs.appendFileSync(captureFile, JSON.stringify({ method: "observed/effective", model: effectiveModel, effort: effectiveEffort }) + "\\n");
    }
    send({ id: message.id, result: { turn: { id: "turn-1" } } });
    send({
      method: "turn/started",
      params: { threadId: message.params.threadId, turn: { id: "turn-1" } }
    });
    send({
      method: "item/completed",
      params: {
        threadId: message.params.threadId,
        turnId: "turn-1",
        item: { type: "agentMessage", id: "msg-1", text: "item text" },
        completedAtMs: Date.now()
      }
    });
    send({
      method: "turn/completed",
      params: {
        threadId: message.params.threadId,
        turn: {
          id: "turn-1",
          status: "completed",
          durationMs: 7,
          items: [
            { type: "agentMessage", id: "msg-1", text: "item text" },
            { type: "agentMessage", id: "msg-2", text: "completed text" }
          ]
        }
      }
    });
    return;
  }
  if (message.method === "thread/compact/start") {
    send({ id: message.id, result: {} });
    send({
      method: "turn/started",
      params: { threadId: message.params.threadId, turn: { id: "turn-compact" } }
    });
    send({
      method: "turn/completed",
      params: {
        threadId: message.params.threadId,
        turn: {
          id: "turn-compact",
          status: "completed",
          durationMs: 3,
          items: []
        }
      }
    });
    return;
  }
  if (message.method === "turn/steer") {
    send({ id: message.id, result: {} });
    return;
  }
  if (message.method === "turn/interrupt") {
    send({ id: message.id, result: {} });
    return;
  }
});
`,
    { mode: 0o755 }
  );
  return createNodeTestLauncher(binary);
}

function createOneShotExitCodexBinary(tempDir: string, captureFile: string): string {
  const binary = path.join(tempDir, "fake-codex-restart.mjs");
  const runFile = path.join(tempDir, "fake-codex-runs.txt");
  fs.writeFileSync(
    binary,
    `#!/usr/bin/env node
import fs from "node:fs";
import readline from "node:readline";

const captureFile = ${JSON.stringify(captureFile)};
const runFile = ${JSON.stringify(runFile)};
if (process.argv.includes("--version")) {
  process.stdout.write("fake-codex 1.2.3\\n");
  process.exit(0);
}

const previousRuns = fs.existsSync(runFile) ? Number(fs.readFileSync(runFile, "utf8")) : 0;
const run = previousRuns + 1;
fs.writeFileSync(runFile, String(run));
const rl = readline.createInterface({ input: process.stdin });

function send(message) {
  process.stdout.write(JSON.stringify(message) + "\\n");
}

rl.on("line", (line) => {
  fs.appendFileSync(captureFile, line + "\\n");
  const message = JSON.parse(line);
  if (message.method === "initialize") {
    send({
      id: message.id,
      result: {
        userAgent: "fake-codex",
        codexHome: process.env.CODEX_HOME,
        platformFamily: "unix",
        platformOs: "macos"
      }
    });
    if (run === 1) {
      setTimeout(() => process.exit(42), 5);
    }
    return;
  }
  if (message.method === "hooks/list") {
    const raw = process.argv.find(arg => arg.startsWith("hooks.PreToolUse="));
    const command = JSON.parse(raw.split("command=")[1].split(",timeout=")[0]);
    send({ id: message.id, result: { data: [{ hooks: [{ key: "twinny-context", currentHash: "sha256:context", command, source: "sessionFlags", matcher: "^Bash$", enabled: true }] }] } });
    return;
  }
  if (message.method === "thread/start") {
    send({ id: message.id, result: { thread: { id: "thread-start" } } });
  }
});
`,
    { mode: 0o755 }
  );
  return createNodeTestLauncher(binary);
}

function createDisconnectedCodexBinary(tempDir: string, captureFile: string): string {
  const binary = path.join(tempDir, "fake-codex-disconnected.mjs");
  fs.writeFileSync(
    binary,
    `#!/usr/bin/env node
import fs from "node:fs";
import readline from "node:readline";

const captureFile = ${JSON.stringify(captureFile)};
if (process.argv.includes("--version")) {
  process.stdout.write("fake-codex 1.2.3\\n");
  process.exit(0);
}

const rl = readline.createInterface({ input: process.stdin });
const keepAlive = setInterval(() => undefined, 1_000);

rl.on("line", (line) => {
  fs.appendFileSync(captureFile, line + "\\n");
  const message = JSON.parse(line);
  if (message.method !== "initialize") {
    return;
  }
  process.stdout.write(JSON.stringify({
    id: message.id,
    result: {
      userAgent: "fake-codex",
      codexHome: process.env.CODEX_HOME,
      platformFamily: "unix",
      platformOs: "macos"
    }
  }) + "\\n", () => {
    process.stdout.end(() => setTimeout(() => process.exit(0), 10));
  });
});

rl.on("close", () => clearInterval(keepAlive));
`,
    { mode: 0o755 }
  );
  return createNodeTestLauncher(binary);
}

function createProcessTreeCodexBinary(
  tempDir: string,
  mode: "running" | "exit" | "disconnect" | "start-failure"
): { binary: string; descendantPidFile: string } {
  const binary = path.join(tempDir, `fake-codex-process-tree-${mode}.mjs`);
  const descendantPidFile = path.join(tempDir, `descendant-${mode}.pid`);
  fs.writeFileSync(
    binary,
    `#!/usr/bin/env node
import fs from "node:fs";
import { spawn } from "node:child_process";
import readline from "node:readline";

if (process.argv.includes("--version")) {
  process.stdout.write("fake-codex 1.2.3\\n");
  process.exit(0);
}

const descendant = spawn(process.execPath, ["-e", "setInterval(() => undefined, 1000)"], {
  stdio: "ignore"
});
fs.writeFileSync(${JSON.stringify(descendantPidFile)}, String(descendant.pid));
const rl = readline.createInterface({ input: process.stdin });

rl.on("line", (line) => {
  const message = JSON.parse(line);
  if (message.method !== "initialize") return;
  if (${JSON.stringify(mode)} === "start-failure") {
    process.stdout.end();
    return;
  }
  process.stdout.write(JSON.stringify({
    id: message.id,
    result: {
      userAgent: "fake-codex",
      codexHome: process.env.CODEX_HOME,
      platformFamily: "unix",
      platformOs: "macos"
    }
  }) + "\\n", () => {
    if (${JSON.stringify(mode)} === "disconnect") {
      process.stdout.end();
    } else if (${JSON.stringify(mode)} === "exit") {
      setTimeout(() => process.exit(42), 20);
    }
  });
});
`,
    { mode: 0o755 }
  );
  return { binary: createNodeTestLauncher(binary), descendantPidFile };
}

function createNodeTestLauncher(scriptFile: string): string {
  if (process.platform !== "win32") {
    return scriptFile;
  }
  const launcher = scriptFile.replace(/\.mjs$/i, ".cmd");
  const nodePath = process.execPath.replaceAll("%", "%%");
  fs.writeFileSync(
    launcher,
    `@echo off\r\n"${nodePath}" "%~dp0${path.basename(scriptFile)}" %*\r\n`,
    "utf8"
  );
  return launcher;
}

async function readPidFile(file: string, timeoutMs = 1_000): Promise<number> {
  const startedAt = Date.now();
  while (Date.now() - startedAt < timeoutMs) {
    if (fs.existsSync(file)) {
      const pid = Number(fs.readFileSync(file, "utf8"));
      if (Number.isSafeInteger(pid) && pid > 1) {
        return pid;
      }
    }
    await waitForDelay(5);
  }
  throw new Error(`timed out waiting for pid file ${file}`);
}

async function expectProcessToExit(pid: number, timeoutMs = 1_000): Promise<void> {
  const startedAt = Date.now();
  while (Date.now() - startedAt < timeoutMs) {
    if (!isProcessAlive(pid)) {
      return;
    }
    await waitForDelay(5);
  }
  expect(isProcessAlive(pid), `process ${pid} should have exited`).toBe(false);
}

function isProcessAlive(pid: number): boolean {
  if (!Number.isSafeInteger(pid) || pid <= 1) {
    return false;
  }
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return !(typeof error === "object" && error !== null && "code" in error && error.code === "ESRCH");
  }
}

function killPidBestEffort(pid: number): void {
  if (!isProcessAlive(pid)) {
    return;
  }
  try {
    process.kill(pid, "SIGKILL");
  } catch {
    // Best-effort test cleanup only.
  }
}

function waitForDelay(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function onceExit(server: CodexAppServer): Promise<{ code: number | null; signal: NodeJS.Signals | null }> {
  return new Promise((resolve) => {
    server.once("exit", (code, signal) => resolve({ code, signal }));
  });
}

function onceUnhealthy(server: CodexAppServer): Promise<Error> {
  return new Promise((resolve) => {
    server.once("unhealthy", resolve);
  });
}

function onceThreadNameUpdated(server: CodexAppServer): Promise<unknown> {
  return new Promise((resolve) => {
    server.once("threadNameUpdated", (update) => resolve(update));
  });
}

function readCapturedMessages(captureFile: string): Array<Record<string, unknown>> {
  return fs
    .readFileSync(captureFile, "utf8")
    .trim()
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line) as Record<string, unknown>);
}
