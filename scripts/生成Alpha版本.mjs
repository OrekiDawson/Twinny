import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

export function alphaVersion(base, runId, attempt) {
  const match = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.exec(base);
  if (!match || !/^[1-9]\d*$/.test(runId) || !/^[1-9]\d*$/.test(attempt)) {
    throw new Error("Alpha version requires a stable SemVer and positive run ID and attempt");
  }
  return `${match[1]}.${match[2]}.${BigInt(match[3]) + 1n}-alpha.${runId}.${attempt}`;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const manifest = JSON.parse(readFileSync("package.json", "utf8"));
  console.log(alphaVersion(manifest.version, process.argv[2] ?? "", process.argv[3] ?? ""));
}
