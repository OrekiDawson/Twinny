import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

export function prereleaseVersion(base, channel, runId, attempt) {
  const match = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.exec(base);
  if (!match || !["alpha", "beta", "rc"].includes(channel) || !/^[1-9]\d*$/.test(runId) || !/^[1-9]\d*$/.test(attempt) || BigInt(attempt) >= 10000n) {
    throw new Error("Prerelease requires a stable SemVer, channel, positive run ID and attempt below 10000");
  }
  return `${base}-${channel}.${BigInt(runId) * 10000n + BigInt(attempt)}`;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const manifest = JSON.parse(readFileSync("package.json", "utf8"));
  console.log(prereleaseVersion(manifest.version, process.argv[4] ?? "alpha", process.argv[2] ?? "", process.argv[3] ?? ""));
}
