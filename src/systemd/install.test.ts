import path from "node:path";
import { describe, expect, it } from "vitest";
import { createSystemdUserServiceUnit, systemdUnitNameForHomeRandom } from "./unit.js";
import { systemdServiceEnvironment } from "./install.js";

describe("systemd user service helpers", () => {
  it("preserves the caller's Codex home when systemd changes the working directory", () => {
    const env = systemdServiceEnvironment({}, { CODEX_HOME: "./codex-data" });
    const unit = createSystemdUserServiceUnit({ twinnyHome: "/tmp/twinny-home", environment: env });
    expect(unit).toContain(`"CODEX_HOME=${path.resolve("./codex-data")}"`);
    expect(systemdServiceEnvironment({ CODEX_HOME: "./explicit" }, { CODEX_HOME: "./other" }).CODEX_HOME)
      .toBe(path.resolve("./explicit"));
    expect(systemdServiceEnvironment({}, {}).CODEX_HOME).toBeUndefined();
  });
  it("renders a user service that runs Twinny through the current Node executable", () => {
    const unitName = systemdUnitNameForHomeRandom("0123456789abcdef0123456789abcdef");
    const unit = createSystemdUserServiceUnit({
      unitName,
      twinnyHome: "/home/tester/.twinny",
      entrypoint: "/home/tester/.twinny/runner/node_modules/.bin/codex-twinny-bridge",
      environment: {
        PATH: "/usr/bin",
        CODEX_PERMISSION_PROFILE: ":danger-full-access",
        CODEX_INTERNAL_ORIGINATOR_OVERRIDE: "Codex Desktop",
        TWINNY_LARK_APP_SECRET: undefined
      }
    });

    expect(unit).toContain(`[Unit]\nDescription=Codex Twinny Bridge daemon (${unitName})`);
    expect(unit).toContain(`ExecStart="${process.execPath}" "${path.resolve("/home/tester/.twinny/runner/node_modules/.bin/codex-twinny-bridge")}" "run"`);
    expect(unit).toContain('Environment="PATH=/usr/bin" "TWINNY_HOME=/home/tester/.twinny"');
    expect(unit).not.toContain("TWINNY_LARK_APP_SECRET");
    expect(unit).toContain("UnsetEnvironment=CODEX_PERMISSION_PROFILE CODEX_INTERNAL_ORIGINATOR_OVERRIDE");
    expect(unit).toContain("WantedBy=default.target");
  });

  it("derives stable unit names from home random without exposing the raw value", () => {
    const firstRandom = "0123456789abcdef0123456789abcdef";
    const secondRandom = "fedcba9876543210fedcba9876543210";

    expect(systemdUnitNameForHomeRandom(firstRandom)).toBe(systemdUnitNameForHomeRandom(firstRandom));
    expect(systemdUnitNameForHomeRandom(firstRandom)).not.toBe(systemdUnitNameForHomeRandom(secondRandom));
    expect(systemdUnitNameForHomeRandom(firstRandom)).not.toContain(firstRandom);
    expect(systemdUnitNameForHomeRandom(firstRandom)).toMatch(/^codex-twinny-bridge-[a-f0-9]{16}\.service$/);
  });

  it("escapes systemd specifiers while preserving environment dollars", () => {
    const unit = createSystemdUserServiceUnit({
      twinnyHome: "/home/tester/twinny%home",
      entrypoint: "/home/tester/bin/twin$ny",
      environment: {
        FOO: "value%with$dollar",
        "bad-key": "ignored"
      }
    });

    expect(unit).toContain("WorkingDirectory=/home/tester/twinny%%home");
    expect(unit).toContain(`"${path.resolve("/home/tester/bin/twin$$ny")}"`);
    expect(unit).toContain('"FOO=value%%with$dollar"');
    expect(unit).not.toContain('"FOO=value%%with$$dollar"');
    expect(unit).not.toContain("bad-key");
  });

  it("escapes line breaks in environment assignments", () => {
    const unit = createSystemdUserServiceUnit({
      twinnyHome: "/tmp/twinny-home",
      environment: { CODEX_HOME: "/tmp/codex\nline\rreturn" }
    });
    expect(unit).toContain('"CODEX_HOME=/tmp/codex\\nline\\rreturn"');
    expect(unit).not.toContain("/tmp/codex\nline");
  });
});
