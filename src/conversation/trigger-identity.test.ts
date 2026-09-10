import { describe, expect, it, vi } from "vitest";
import type { CodexThreadRecord, IncomingLarkMessage } from "../types.js";
import { humanMessageOpenId, inheritedHumanTrigger, type HumanTurnTrigger, type TriggerIdentityRepository } from "./trigger-identity.js";

describe("human trigger inheritance", () => {
  function repository(triggers: HumanTurnTrigger[]) {
    const threads = new Map([
      ["child", { createdAt: 30, parentCodexThreadId: "parent" }],
      ["parent", { createdAt: 20, parentCodexThreadId: "root" }],
      ["root", { createdAt: 0 }]
    ]);
    const repo: TriggerIdentityRepository = {
      getCodexThreadById: vi.fn((id) => threads.get(id) as CodexThreadRecord | undefined),
      recordHumanTurnTrigger: vi.fn(),
      getLatestHumanTurnTrigger: vi.fn((threadId, before, botOpenId) => triggers
        .filter((t) => t.threadId === threadId && t.startedAt <= before && t.openId !== botOpenId)
        .sort((a, b) => b.startedAt - a.startedAt)[0])
    };
    return { repo, threads };
  }
  const trigger = (threadId: string, startedAt: number, openId: string): HumanTurnTrigger => ({ threadId, turnId: `${threadId}-${startedAt}`, startedAt, openId });

  it("uses the latest human turn in the target rather than the sender or creator", async () => {
    const { repo } = repository([trigger("child", 35, "ou_a"), trigger("child", 40, "ou_b"), trigger("parent", 29, "ou_c")]);
    expect(await inheritedHumanTrigger(repo, "child", 50)).toBe("ou_b");
    expect(await inheritedHumanTrigger(repo, "child", 36)).toBe("ou_a");
  });
  it("uses each child creation cutoff recursively and ignores future parent activity", async () => {
    const { repo } = repository([trigger("parent", 31, "ou_wrong"), trigger("root", 21, "ou_wrong2"), trigger("root", 19, "ou_right")]);
    expect(await inheritedHumanTrigger(repo, "child", 50)).toBe("ou_right");
    expect(repo.getLatestHumanTurnTrigger).toHaveBeenNthCalledWith(2, "parent", 30, undefined);
    expect(repo.getLatestHumanTurnTrigger).toHaveBeenNthCalledWith(3, "root", 20, undefined);
  });
  it("returns empty for missing history, missing threads and cycles", async () => {
    const { repo, threads } = repository([]);
    threads.set("root", { createdAt: 0, parentCodexThreadId: "child" });
    expect(await inheritedHumanTrigger(repo, "child", 50)).toBe("");
    expect(await inheritedHumanTrigger(repo, "missing", 50)).toBe("");
  });
  it("never treats bot, app or unknown senders as human", () => {
    for (const senderType of ["bot", "app", undefined]) {
      expect(humanMessageOpenId({ senderType, senderOpenId: "ou_bot" } as IncomingLarkMessage)).toBeUndefined();
    }
    expect(humanMessageOpenId({ senderType: "user", senderOpenId: "ou_bot" } as IncomingLarkMessage, "ou_bot")).toBeUndefined();
    expect(humanMessageOpenId({ senderType: "user", senderOpenId: "ou_human" } as IncomingLarkMessage)).toBe("ou_human");
  });
});
