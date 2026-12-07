import fs from "node:fs";
import path from "node:path";
import { execa } from "execa";
import { afterEach, describe, expect, it, vi } from "vitest";
import { CodexBashContext } from "./bash-context.js";
import type { CodexProtocolClient } from "./protocol.js";

const contexts: CodexBashContext[] = [];
afterEach(() => contexts.splice(0).forEach((context) => context.close()));
function createContext(): CodexBashContext {
  const context = new CodexBashContext();
  contexts.push(context);
  return context;
}

async function hook(context: CodexBashContext, threadId: string, turnId: string, agentId?: string) {
  const result = await execa(process.execPath, [path.join(context.directory, "hook.cjs")], {
    input: JSON.stringify({
      tool_name: "Bash", session_id: threadId, turn_id: turnId, agent_id: agentId,
      tool_input: { command: `${JSON.stringify(process.execPath)} -e 'console.log(JSON.stringify([process.env.TWINNY_THREAD_ID,process.env.TWINNY_TURN_ID,process.env.TWINNY_TRIGGER_OPEN_ID]))'` }
    })
  });
  return JSON.parse(result.stdout).hookSpecificOutput;
}

async function readEnv(context: CodexBashContext, threadId: string, turnId: string): Promise<string[]> {
  const result = await hook(context, threadId, turnId);
  expect(result.permissionDecision).toBe("allow");
  const output = await execa("/bin/bash", ["-c", result.updatedInput.command], {
    env: { TWINNY_THREAD_ID: "stale-thread", TWINNY_TURN_ID: "stale-turn", TWINNY_TRIGGER_OPEN_ID: "stale-user" }
  });
  return JSON.parse(output.stdout);
}

