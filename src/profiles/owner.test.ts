import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { defaultOwnerCodexTarget } from "./owner.js";

describe("defaultOwnerCodexTarget", () => {
  it("uses CC Switch by default", () => {
    const home = path.join(os.tmpdir(), "owner-home");
    expect(defaultOwnerCodexTarget(home, {})).toBe(path.join(home, ".codex-3rdparty"));
  });

  it("honors an explicit CODEX_HOME", () => {
    const home = path.join(os.tmpdir(), "owner-home");
    expect(defaultOwnerCodexTarget(home, { CODEX_HOME: "~/isolated-codex" })).toBe(path.join(home, "isolated-codex"));
  });
});
