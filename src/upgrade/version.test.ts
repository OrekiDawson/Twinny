import { describe, expect, it } from "vitest";
import { compareTwinnyVersions, isExpectedTwinnyVersion, parseTwinnyVersion, upgradeTagForChannel } from "./version.js";

describe("Twinny SemVer 2.0.0 handling", () => {
  it("accepts stable, prerelease and build metadata forms", () => {
    expect(parseTwinnyVersion("1.2.3")).toMatchObject({ major: 1n, minor: 2n, patch: 3n });
    expect(parseTwinnyVersion("1.2.3-alpha.10+windows.x64")?.prerelease).toEqual(["alpha", "10"]);
    expect(parseTwinnyVersion("1.2.3-alpha.10+windows.x64")?.build).toEqual(["windows", "x64"]);
    expect(isExpectedTwinnyVersion("999999999999999999999999.2.3")).toBe(true);
  });

  it("rejects v prefixes, malformed versions and leading zeroes", () => {
    for (const version of ["dev", "v1.2.3", "1.2", "01.2.3", "1.02.3", "1.2.03", "1.2.3-alpha.01", "1.2.3+build..id"]) {
      expect(isExpectedTwinnyVersion(version)).toBe(false);
    }
  });

  it("implements the SemVer prerelease ordering sequence", () => {
    const versions = [
      "1.0.0-alpha",
      "1.0.0-alpha.1",
      "1.0.0-alpha.beta",
      "1.0.0-beta",
      "1.0.0-beta.2",
      "1.0.0-beta.11",
      "1.0.0-rc.1",
      "1.0.0"
    ];
    for (let index = 0; index < versions.length - 1; index += 1) {
      expect(compareTwinnyVersions(versions[index], versions[index + 1])).toBe(-1);
    }
  });

  it("compares numeric core and prerelease identifiers without numeric overflow", () => {
    expect(compareTwinnyVersions("1.2.4-20260601", "1.2.3")).toBe(1);
    expect(compareTwinnyVersions("1.2.3-alpha.10", "1.2.3-alpha.9")).toBe(1);
    expect(compareTwinnyVersions("1.2.3-alpha.99999999999999999999", "1.2.3-alpha.99999999999999999998")).toBe(1);
    expect(compareTwinnyVersions("1.2.3-alpha", "1.2.3-alpha.1")).toBe(-1);
    expect(compareTwinnyVersions("1.2.3", "1.2.3-alpha.1")).toBe(1);
    expect(compareTwinnyVersions("1.2.3-alpha.1", "1.2.3-alpha.beta")).toBe(-1);
    expect(compareTwinnyVersions("1.2.3+build.2", "1.2.3+build.1")).toBe(0);
    expect(compareTwinnyVersions("1.2.3-alpha.1+sha.2", "1.2.3-alpha.1+sha.1")).toBe(0);
    expect(compareTwinnyVersions("dev", "1.2.3")).toBeUndefined();
  });

  it("maps user update channels to stable and prerelease dist-tags", () => {
    expect(upgradeTagForChannel("stable")).toBe("latest");
    expect(upgradeTagForChannel("beta")).toBe("beta");
  });
});
