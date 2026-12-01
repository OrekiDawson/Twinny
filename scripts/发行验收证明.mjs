import { createHash } from "node:crypto";
import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { releaseKind } from "./发行渠道.mjs";

export const platforms = ["ubuntu-latest", "macos-latest", "windows-latest"];

export function expectedMetadata(env) {
  const { RELEASE_VERSION: version, ARCHIVE_SHA256: archiveSha256, ARTIFACT_ID: artifactId,
    ARTIFACT_DIGEST: artifactDigest, GITHUB_RUN_ID: runId, SOURCE_ATTEMPT: attempt,
    GITHUB_SHA: sourceSha, GITHUB_REPOSITORY: repository } = env;
  releaseKind(version);
  if (!/^[a-f0-9]{64}$/.test(archiveSha256 ?? "")) throw new Error("Invalid archive digest");
  if (!/^[1-9]\d*$/.test(artifactId ?? "") || !/^[a-f0-9]{64}$/.test(artifactDigest ?? "") ||
      !/^[1-9]\d*$/.test(runId ?? "") || !/^[1-9]\d*$/.test(attempt ?? "") ||
      !/^[a-f0-9]{40}$/.test(sourceSha ?? "") || repository !== "OrekiDawson/codex-twinny-bridge") {
    throw new Error("Invalid acceptance identity");
  }
  return { version, archiveSha256, artifactId, artifactDigest, runId, attempt, sourceSha, repository };
}

export function verifyPackage(env, directory = "artifacts") {
  const { RELEASE_VERSION: version, ARCHIVE_SHA256: expected } = env;
  releaseKind(version);
  if (!/^[a-f0-9]{64}$/.test(expected ?? "")) throw new Error("Invalid archive digest");
  const actual = createHash("sha256").update(readFileSync(path.join(directory, `codex-twinny-bridge-${version}.tgz`))).digest("hex");
  if (actual !== expected) throw new Error("Archive differs from original build");
}

export function acceptanceRecord(env) {
  const metadata = expectedMetadata(env);
  if (!platforms.includes(env.ACCEPTANCE_OS)) throw new Error("Invalid acceptance platform");
  return { ...metadata, platform: env.ACCEPTANCE_OS };
}

export function verifyRecords(records, expected) {
  if (records.length !== platforms.length) throw new Error("Expected three platform records");
  const seen = new Set();
  for (const record of records) {
    if (!platforms.includes(record.platform) || seen.has(record.platform)) throw new Error("Invalid or duplicate platform");
    seen.add(record.platform);
    for (const [key, value] of Object.entries(expected)) {
      if (record[key] !== value) throw new Error(`Acceptance record mismatch: ${key}`);
    }
  }
  return { ...expected, platforms: [...platforms] };
}

export function verifyAttestation(results, expected) {
  if (!Array.isArray(results) || !results.some(result => {
    const predicate = result?.verificationResult?.statement?.predicate;
    return predicate && Object.entries(expected).every(([key, value]) => predicate[key] === value) &&
      JSON.stringify(predicate.platforms) === JSON.stringify(platforms);
  })) throw new Error("No verified attestation matches this acceptance");
}

export function verifyBuildAttestation(results, env) {
  const { GITHUB_REPOSITORY: repository, SOURCE_RUN_ID: runId, SOURCE_ATTEMPT: first, SOURCE_LAST_ATTEMPT: last } = env;
  if (repository !== "OrekiDawson/codex-twinny-bridge" || !/^[1-9]\d*$/.test(runId ?? "") ||
      !/^[1-9]\d*$/.test(first ?? "") || !/^[1-9]\d*$/.test(last ?? "") ||
      !Number.isSafeInteger(Number(first)) || !Number.isSafeInteger(Number(last)) || Number(first) > Number(last)) {
    throw new Error("Invalid build attestation identity");
  }
  const prefix = `https://github.com/${repository}/actions/runs/${runId}/attempts/`;
  if (!Array.isArray(results) || !results.some(result => {
    const statement = result?.verificationResult?.statement;
    const invocation = statement?.predicate?.runDetails?.metadata?.invocationId;
    if (statement?.predicateType !== "https://slsa.dev/provenance/v1" || typeof invocation !== "string" || !invocation.startsWith(prefix)) return false;
    const attempt = invocation.slice(prefix.length);
    return /^[1-9]\d*$/.test(attempt) && Number.isSafeInteger(Number(attempt)) && Number(attempt) >= Number(first) && Number(attempt) <= Number(last);
  })) throw new Error("No verified build attestation matches the source run");
}

function main() {
  const mode = process.argv[2];
  verifyPackage(process.env, process.env.TWINNY_ARTIFACT_DIR || "artifacts");
  if (mode === "package") return;
  if (mode === "verify-build-attestation") {
    verifyBuildAttestation(JSON.parse(readFileSync(process.env.TWINNY_BUILD_PROOF, "utf8")), process.env);
    return;
  }
  if (mode === "record") {
    const record = acceptanceRecord(process.env);
    writeFileSync(`发行验收记录-${record.platform}.json`, JSON.stringify(record));
    return;
  }
  if (mode === "verify") {
    const names = readdirSync("acceptance").sort();
    const expectedNames = platforms.map(os => `发行验收记录-${os}.json`).sort();
    if (JSON.stringify(names) !== JSON.stringify(expectedNames)) throw new Error("Unexpected acceptance files");
    const records = names.map(name => JSON.parse(readFileSync(path.join("acceptance", name), "utf8")));
    writeFileSync("acceptance-predicate.json", JSON.stringify(verifyRecords(records, expectedMetadata(process.env))));
    return;
  }
  if (mode === "verify-attestation") {
    verifyAttestation(JSON.parse(readFileSync(process.env.TWINNY_ACCEPTANCE_PROOF || "verified-acceptance.json", "utf8")), expectedMetadata(process.env));
    return;
  }
  throw new Error("Invalid command");
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main();