describe("Codex Bash turn context", () => {
  it("trusts only the exact injected hook, leaving other hooks and global bypass untouched", async () => {
    const context = createContext();
    const request = vi.fn(async () => ({ data: [{ hooks: [
      { key: "other", currentHash: "sha256:other", command: "other-command", source: "sessionFlags", matcher: "^Bash$", enabled: true },
      { key: "target", currentHash: "sha256:target", command: context.command, source: "sessionFlags", matcher: "^Bash$", enabled: true }
    ] }] }));
    expect(await context.threadConfig({ request } as unknown as CodexProtocolClient, "/workspace")).toEqual({
      "hooks.state": { target: { trusted_hash: "sha256:target" } }
    });
    expect(request).toHaveBeenCalledWith("hooks/list", { cwds: ["/workspace"] });
    request.mockResolvedValueOnce({ data: [{ hooks: [] }] });
    await expect(context.threadConfig({ request } as unknown as CodexProtocolClient, "/workspace")).rejects.toThrow("did not load");
  });

  it.skipIf(process.platform === "win32")("isolates concurrent threads and quotes IDs without executing their contents", async () => {
    const context = createContext();
    const inputs = [
      { threadId: "thread-a", triggerOpenId: "ou_'$(printf hacked)`printf hacked`\n用户" },
      { threadId: "thread-b", triggerOpenId: "ou_b" }
    ];
    await Promise.all(inputs.map((input) => context.run(input, async (tracked) => {
      tracked.onTurnStarted!("turn-1");
      expect(await readEnv(context, input.threadId, "turn-1")).toEqual([input.threadId, "turn-1", input.triggerOpenId]);
    })));
    expect(fs.readdirSync(context.directory).filter((file) => !file.endsWith(".managed"))).toEqual(["hook.cjs"]);
  });

  it.skipIf(process.platform === "win32")("waits for the exact turn callback and updates the trigger on the next turn", async () => {
    const context = createContext();
    for (const [turnId, triggerOpenId] of [["turn-1", "ou_first"], ["turn-2", "ou_next"]]) {
      const onTurnStarted = vi.fn();
      await context.run({ threadId: "thread", triggerOpenId, onTurnStarted }, async (tracked) => {
        const output = readEnv(context, "thread", turnId!);
        await new Promise((resolve) => setTimeout(resolve, 100));
        tracked.onTurnStarted!(turnId!);
        expect(await output).toEqual(["thread", turnId, triggerOpenId]);
      });
      expect(onTurnStarted).toHaveBeenCalledWith(turnId);
    }
  });

  it.skipIf(process.platform === "win32")("tracks every goal continuation turn without changing its triggering user", async () => {
    const context = createContext();
    await context.run({ threadId: "goal", triggerOpenId: "ou_goal" }, async (tracked) => {
      for (const turnId of ["goal-1", "goal-2"]) {
        tracked.onTurnStarted!(turnId);
        expect(await readEnv(context, "goal", turnId)).toEqual(["goal", turnId, "ou_goal"]);
      }
    });
  });

  it.skipIf(process.platform === "win32")("clears inherited user identity for turns without a known Lark trigger", async () => {
    const context = createContext();
    expect(await readEnv(context, "unmanaged", "turn")).toEqual(["unmanaged", "turn", ""]);
    await context.run({ threadId: "managed" }, async (tracked) => {
      tracked.onTurnStarted!("turn");
      expect(await readEnv(context, "managed", "turn")).toEqual(["managed", "turn", ""]);
    });
  });

  it.skipIf(process.platform === "win32")("uses a subagent's thread ID without attributing its turn to the active parent user", async () => {
    const context = createContext();
    await context.run({ threadId: "parent", triggerOpenId: "ou_parent" }, async (tracked) => {
      tracked.onTurnStarted!("parent-turn");
      const output = await hook(context, "parent", "child-turn", "child");
      expect(output.permissionDecision).toBe("allow");
      const result = await execa("/bin/bash", ["-c", output.updatedInput.command], {
        env: { TWINNY_THREAD_ID: "stale", TWINNY_TURN_ID: "stale", TWINNY_TRIGGER_OPEN_ID: "stale" }
      });
      expect(JSON.parse(result.stdout)).toEqual(["child", "child-turn", ""]);
      expect(await readEnv(context, "parent", "parent-turn")).toEqual(["parent", "parent-turn", "ou_parent"]);
    });
  });

  it("holds the Bash hook until the asynchronous turn callback completes", async () => {
    const context = createContext();
    let release!: () => void;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    await context.run({ threadId: "thread", triggerOpenId: "ou_user", onTurnStarted: () => gate }, async (tracked) => {
      const callback = tracked.onTurnStarted("turn");
      let settled = false;
      const output = hook(context, "thread", "turn").then((value) => { settled = true; return value; });
      await new Promise((resolve) => setTimeout(resolve, 500));
      expect(settled).toBe(false);
      release();
      await callback;
      const decision = await output;
      expect(decision.permissionDecision).toBe("allow");
      expect(decision.updatedInput.command).toContain("ou_user");
    });
  }, 10000);

  it("denies Bash after a callback fails or finishes after its run has ended", async () => {
    const context = createContext();
    await expect(context.run({ threadId: "failed", onTurnStarted: async () => { throw new Error("callback failure"); } }, async (tracked) => {
      await tracked.onTurnStarted("turn");
    })).rejects.toThrow("callback failure");
    expect((await hook(context, "failed", "turn")).permissionDecision).toBe("deny");

    let release!: () => void;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    let callback!: Promise<void>;
    await context.run({ threadId: "stopped", onTurnStarted: () => gate }, async (tracked) => {
      callback = Promise.resolve(tracked.onTurnStarted("turn"));
    });
    release();
    await expect(callback).rejects.toThrow("already ended");
    expect((await hook(context, "stopped", "turn")).permissionDecision).toBe("deny");
  }, 10000);

  it("denies a waiting hook immediately when the callback rejects", async () => {
    const context = createContext();
    let reject!: (error: Error) => void;
    const gate = new Promise<void>((_resolve, fail) => { reject = fail; });
    await context.run({ threadId: "rejected", onTurnStarted: () => gate }, async (tracked) => {
      const callback = Promise.resolve(tracked.onTurnStarted("turn"));
      const rejected = expect(callback).rejects.toThrow("callback failed");
      const output = hook(context, "rejected", "turn");
      await new Promise((resolve) => setTimeout(resolve, 200));
      reject(new Error("callback failed"));
      await rejected;
      expect((await output).permissionDecision).toBe("deny");
    });
  }, 10000);

  it("denies a managed Bash invocation when the callback does not finish in time", async () => {
    const context = createContext();
    let release!: () => void;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    await context.run({ threadId: "slow", onTurnStarted: () => gate }, async (tracked) => {
      const callback = tracked.onTurnStarted("turn");
      const decision = await hook(context, "slow", "turn");
      expect(decision.permissionDecision).toBe("deny");
      expect(decision.permissionDecisionReason).toContain("Timed out");
      release();
      await callback;
    });
  }, 12000);

  it("cleans up failed runs without dropping another run's active marker during an interrupt handover", async () => {
    const context = createContext();
    await expect(context.run({ threadId: "thread" }, async (tracked) => {
      tracked.onTurnStarted!("turn");
      await context.run({ threadId: "thread" }, async () => undefined);
      expect(fs.readdirSync(context.directory).some((file) => file.endsWith(".active"))).toBe(true);
      throw new Error("interrupted");
    })).rejects.toThrow("interrupted");
    expect(fs.readdirSync(context.directory).filter((file) => !file.endsWith(".managed"))).toEqual(["hook.cjs"]);
  });
});
