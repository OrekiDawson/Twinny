import type { UpgradeChannel } from "../types.js";

export interface ParsedTwinnyVersion {
  major: bigint;
  minor: bigint;
  patch: bigint;
  prerelease?: string[];
  build?: string[];
}

const semVerPattern = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/;

export function parseTwinnyVersion(version: string): ParsedTwinnyVersion | undefined {
  const match = semVerPattern.exec(version);
  if (!match) return undefined;
  return {
    major: BigInt(match[1]),
    minor: BigInt(match[2]),
    patch: BigInt(match[3]),
    ...(match[4] ? { prerelease: match[4].split(".") } : {}),
    ...(match[5] ? { build: match[5].split(".") } : {})
  };
}

export function isExpectedTwinnyVersion(version: string): boolean {
  return parseTwinnyVersion(version) !== undefined;
}

export function compareTwinnyVersions(left: string, right: string): number | undefined {
  const parsedLeft = parseTwinnyVersion(left);
  const parsedRight = parseTwinnyVersion(right);
  if (!parsedLeft || !parsedRight) return undefined;
  return compareParsedTwinnyVersions(parsedLeft, parsedRight);
}

export function compareParsedTwinnyVersions(left: ParsedTwinnyVersion, right: ParsedTwinnyVersion): number {
  for (const key of ["major", "minor", "patch"] as const) {
    if (left[key] !== right[key]) return left[key] > right[key] ? 1 : -1;
  }
  if (!left.prerelease || !right.prerelease) {
    return left.prerelease === right.prerelease ? 0 : left.prerelease ? -1 : 1;
  }
  for (let index = 0; index < Math.max(left.prerelease.length, right.prerelease.length); index += 1) {
    const leftPart = left.prerelease[index];
    const rightPart = right.prerelease[index];
    if (leftPart === undefined || rightPart === undefined) {
      return leftPart === rightPart ? 0 : leftPart === undefined ? -1 : 1;
    }
    if (leftPart === rightPart) continue;
    const leftNumeric = /^\d+$/.test(leftPart);
    const rightNumeric = /^\d+$/.test(rightPart);
    if (leftNumeric && rightNumeric) {
      const leftValue = BigInt(leftPart);
      const rightValue = BigInt(rightPart);
      return leftValue === rightValue ? 0 : leftValue > rightValue ? 1 : -1;
    }
    if (leftNumeric !== rightNumeric) return leftNumeric ? -1 : 1;
    return leftPart > rightPart ? 1 : -1;
  }
  return 0;
}

export function upgradeTagForChannel(channel: UpgradeChannel): "latest" | "beta" {
  return channel === "beta" ? "beta" : "latest";
}
