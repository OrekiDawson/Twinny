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

  it.skipIf(process.platform !== "linux")("preserves safe diagnostic fields from the npm quota failure", () => {
    const cause = Object.assign(new Error("failed at /tmp/private-token"), {
      code: "Unknown system error -122", errno: -osConstants.errno.EDQUOT,
      syscall: "write", path: "/tmp/private-token"
    });
    const message = toErrorMessage(new Error("outer secret", { cause }));
    expect(message).toContain("code=Unknown system error -122");
    expect(message).toContain("errno=-122");
    expect(message).toContain("syscall=write");
    expect(message).toContain("path=<已隐藏>");
    expect(message).toContain("cause=第1层");
    expect(message).toContain("用户配额");
    expect(message).not.toContain("private-token");
    expect(message).not.toContain("outer secret");
  });

  it("omits untrusted diagnostic values while retaining space guidance", () => {
    const error = Object.assign(new Error("secret"), {
      code: "ENOSPC", errno: -28, syscall: "secret-token", path: "/home/user/secret"
    });
    const message = toErrorMessage(error);
    expect(message).toContain("errno=-28");
    expect(message).toContain("path=<已隐藏>");
    expect(message).toContain("可用空间");
    expect(message).not.toContain("secret");
  });

  it("snapshots the error code and rejects untrusted errno values", () => {
    const error = Object.assign(new Error("secret-path"), { errno: "secret-path" });
    let reads = 0;
    Object.defineProperty(error, "code", { get() { return reads++ === 0 ? "ENOSPC" : "Unknown system error secret-path"; } });
    const message = toErrorMessage(error);
    expect(reads).toBe(1);
    expect(message).toContain("code=ENOSPC");
    expect(message).not.toContain("secret-path");
  });

  it("preserves quota guidance when errno is a Symbol", () => {
    const error = Object.assign(new Error("/private/secret"), { code: "EDQUOT", errno: Symbol("private") });
    const message = toErrorMessage(error);
    expect(message).toContain("磁盘配额已用尽 (EDQUOT)");
    expect(message).not.toContain("/private/secret");
  });

  it.each(["errno", "syscall", "path"])("keeps the storage diagnosis when %s access fails", (property) => {
    const error = Object.assign(new Error("secret-path"), { code: "ENOSPC" });
    Object.defineProperty(error, property, { get() { throw new Error("unavailable"); } });
    const message = toErrorMessage(error);
    expect(message).toContain("磁盘空间不足 (ENOSPC)");
    expect(message).not.toContain("secret-path");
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
