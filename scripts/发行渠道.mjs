import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { execFileSync, spawnSync } from "node:child_process";
import path from "node:path";
import { pathToFileURL } from "node:url";

const packageName = "codex-twinny-bridge";
const repo = "OrekiDawson/Twinny";
const 发行页面最大字节 = 16 * 1024 * 1024;
const 发行分页请求预算 = 150;

class 发行页面超限错误 extends Error {}

function digest(buffer, algorithm, encoding = "hex") {
  return createHash(algorithm).update(buffer).digest(encoding);
}

export function releaseKind(version) {
  if (/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(version ?? "")) return "stable";
  if (/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)-alpha\.[1-9]\d*(?:\.[1-9]\d*)?$/.test(version ?? "")) return "alpha";
  if (/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)-rc\.[1-9]\d*$/.test(version ?? "")) return "rc";
  throw new Error("Invalid release version");
}

export function releasePolicy(version) {
  const kind = releaseKind(version);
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

export function compareVersions(a, b) {
  const parse = (value) => {
    const match = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/.exec(value);
    if (!match || match[4]?.split(".").some(x => /^\d+$/.test(x) && x.length > 1 && x[0] === "0")) throw new Error("Invalid remote version");
    return { core: match.slice(1, 4).map(BigInt), pre: match[4]?.split(".") };
  };
  const left = parse(a), right = parse(b);
  for (let i = 0; i < 3; i++) if (left.core[i] !== right.core[i]) return left.core[i] > right.core[i] ? 1 : -1;
  if (!left.pre || !right.pre) return left.pre === right.pre ? 0 : left.pre ? -1 : 1;
  for (let i = 0; i < Math.max(left.pre.length, right.pre.length); i++) {
    const x = left.pre[i], y = right.pre[i];
    if (x === undefined || y === undefined) return x === y ? 0 : x === undefined ? -1 : 1;
    if (x === y) continue;
    const xn = /^\d+$/.test(x), yn = /^\d+$/.test(y);
    if (xn && yn) return BigInt(x) > BigInt(y) ? 1 : -1;
    if (xn !== yn) return xn ? -1 : 1;
    return x > y ? 1 : -1;
  }
  return 0;
}

export function assertStableUpgrade(previous, candidate) {
  if (releaseKind(previous) !== "stable" || releaseKind(candidate) !== "stable") throw new Error("Upgrade requires stable versions");
  const before = previous.split(".").map(BigInt);
  const after = candidate.split(".").map(BigInt);
  const firstDifference = after.findIndex((value, index) => value !== before[index]);
  if (firstDifference < 0 || after[firstDifference] < before[firstDifference]) throw new Error("Candidate must be newer than the previous stable version");
}

export function 校验稳定版候选版本(候选版本) {
  if (releaseKind(候选版本) !== "stable") throw new Error("GitHub stable-upgrade verification requires a stable candidate version");
  return 候选版本;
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
  const response = await fetchImpl(url, {
    ...options,
    signal: options.signal ?? AbortSignal.timeout(30_000)
  });
  if (response.status === 404) return null;
  if (!response.ok) throw new Error(`Remote request failed: ${response.status} ${url}`);
  return response;
}

export function releaseReader(version, headers, fetchImpl = fetch) {
  const base = `https://api.github.com/repos/${repo}/releases`;
  let id;
  return async ({ pageBudget = 发行分页请求预算, releaseId } = {}) => {
    if (releaseId !== undefined) {
      if (!Number.isSafeInteger(releaseId) || releaseId <= 0) throw new Error("Invalid GitHub release ID");
      const response = await request(`${base}/${releaseId}`, { headers }, fetchImpl);
      if (!response) return null;
      const release = await response.json();
      if (release.id !== releaseId || release.tag_name !== version) throw new Error("GitHub release identity mismatch");
      id = releaseId;
      return release;
    }
    if (id === undefined) {
      const matches = [];
      if (!Number.isSafeInteger(pageBudget) || pageBudget < 1) throw new Error("Invalid GitHub release page budget");
      let hasNextPage = false;
      for (let page = 1; page <= pageBudget; page++) {
        const response = await request(`${base}?per_page=100&page=${page}`, { headers }, fetchImpl);
        if (!response) throw new Error("GitHub release list unavailable");
        const releases = await response.json();
        if (!Array.isArray(releases)) throw new Error("Invalid GitHub release list");
        matches.push(...releases.filter((release) => release.tag_name === version));
        const link = response.headers.get("link");
        hasNextPage = link === null
          ? releases.length === 100
          : link.split(/,\s*</).some((entry) => /;\s*rel="?next"?(?:\s*;|\s*$)/i.test(entry));
        if (!hasNextPage) break;
      }
      if (matches.length > 1) throw new Error("Duplicate GitHub release tag");
      if (hasNextPage) throw new Error("GitHub release history exceeds query budget");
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

export async function 校验发行候选顺序(候选版本, 令牌, 接口基址 = "https://api.github.com", 请求函数 = fetch, 读取标签 = 读取发行标签) {
  const 渠道 = releaseKind(候选版本);
  if (!令牌) throw new Error("GitHub token is required to verify release order");
  const 请求头 = { Authorization: `Bearer ${令牌}`, Accept: "application/vnd.github+json", "User-Agent": "twinny-release" };
  const 发布标签 = await 读取标签();
  if (!Array.isArray(发布标签)) throw new Error("Invalid GitHub release tag index");
  const 同渠道标签 = 发布标签.filter((记录) => 记录?.kind === 渠道 && typeof 记录.version === "string" && typeof 记录.tag === "string");
  if (!同渠道标签.length) return null;
  const 标签版本 = new Map(同渠道标签.map((记录) => [记录.tag, 记录]));
  const 最高记录 = await 扫描已发布发行记录(null, (最高, 发布) => {
    const 对应标签 = 标签版本.get(发布.tag_name);
    if (!对应标签) return 最高;
    if (对应标签.kind === "stable" && 发布.prerelease) return 最高;
    if (发布.prerelease !== (对应标签.kind !== "stable")) throw new Error("GitHub Release channel does not match its SemVer tag");
    return 对应标签.kind === 渠道 && (!最高 || compareVersions(对应标签.version, 最高.version) > 0) ? 对应标签 : 最高;
  }, 请求函数, 接口基址, 令牌);
  if (!最高记录) return null;
  if (compareVersions(候选版本, 最高记录.version) < 0) {
    throw new Error(`Refusing stale ${渠道} release ${候选版本}; newer ${渠道} release ${最高记录.version} already exists`);
  }
  return 最高记录.version;
}

export function checkRelease(release, version, files) {
  if (!Number.isSafeInteger(release.id) || release.id <= 0 || release.tag_name !== version || release.prerelease !== releasePolicy(version).prerelease || typeof release.draft !== "boolean") {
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

export async function 确保发行标签(版本, 提交哈希, 令牌, 接口基址 = "https://api.github.com", 请求函数 = fetch, 读取标签 = 读取发行标签) {
  releaseKind(版本);
  if (!/^[0-9a-f]{40}$/i.test(提交哈希)) throw new Error("Release commit SHA must be a full Git SHA");
  if (!令牌) throw new Error("GitHub token is required to create a release tag");
  const 请求头 = { Authorization: `Bearer ${令牌}`, Accept: "application/vnd.github+json", "User-Agent": "twinny-release" };
  await 校验发行候选顺序(版本, 令牌, 接口基址, 请求函数, 读取标签);
  const legacy = await 请求函数(`${接口基址}/repos/${repo}/git/ref/tags/${encodeURIComponent(`v${版本}`)}`, { headers: 请求头 });
  if (legacy.status === 200) throw new Error(`Historical v-prefixed tag v${版本} exists; refusing to create an alias`);
  if (legacy.status !== 404) throw new Error(`Historical tag lookup failed: ${legacy.status}`);
  const create = await 请求函数(`${接口基址}/repos/${repo}/git/refs`, {
    method: "POST",
    headers: { ...请求头, "Content-Type": "application/json" },
    body: JSON.stringify({ ref: `refs/tags/${版本}`, sha: 提交哈希 })
  });
  if (create.ok) return "created";
  if (create.status !== 422) throw new Error(`Release tag creation failed: ${create.status}`);
  const current = await 请求函数(`${接口基址}/repos/${repo}/git/ref/tags/${encodeURIComponent(版本)}`, { headers: 请求头 });
  if (!current.ok) throw new Error(`Existing release tag lookup failed: ${current.status}`);
  const 标签引用 = await current.json();
  if (标签引用.object?.type !== "commit" || 标签引用.object.sha !== 提交哈希) {
    throw new Error("Existing release tag does not point directly to the expected commit");
  }
  return "verified";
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

export async function createDraftRelease(version, token, expectedCommitSha, fetchImpl = fetch, base = "https://api.github.com", runId = process.env.GITHUB_RUN_ID) {
  if (!/^[1-9]\d*$/.test(runId ?? "")) throw new Error("A GitHub Actions run ID is required to create a draft");
  const { kind } = releasePolicy(version);
  if (!token) throw new Error("GitHub token is required to create a draft release");
  if (!/^[0-9a-f]{40}$/i.test(expectedCommitSha ?? "")) throw new Error("Release commit SHA must be a full Git SHA");
  const headers = { Authorization: `Bearer ${token}`, Accept: "application/vnd.github+json", "User-Agent": "twinny-release" };
  const tagResponse = await request(`${base}/repos/${repo}/git/ref/tags/${encodeURIComponent(version)}`, { headers }, fetchImpl);
  if (!tagResponse) throw new Error("GitHub release tag is missing; refusing to create a draft");
  const tag = await tagResponse.json();
  if (tag.ref !== `refs/tags/${version}` || tag.object?.type !== "commit" || tag.object.sha !== expectedCommitSha) {
    throw new Error("GitHub release tag does not point directly to the expected commit");
  }
  const label = kind === "rc" ? "RC" : "Alpha";
  const response = await fetchImpl(`${base}/repos/${repo}/releases`, {
    method: "POST",
    headers: { ...headers, "Content-Type": "application/json" },
    signal: AbortSignal.timeout(30_000),
    body: JSON.stringify({
      tag_name: version,
      name: kind === "stable" ? `稳定版 ${version}` : `${label} ${version}`,
      body: `${kind === "stable" ? "稳定版发行。" : `自动构建的 ${label} 预发行版本。`}\n\n<!-- twinny-release-run:${runId} -->`,
      draft: true,
      prerelease: kind !== "stable",
      make_latest: kind === "stable" ? "true" : "false"
    })
  });
  if (!response.ok) throw new Error(`GitHub release creation failed: ${response.status}`);
  const release = await response.json();
  if (!Number.isSafeInteger(release.id) || release.id <= 0 || release.tag_name !== version || !release.draft || release.prerelease !== (kind !== "stable")) {
    throw new Error("GitHub created a draft with unexpected release metadata");
  }
  return release;
}

async function 等待新建发行可见性(发行编号, 读取发行, 等待 = (毫秒) => new Promise((resolve) => setTimeout(resolve, 毫秒))) {
  let 最后一次可重试读取错误;
  for (let 尝试次数 = 0; 尝试次数 < 5; 尝试次数++) {
    await 等待(250 * 2 ** 尝试次数);
    try {
      const 发行记录 = await 读取发行({ releaseId: 发行编号 });
      if (发行记录) return 发行记录;
    } catch (错误) {
      if (错误?.name !== "TimeoutError" && 错误?.name !== "AbortError") throw 错误;
      最后一次可重试读取错误 = 错误;
    }
  }
  if (最后一次可重试读取错误) throw 最后一次可重试读取错误;
  return null;
}

export async function reconcileRelease({ version, files, directory, getRelease, createDraft, command, upload, waitForRelease, verifyOrder, runId = process.env.GITHUB_RUN_ID }) {
  const { kind } = releasePolicy(version);
  if (!/^[1-9]\d*$/.test(runId ?? "")) throw new Error("A GitHub Actions run ID is required to reconcile a release");
  const runMarker = `<!-- twinny-release-run:${runId} -->`;
  let release = await getRelease();
  if (!release) {
    if (typeof verifyOrder !== "function") throw new Error("GitHub release order verifier is required");
    await verifyOrder(version);
    if (typeof createDraft !== "function") throw new Error("GitHub draft release creator is required");
    const created = await createDraft(version, kind);
    if (!Number.isSafeInteger(created?.id) || created.id <= 0) throw new Error("GitHub draft creation returned an invalid ID");
    release = await 等待新建发行可见性(created.id, getRelease, waitForRelease);
    if (!release || release.id !== created.id || !release.draft) throw new Error("GitHub draft missing or identity changed after creation");
  }
  const releaseId = release.id;
  function validateStarters(current) {
    if (!current || current.id !== releaseId) throw new Error("GitHub release ID mismatch");
    if (current.draft && (typeof current.body !== "string" || !current.body.split(/\r?\n/).includes(runMarker))) {
      throw new Error("GitHub draft belongs to another workflow run; refusing to change it");
    }
    checkRelease({ ...current, assets: current.assets.filter((asset) => asset.state !== "starter") }, version, files);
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
  if (!release.draft) {
    if (checkRelease(release, version, files).length) throw new Error("Published GitHub release is missing assets");
    return;
  }
  if (typeof verifyOrder !== "function") throw new Error("GitHub release order verifier is required");
  for (const [name, bytes] of files) {
    const current = await getRelease();
    if (!current?.draft) throw new Error("GitHub draft state changed; refusing to upload");
    if (validateStarters(current).length) throw new Error("GitHub starter assets require manual inspection; see docs/发行恢复.md");
    if (!checkRelease(current, version, files).includes(name)) continue;
    await verifyOrder(version);
    const 上传前 = await getRelease();
    if (!上传前?.draft) throw new Error("GitHub draft state changed; refusing to upload");
    if (validateStarters(上传前).length) throw new Error("GitHub starter assets require manual inspection; see docs/发行恢复.md");
    if (checkRelease(上传前, version, files).includes(name)) await upload(releaseId, name, bytes);
  }
  const checked = await getRelease();
  if (!checked?.draft) throw new Error("GitHub draft state changed; refusing to publish");
  if (validateStarters(checked).length || checkRelease(checked, version, files).length) throw new Error("GitHub release assets missing");
  await verifyOrder(version);
  const 发布前 = await getRelease();
  if (!发布前?.draft) throw new Error("GitHub draft state changed; refusing to publish");
  if (validateStarters(发布前).length || checkRelease(发布前, version, files).length) throw new Error("GitHub release assets missing");
  const 是否设为最新版 = kind === "stable" ? "true" : "false";
  command("gh", ["api", "--method", "PATCH", `repos/${repo}/releases/${releaseId}`, "-F", "draft=false", "-f", `make_latest=${是否设为最新版}`]);
  const published = await getRelease();
  if (!published || published.id !== releaseId || published.draft || checkRelease(published, version, files).length) throw new Error("GitHub release publication verification failed");
}

export function 选择发行提交哈希(工作流提交哈希, 显式提交哈希) {
  const 提交哈希 = 工作流提交哈希 || 显式提交哈希;
  if (!提交哈希) throw new Error("GitHub release requires GITHUB_SHA in Actions or an explicit commit SHA");
  return 提交哈希;
}

async function main() {
  const [渠道, 版本, 渠道参数, 显式提交哈希] = process.argv.slice(2);
  if (渠道 === "tag" && 版本 && 渠道参数) {
    const 提交哈希 = 渠道参数;
    console.log(await 确保发行标签(版本, 提交哈希, process.env.GH_TOKEN));
    return;
  }
  if (渠道 !== "github" || !渠道参数) {
    throw new Error("Usage: 发行渠道.mjs <tag <version> <commit-sha>|github <version> <artifact-directory> <commit-sha>>");
  }
  const 产物目录 = 渠道参数;
  const { filename, archive, sums } = readArtifact(版本, 产物目录);
  const files = new Map([[filename, archive], ["SHA256SUMS", sums]]);
  const headers = { Authorization: `Bearer ${process.env.GH_TOKEN}`, Accept: "application/vnd.github+json", "User-Agent": "twinny-release" };
  await reconcileRelease({ version: 版本, files, directory: 产物目录, createDraft: (候选版本) => createDraftRelease(候选版本, process.env.GH_TOKEN, 选择发行提交哈希(process.env.GITHUB_SHA, 显式提交哈希)), command: run, getRelease: releaseReader(版本, headers), verifyOrder: (候选版本) => 校验发行候选顺序(候选版本, process.env.GH_TOKEN), upload: (id, name, bytes) => uploadAsset(id, name, bytes, process.env.GH_TOKEN) });
  console.log(`GitHub release version and asset hashes verified: ${版本}`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => { console.error(error); process.exitCode = 1; });
}
