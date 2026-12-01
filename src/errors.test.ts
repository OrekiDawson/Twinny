import { describe, expect, it } from "vitest";
import { constants as osConstants } from "node:os";
import { toErrorMessage } from "./errors.js";

describe("storage error diagnostics", () => {
  it("identifies quota errors carried by a wrapped cause", () => {
    const cause = Object.assign(new Error("write failed"), { code: "EDQUOT" });
    expect(toErrorMessage(new Error("request failed", { cause }))).toContain("磁盘配额已用尽 (EDQUOT)");
  });

  it("identifies ENOSPC and retains credential redaction", () => {
    const error = Object.assign(new Error("api_key=fake-key"), { code: "ENOSPC" });
    expect(toErrorMessage(error)).toContain("磁盘空间不足 (ENOSPC)");
    expect(toErrorMessage(error)).not.toContain("fake-key");
  });

  it.skipIf(process.platform !== "linux")("identifies Linux UNKNOWN errno -122 as EDQUOT", () => {
    const error = Object.assign(new Error("UNKNOWN: unknown error, write"), {
      code: "UNKNOWN", errno: -osConstants.errno.EDQUOT, syscall: "write"
    });
    expect(toErrorMessage(error)).toContain("磁盘配额已用尽 (EDQUOT)");
  });

  it("does not classify unrelated UNKNOWN errors as storage failures", () => {
    const error = Object.assign(new Error("unknown error"), { code: "UNKNOWN", errno: -1 });
    expect(toErrorMessage(error)).toBe("unknown error");
  });

  it.each(["code", "errno", "cause"])("retains the original message when %s access fails", (property) => {
    const error = new Error("diagnostic failed");
    Object.defineProperty(error, property, { get() { throw new Error("unavailable"); } });
    expect(toErrorMessage(error)).toBe("diagnostic failed");
  });
});
