import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { pathToFileURL } from "node:url";

const packageName = "codex-twinny-bridge";
const repo = "OrekiDawson/codex-twinny-bridge";
const registry = "https://registry.npmjs.org";

function digest(buffer, algorithm, encoding = "hex") {
  return createHash(algorithm).update(buffer).digest(encoding);
}

export function releaseKind(version) {
  if (/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(version ?? "")) return "stable";
  if (/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)-alpha\.[1-9]\d*\.[1-9]\d*$/.test(version ?? "")) return "alpha";
  throw new Error("Invalid release version");
}

export function releasePolicy(version) {
  const kind = releaseKind(version);
  return { kind, npmTag: kind === "stable" ? "latest" : "next", prerelease: kind === "alpha" };
}

export function assertStableUpgrade(previous, candidate) {
  if (releaseKind(previous) !== "stable" || releaseKind(candidate) !== "stable") throw new Error("Upgrade requires stable versions");
  const before = previous.split(".").map(BigInt);
  const after = candidate.split(".").map(BigInt);
  const firstDifference = after.findIndex((value, index) => value !== before[index]);
  if (firstDifference < 0 || after[firstDifference] < before[firstDifference]) throw new Error("Candidate must be newer than the previous stable version");
}

export function readArtifact(version, directory) {
  releaseKind(version);
  const filename = `${packageName}-${version}.tgz`;
  const archive = readFileSync(path.join(directory, filename));
  const sums = readFileSync(path.join(directory, "SHA256SUMS"));
  if (sums.toString() !== `${digest(archive, "sha256")}  ${filename}\n`) throw new Error("Local SHA256SUMS mismatch");
  return { filename, archive, sums };
}

async function request(url, options = {}, fetchImpl = fetch) {
  const response = await fetchImpl(url, options);
  if (response.status === 404) return null;
  if (!response.ok) throw new Error(`Remote request failed: ${response.status} ${url}`);
  return response;
}

export async function checkNpm(version, bytes, base = registry, fetchImpl = fetch) {
  const response = await request(`${base}/${packageName}/${encodeURIComponent(version)}`, {}, fetchImpl);
  if (!response) return false;
  const metadata = await response.json();
  if (metadata.name !== packageName || metadata.version !== version) throw new Error("npm package identity mismatch");
  const expectedIntegrity = `sha512-${digest(bytes, "sha512", "base64")}`;
  if (metadata.dist?.integrity !== expectedIntegrity) throw new Error("npm integrity mismatch");
  const tarball = new URL(metadata.dist.tarball);
  if (tarball.origin !== new URL(base).origin) throw new Error("Unexpected npm tarball origin");
  const archive = await request(tarball.href, { redirect: "error" }, fetchImpl);
  if (!archive) throw new Error("npm tarball missing");
  if (digest(Buffer.from(await archive.arrayBuffer()), "sha256") !== digest(bytes, "sha256")) {
    throw new Error("npm tarball hash mismatch");
  }
  return true;
}

export function checkRelease(release, version, files) {
  if (release.tag_name !== `v${version}` || release.prerelease !== releasePolicy(version).prerelease || release.draft) {
    throw new Error("GitHub release identity mismatch");
  }
  const missing = [];
  for (const [name, bytes] of files) {
    const assets = release.assets.filter((asset) => asset.name === name);
    if (assets.length > 1) throw new Error(`Duplicate GitHub asset: ${name}`);
    if (assets.length === 0) { missing.push(name); continue; }
    if (assets[0].state !== "uploaded" || assets[0].digest !== `sha256:${digest(bytes, "sha256")}`) {
      throw new Error(`GitHub asset hash mismatch: ${name}`);
    }
  }
  return missing;
}

function run(command, args) {
  const result = spawnSync(command, args, { stdio: "inherit" });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(`${command} failed: ${result.status}`);
}

async function main() {
  const [channel, version, directory] = process.argv.slice(2);
  if (!["npm", "github"].includes(channel) || !directory) {
    throw new Error("Usage: release-channels.mjs <npm|github> <version> <artifact-directory>");
  }
  const { kind, npmTag } = releasePolicy(version);
  const { filename, archive, sums } = readArtifact(version, directory);
  if (channel === "npm") {
    if (!await checkNpm(version, archive)) {
      run("npm", ["publish", path.join(directory, filename), "--provenance", "--access", "public", "--tag", npmTag]);
    }
    if (!await checkNpm(version, archive)) throw new Error("Published npm version missing");
    console.log(`npm version and archive verified: ${version}`);
    return;
  }
  if (!await checkNpm(version, archive)) throw new Error("npm version must exist before GitHub publication");
  const files = new Map([[filename, archive], ["SHA256SUMS", sums]]);
  const headers = { Authorization: `Bearer ${process.env.GH_TOKEN}`, Accept: "application/vnd.github+json", "User-Agent": "twinny-release" };
  const url = `https://api.github.com/repos/${repo}/releases/tags/v${version}`;
  let response = await request(url, { headers });
  if (!response) {
    const args = ["release", "create", `v${version}`, "--repo", repo, "--title", kind === "stable" ? `稳定版 ${version}` : `Alpha ${version}`, "--notes", kind === "stable" ? "稳定版发行。" : "自动构建的 Alpha 预发行版本。", "--verify-tag"];
    if (kind === "alpha") args.push("--prerelease");
    run("gh", args);
    response = await request(url, { headers });
    if (!response) throw new Error("GitHub release missing after creation");
  }
  const missing = checkRelease(await response.json(), version, files);
  if (missing.length) run("gh", ["release", "upload", `v${version}`, ...missing.map((name) => path.join(directory, name)), "--repo", repo]);
  response = await request(url, { headers });
  if (!response || checkRelease(await response.json(), version, files).length) throw new Error("GitHub release assets missing");
  console.log(`GitHub release version and asset hashes verified: ${version}`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => { console.error(error); process.exitCode = 1; });
}
