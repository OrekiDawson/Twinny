import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { CodexAppServer } from "./appserver.js";

const bridge = process.env.TWINNY_TEST_BRIDGE;
const codex = process.env.TWINNY_TEST_CODEX;
const home = process.env.TWINNY_TEST_LIVE_HOME;
const expectedModel = process.env.TWINNY_TEST_MODEL;
const expectedProvider = process.env.TWINNY_TEST_MODEL_PROVIDER;

describe.skipIf(!bridge || !codex || !home)("原生 Goal 真实验收", () => {
  it("在活动轮次中送达 Steer 并完成目标", async () => {
    const cwd = mkdtempSync(join(tmpdir(), "twinny-live-steer-"));
    const server = new CodexAppServer({ profile: "guest", binary: codex!, codexHome: home!, cwd,
      nativeBridgeBinary: bridge!, requestTimeoutMs: 30_000 });
    let timer: ReturnType<typeof setTimeout> | undefined;
    let sent = false;
    try {
      await server.start();
      const thread = await server.startThread(cwd);
      if (expectedModel) expect(thread.model).toBe(expectedModel);
      if (expectedProvider) expect(thread.modelProvider).toBe(expectedProvider);
      const threadId = thread.thread.id;
      const result = await Promise.race([
        server.runGoal({ threadId, cwd,
          objective: "Explain why 1 + 2 = 3 in one sentence, then mark this goal complete using the goal tool.",
          onTurnStarted: async (turnId) => {
            if (sent) return;
            sent = true;
            await server.steerTurn({ threadId, turnId,
              text: "Include the exact marker TWINNY_STEER_ACCEPTED in your final answer." });
          }
        }),
        new Promise<never>((_, reject) => { timer = setTimeout(() => reject(new Error("Steer acceptance timed out")), 120_000); })
      ]);
      expect(sent).toBe(true);
      expect(result.status).toBe("completed");
      expect(result.text).toContain("TWINNY_STEER_ACCEPTED");
    } finally {
      if (timer) clearTimeout(timer);
      await server.stop();
    }
  }, 180_000);
});
