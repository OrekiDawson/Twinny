import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { execFileSync, spawnSync } from "node:child_process";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { gunzipSync } from "node:zlib";

const packageName = "codex-twinny-bridge";
const repo = "OrekiDawson/codex-twinny-bridge";
const 发行页面最大字节 = 16 * 1024 * 1024;
const 发行分页请求预算 = 150;

class 发行页面超限错误 extends Error {}

function digest(buffer, algorithm, encoding = "hex") {
  return createHash(algorithm).update(buffer).digest(encoding);
}

export function releaseKind(version) {
  const parsed = parseSemVer(version);
  if (!parsed.prerelease) return "stable";
  const prerelease = parsed.prerelease.join(".");
  const projectPrerelease = /^(alpha|beta|rc)\.([1-9]\d*)$/.exec(prerelease);
  if (projectPrerelease) return projectPrerelease[1];
  throw new Error("Invalid release version");
}

function isLegacyAlphaVersion(version) {
  const parsed = parseSemVer(version);
  return /^alpha\.[1-9]\d*\.[1-9]\d*$/.test(parsed.prerelease?.join(".") ?? "");
}

export function releasePolicy(version, { allowLegacyAlpha = false } = {}) {
  const kind = allowLegacyAlpha && isLegacyAlphaVersion(version) ? "alpha" : releaseKind(version);
  return { kind, prerelease: kind !== "stable" };
}

