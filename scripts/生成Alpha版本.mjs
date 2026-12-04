import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { parseSemVer, releaseKind } from "./发行渠道.mjs";

export function prereleaseVersion(base, channel, runId, attempt) {
  let parsed;
  try {
    parsed = parseSemVer(base);
  } catch {
    throw new Error("Prerelease requires a stable SemVer, channel, positive run ID and attempt below 10000");
  }
  if (releaseKind(base) !== "stable" || !["alpha", "beta", "rc"].includes(channel) || !/^[1-9]\d*$/.test(runId) || !/^[1-9]\d*$/.test(attempt) || BigInt(attempt) >= 10000n) {
    throw new Error("Prerelease requires a stable SemVer, channel, positive run ID and attempt below 10000");
  }
  const core = base.split("+", 1)[0];
  const build = parsed.build ? `+${parsed.build.join(".")}` : "";
  return `${core}-${channel}.${BigInt(runId) * 10000n + BigInt(attempt)}${build}`;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const manifest = JSON.parse(readFileSync("package.json", "utf8"));
  console.log(prereleaseVersion(manifest.version, process.argv[4] ?? "alpha", process.argv[2] ?? "", process.argv[3] ?? ""));
}