export function 读取发行标签() {
  const 输出文本 = execFileSync("git", ["ls-remote", "--tags", "--refs", `https://github.com/${repo}.git`], {
    encoding: "utf8",
    timeout: 30_000,
    windowsHide: process.platform === "win32"
  });
  return 输出文本.split(/\r?\n/).flatMap((输出行) => {
    const 标签名 = 输出行.split(/\s+/, 2)[1]?.replace(/^refs\/tags\//, "");
    if (!标签名) return [];
    const 版本 = 标签名.startsWith("v") ? 标签名.slice(1) : 标签名;
    try {
      return [{ tag: 标签名, version: 版本, kind: releaseKind(版本) }];
    } catch {
      return [];
    }
  });
}

async function 读取有大小限制的发行页面(响应) {
  const 长度头 = 响应.headers.get("content-length");
  const 声明长度 = 长度头 === null ? Number.NaN : Number(长度头);
  if (Number.isFinite(声明长度) && 声明长度 > 发行页面最大字节) {
    await 响应.body?.cancel();
    throw new 发行页面超限错误("GitHub 发行列表页面超过大小限制");
  }
  if (!响应.body) throw new Error("GitHub 发行列表响应为空");
  const 读取器 = 响应.body.getReader();
  const 数据块列表 = [];
  let 已读字节 = 0;
  try {
    while (true) {
      const { done: 已结束, value: 数据块 } = await 读取器.read();
      if (已结束) break;
      已读字节 += 数据块.byteLength;
      if (已读字节 > 发行页面最大字节) {
        await 读取器.cancel();
        throw new 发行页面超限错误("GitHub 发行列表页面超过大小限制");
      }
      数据块列表.push(Buffer.from(数据块));
    }
  } finally {
    读取器.releaseLock();
  }
  return JSON.parse(Buffer.concat(数据块列表, 已读字节).toString("utf8"));
}

export async function 扫描已发布发行记录(初始值, 累积发布, 请求函数 = fetch, 接口基址 = "https://api.github.com", 令牌, 用户代理 = "twinny-release") {
  if (typeof 累积发布 !== "function") throw new Error("GitHub 发行记录处理器无效");
  const 请求头 = { Accept: "application/vnd.github+json", "User-Agent": 用户代理 };
  if (令牌) 请求头.Authorization = `Bearer ${令牌}`;
  const 查询信号 = AbortSignal.timeout(30_000);
  let 已请求页数 = 0;
  let 每页数量 = 100;
  while (true) {
    let 累积值 = 初始值;
    let 需要缩小页面 = false;
    for (let 页码 = 1; ; 页码++) {
      if (已请求页数 >= 发行分页请求预算) throw new Error("GitHub 发行历史超过安全查询预算");
      已请求页数++;
      const 响应 = await 请求函数(`${接口基址}/repos/${repo}/releases?per_page=${每页数量}&page=${页码}`, {
        headers: 请求头,
        signal: 查询信号
      });
      if (!响应.ok) throw new Error(`读取 GitHub 发行列表失败：${响应.status}`);
      let 页面记录;
      try {
        页面记录 = await 读取有大小限制的发行页面(响应);
      } catch (错误) {
        if (!(错误 instanceof 发行页面超限错误)) throw 错误;
        需要缩小页面 = true;
        break;
      }
      if (!Array.isArray(页面记录)) throw new Error("GitHub 发行列表不是有效数组");
      for (const 发布 of 页面记录) {
        if (!发布 || typeof 发布 !== "object" || Array.isArray(发布) || typeof 发布.tag_name !== "string" || !发布.tag_name || typeof 发布.draft !== "boolean" || typeof 发布.prerelease !== "boolean") {
          throw new Error("GitHub 发行记录元数据无效");
        }
        if (!发布.draft) 累积值 = await 累积发布(累积值, 发布);
      }
      const 分页链接 = 响应.headers.get("link");
      const 有下一页 = 分页链接 !== null
        && 分页链接.split(/,\s*</).some((链接) => /;\s*rel="?next"?(?:\s*;|\s*$)/i.test(链接));
      if (!有下一页) return 累积值;
    }
    if (!需要缩小页面) throw new Error("GitHub 发行历史超过安全分页预算");
    if (每页数量 === 1) throw new 发行页面超限错误("GitHub 发行列表页面超过大小限制");
    每页数量 = Math.max(1, Math.floor(每页数量 / 2));
  }
}

export function verifyReleaseArchive(archive, version) {
  let tar;
  try {
    tar = gunzipSync(archive);
  } catch (error) {
    throw new Error(`Release archive is not a valid gzip tarball: ${error.message}`);
  }
  const entries = new Map();
  for (let offset = 0; offset + 512 <= tar.length;) {
    const header = tar.subarray(offset, offset + 512);
    if (header.every((byte) => byte === 0)) break;
    const name = header.toString("utf8", 0, 100).replace(/\0.*$/, "");
    const prefix = header.toString("utf8", 345, 500).replace(/\0.*$/, "");
    const fileName = prefix ? `${prefix}/${name}` : name;
    const checksumText = header.toString("ascii", 148, 156).replace(/\0.*$/, "").trim();
    const storedChecksum = /^[0-7]+$/.test(checksumText) ? Number.parseInt(checksumText, 8) : Number.NaN;
    let calculatedChecksum = 0;
    for (let index = 0; index < header.length; index++) {
      calculatedChecksum += index >= 148 && index < 156 ? 0x20 : header[index];
    }
    if (!Number.isSafeInteger(storedChecksum) || storedChecksum !== calculatedChecksum) {
      throw new Error(`Release archive has an invalid tar header checksum: ${fileName}`);
    }
    const sizeText = header.toString("ascii", 124, 136).replace(/\0.*$/, "").trim();
    const size = sizeText ? Number.parseInt(sizeText, 8) : 0;
    const contentStart = offset + 512;
    const contentEnd = contentStart + size;
    if (!Number.isSafeInteger(size) || size < 0 || contentEnd > tar.length) {
      throw new Error(`Release archive contains an invalid tar entry: ${fileName}`);
    }
    if (["package/package.json", "package/dist/version.json", "package/dist/version.js"].includes(fileName)) {
      entries.set(fileName, tar.subarray(contentStart, contentEnd).toString("utf8"));
    }
    offset = contentStart + Math.ceil(size / 512) * 512;
  }
  const packageJson = entries.get("package/package.json");
  const runtimeJson = entries.get("package/dist/version.json");
  const runtimeModule = entries.get("package/dist/version.js");
  if (!packageJson || !runtimeJson || !runtimeModule) {
    throw new Error("Release archive is missing package or runtime version metadata");
  }
  let packageVersion;
  let runtimeVersion;
  try {
    packageVersion = JSON.parse(packageJson).version;
    runtimeVersion = JSON.parse(runtimeJson).version;
  } catch (error) {
    throw new Error(`Release archive version metadata is invalid: ${error.message}`);
  }
  const expectedRuntimeModule = `export const TWINNY_VERSION = ${JSON.stringify(version)};\n`;
  if (packageVersion !== version || runtimeVersion !== version || runtimeModule !== expectedRuntimeModule) {
    throw new Error(`Release archive version metadata does not match ${version}`);
  }
  return { packageVersion, runtimeVersion };
}

export async function ensureReleaseTag(version, commitSha, token, apiBase = "https://api.github.com", fetchImpl = fetch) {
  releaseKind(version);
  if (!/^[0-9a-f]{40}$/i.test(commitSha)) throw new Error("Release commit SHA must be a full Git SHA");
  if (!token) throw new Error("GitHub token is required to create a release tag");
  const headers = { Authorization: `Bearer ${token}`, Accept: "application/vnd.github+json", "User-Agent": "twinny-release" };
  const legacyUrl = `${apiBase}/repos/${repo}/git/ref/tags/${encodeURIComponent(`v${version}`)}`;
  const legacy = await fetchImpl(legacyUrl, { headers });
  if (legacy.status === 200) {
    throw new Error(`Historical v-prefixed tag v${version} exists; refusing to create an alias`);
  }
  if (legacy.status !== 404) throw new Error(`Historical tag lookup failed: ${legacy.status}`);

  const create = await fetchImpl(`${apiBase}/repos/${repo}/git/refs`, {
    method: "POST",
    headers: { ...headers, "Content-Type": "application/json" },
    body: JSON.stringify({ ref: `refs/tags/${version}`, sha: commitSha })
  });
  if (create.ok) return "created";
  if (create.status !== 422) throw new Error(`Release tag creation failed: ${create.status}`);

  const current = await fetchImpl(`${apiBase}/repos/${repo}/git/ref/tags/${encodeURIComponent(version)}`, { headers });
  if (!current.ok) throw new Error(`Existing release tag lookup failed: ${current.status}`);
  const reference = await current.json();
  if (reference.object?.type !== "commit" || reference.object.sha !== commitSha) {
    throw new Error("Existing release tag does not point directly to the expected commit");
  }
  return "verified";
}

export function npmPackOutputFilename(output) {
  let result;
  try {
    result = JSON.parse(output);
  } catch {
    throw new Error("npm pack returned invalid JSON metadata");
  }
  const filename = Array.isArray(result) && result.length === 1 ? result[0]?.filename : undefined;
  if (typeof filename !== "string" || filename !== path.basename(filename) || !filename.endsWith(".tgz")) {
    throw new Error("npm pack did not report a safe tarball filename");
  }
  return filename;
}

export function compareVersions(a, b) {
  const left = parseSemVer(a), right = parseSemVer(b);
  for (let i = 0; i < 3; i++) if (left.core[i] !== right.core[i]) return left.core[i] > right.core[i] ? 1 : -1;
  if (!left.prerelease || !right.prerelease) return left.prerelease === right.prerelease ? 0 : left.prerelease ? -1 : 1;
  for (let i = 0; i < Math.max(left.prerelease.length, right.prerelease.length); i++) {
    const x = left.prerelease[i], y = right.prerelease[i];
    if (x === undefined || y === undefined) return x === y ? 0 : x === undefined ? -1 : 1;
    if (x === y) continue;
    const xn = /^\d+$/.test(x), yn = /^\d+$/.test(y);
    if (xn && yn) return BigInt(x) > BigInt(y) ? 1 : -1;
    if (xn !== yn) return xn ? -1 : 1;
    return x > y ? 1 : -1;
  }
  return 0;
}

export function parseSemVer(version) {
  const match = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/.exec(version ?? "");
  if (!match) throw new Error("Invalid SemVer version");
  return {
    core: match.slice(1, 4).map(BigInt),
    prerelease: match[4]?.split("."),
    build: match[5]?.split(".")
  };
}

export function assertStableUpgrade(previous, candidate) {
  if (releaseKind(previous) !== "stable" || releaseKind(candidate) !== "stable") throw new Error("Upgrade requires stable versions");
  if (compareVersions(candidate, previous) <= 0) throw new Error("Candidate must be newer than the previous stable version");
}

export function 校验稳定版候选版本(候选版本) {
  if (releaseKind(候选版本) !== "stable") throw new Error("GitHub stable-upgrade verification requires a stable candidate version");
  return 候选版本;
}

export function readArtifact(version, directory) {
  releasePolicy(version, { allowLegacyAlpha: true });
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

export function releaseReader(version, headers, fetchImpl = fetch) {
  const base = `https://api.github.com/repos/${repo}/releases`;
  let id;
  return async () => {
    if (id === undefined) {
      const matches = [];
      for (let page = 1; ; page++) {
        const response = await request(`${base}?per_page=100&page=${page}`, { headers }, fetchImpl);
        if (!response) throw new Error("GitHub release list unavailable");
        const releases = await response.json();
        if (!Array.isArray(releases)) throw new Error("Invalid GitHub release list");
        matches.push(...releases.filter((release) => release.tag_name === version || release.tag_name === `v${version}`));
        if (releases.length < 100) break;
      }
      if (matches.length > 1) throw new Error("Duplicate GitHub release tag");
      if (matches.length === 0) return null;
      if (!Number.isSafeInteger(matches[0].id) || matches[0].id <= 0) throw new Error("Invalid GitHub release ID");
      id = matches[0].id;
    }
    const response = await request(`${base}/${id}`, { headers }, fetchImpl);
    if (!response) throw new Error("GitHub release missing");
    const release = await response.json();
    if (release.id !== id) throw new Error("GitHub release ID mismatch");
    return release;
  };
}

export function checkRelease(release, version, files) {
  if (!Number.isSafeInteger(release.id) || release.id <= 0 || ![version, `v${version}`].includes(release.tag_name) || release.prerelease !== releasePolicy(version, { allowLegacyAlpha: true }).prerelease || typeof release.draft !== "boolean") {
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
  const result = spawnSync(command, args, { stdio: "inherit", windowsHide: process.platform === "win32" });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(`${command} failed: ${result.status}`);
}

export async function uploadAsset(id, name, bytes, token, base = `https://uploads.github.com/repos/${repo}/releases`, fetchImpl = fetch, timeoutMs = 180_000) {
  const response = await fetchImpl(`${base}/${id}/assets?name=${encodeURIComponent(name)}`, {
    method: "POST", redirect: "error", body: bytes, signal: AbortSignal.timeout(timeoutMs),
    headers: { Authorization: `Bearer ${token}`, "User-Agent": "twinny-release", "Content-Type": "application/octet-stream", "Content-Length": String(bytes.length), Accept: "application/vnd.github+json" }
  });
  if (!response.ok) throw new Error(`GitHub asset upload failed: ${response.status}`);
}

export async function reconcileRelease({ version, files, directory, getRelease, command, upload, runId }) {
  const { kind } = releasePolicy(version, { allowLegacyAlpha: true });
  if (!/^\d+$/.test(runId ?? "")) throw new Error("A GitHub Actions run ID is required to reconcile a release");
  const runMarker = `<!-- twinny-release-run:${runId} -->`;
  let release = await getRelease();
  if (!release) {
    if (isLegacyAlphaVersion(version)) throw new Error("Legacy Alpha versions are read-only and cannot create new releases");
    const label = kind === "rc" ? "RC" : kind === "beta" ? "Beta" : "Alpha";
    const notes = kind === "stable" ? "稳定版发行。" : `自动构建的 ${label} 预发行版本。`;
    const args = ["release", "create", version, "--repo", repo, "--title", kind === "stable" ? `稳定版 ${version}` : `${label} ${version}`, "--notes", `${notes}\n\n${runMarker}`, "--verify-tag", "--draft"];
    if (kind !== "stable") args.push("--prerelease");
    command("gh", args);
    release = await getRelease();
    if (!release || !release.draft) throw new Error("GitHub draft missing after creation");
  }
  const releaseId = release.id;
  const legacyTag = release.tag_name === `v${version}`;
  if (legacyTag || isLegacyAlphaVersion(version)) {
    if (release.draft) throw new Error("Legacy releases are immutable; refusing to change them");
    const missing = checkRelease(release, version, files);
    if (missing.length) throw new Error("Legacy releases are immutable; refusing to change them");
    return;
  }
  if (!release.draft) {
    const missing = checkRelease(release, version, files);
    if (missing.length) throw new Error("Existing GitHub releases are immutable; refusing to change them");
    return;
  }
  function validateStarters(current) {
    if (!current || current.id !== releaseId) throw new Error("GitHub release ID mismatch");
    if (current.tag_name !== version) throw new Error("GitHub release tag mismatch; refusing to change a historical release");
    checkRelease({ ...current, assets: current.assets.filter((asset) => asset.state !== "starter") }, version, files);
    if (current.draft && !current.body?.includes(runMarker)) {
      throw new Error("Existing GitHub draft belongs to another workflow run; refusing to change it");
    }
    const starters = [];
    for (const [name] of files) {
      const assets = current.assets.filter((asset) => asset.name === name);
      if (assets.length > 1) throw new Error(`Duplicate GitHub asset: ${name}`);
      if (assets[0]?.state === "starter") {
        if (!current.draft || !Number.isSafeInteger(assets[0].id) || assets[0].id <= 0) throw new Error(`Unsafe GitHub starter asset: ${name}`);
        starters.push(assets[0]);
      }
    }
    return starters;
  }
  const starters = validateStarters(release);
  if (starters.length) {
    const details = starters.map(({ name, id }) => `${JSON.stringify(name)} (asset ID ${id})`).join(", ");
    throw new Error(`GitHub starter assets require manual inspection before retry: release ID ${releaseId}, ${details}; see docs/发行恢复.md`);
  }
  release = await getRelease();
  if (!release || release.id !== releaseId) throw new Error("GitHub release ID mismatch");
  const currentStarters = validateStarters(release);
  if (currentStarters.length) throw new Error("GitHub starter assets require manual inspection before retry");
  const missing = checkRelease(release, version, files);
  if (!release.draft && missing.length) throw new Error("Published GitHub release is missing assets");
  for (const name of missing) {
    const current = await getRelease();
    validateStarters(current);
    if (!current.draft) {
      if (checkRelease(current, version, files).length) throw new Error("GitHub release is no longer a draft; refusing to upload assets");
      return;
    }
    if (!checkRelease(current, version, files).includes(name)) continue;
    await upload(release.id, name, files.get(name));
  }
  const checked = await getRelease();
  const checkedStarters = validateStarters(checked);
  if (checkedStarters.length) throw new Error("GitHub starter assets require manual inspection before retry");
  if (!checked || checkRelease(checked, version, files).length) throw new Error("GitHub release assets missing");
  if (checked.draft) {
    command("gh", ["api", "--method", "PATCH", `repos/${repo}/releases/${checked.id}`, "-F", "draft=false"]);
    const published = await getRelease();
    if (!published || published.draft || checkRelease(published, version, files).length) throw new Error("GitHub release publication verification failed");
  }
}

async function main() {
  const [channel, version, directory] = process.argv.slice(2);
  if (channel === "tag") {
    if (!version || !directory) throw new Error("Usage: 发行渠道.mjs tag <version> <commit-sha>");
    const result = await ensureReleaseTag(version, directory, process.env.GH_TOKEN);
    console.log(`Release tag ${version}: ${result}`);
    return;
  }
  if (!["github", "verify"].includes(channel) || !version || !directory) {
    throw new Error("Usage: 发行渠道.mjs <github|verify> <version> <artifact-directory>");
  }
  releasePolicy(version, { allowLegacyAlpha: channel === "verify" || channel === "github" });
  if (channel === "verify") {
    const archive = readFileSync(path.join(directory, `${packageName}-${version}.tgz`));
    verifyReleaseArchive(archive, version);
    console.log(`Release archive version metadata verified: ${version}`);
    return;
  }
  const { filename, archive, sums } = readArtifact(version, directory);
  verifyReleaseArchive(archive, version);
  const files = new Map([[filename, archive], ["SHA256SUMS", sums]]);
  const headers = { Authorization: `Bearer ${process.env.GH_TOKEN}`, Accept: "application/vnd.github+json", "User-Agent": "twinny-release" };
  await reconcileRelease({ version, files, directory, command: run, getRelease: releaseReader(version, headers), upload: (id, name, bytes) => uploadAsset(id, name, bytes, process.env.GH_TOKEN), runId: process.env.GITHUB_RUN_ID });
  console.log(`GitHub release version and asset hashes verified: ${version}`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => { console.error(error); process.exitCode = 1; });
}
