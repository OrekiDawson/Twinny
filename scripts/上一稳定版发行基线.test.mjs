import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { 比较稳定版版本, 下载并校验稳定版产物, 读取最新稳定版, 校验稳定版本地归档, 要求稳定版升级基线 } from "./上一稳定版发行基线.mjs";

const 版本 = "1.2.3";
const 归档 = Buffer.from("historical stable release");
const 摘要 = createHash("sha256").update(归档).digest("hex");
const 发布 = {
  tag_name: `v${版本}`,
  draft: false,
  prerelease: false,
  assets: [
    { name: `codex-twinny-bridge-${版本}.tgz`, digest: `sha256:${摘要}`, browser_download_url: `https://github.com/OrekiDawson/Twinny/releases/download/v${版本}/codex-twinny-bridge-${版本}.tgz` },
    { name: "SHA256SUMS", browser_download_url: `https://github.com/OrekiDawson/Twinny/releases/download/v${版本}/SHA256SUMS` }
  ]
};

function 创建目录() {
  return mkdtempSync(path.join(os.tmpdir(), "twinny-release-baseline-test-"));
}

test("从 SemVer 标签索引选择最高稳定版并核验对应 Release", async () => {
  let 请求选项;
  let 请求次数 = 0;
  const 基线 = await 读取最新稳定版(async (网址, 选项) => {
    请求次数++;
    assert.equal(网址, "https://api.github.com/repos/OrekiDawson/Twinny/releases?per_page=100&page=1");
    请求选项 = 选项;
    return new Response(JSON.stringify([发布]));
  }, async () => [
    { tag: "v1.0.0", version: "1.0.0", kind: "stable" },
    { tag: `v${版本}`, version: 版本, kind: "stable" }
  ]);
  assert.equal(基线.版本, 版本);
  assert.ok(请求选项.signal instanceof AbortSignal);
  assert.equal(请求次数, 1);
  assert.equal(比较稳定版版本("1.2.4", 基线.版本), 1);
  assert.equal(比较稳定版版本(版本, 基线.版本), 0);
});

test("没有稳定版 SemVer 标签时返回空基线", async () => {
  assert.equal(await 读取最新稳定版(async () => { throw new Error("should not query without a stable tag"); }, async () => []), null);
});

test("SemVer 稳定标签对应的 GitHub 预发行不会成为稳定升级基线", async () => {
  const 读取标签 = async () => [{ tag: `v${版本}`, version: 版本, kind: "stable" }];
  assert.equal(await 读取最新稳定版(async () => new Response(JSON.stringify([{ ...发布, prerelease: true }])), 读取标签), null);
  assert.equal(await 读取最新稳定版(async () => new Response(JSON.stringify([{ ...发布, tag_name: "v1.2.3-rc.1", prerelease: true }])), 读取标签), null);
  assert.equal(await 读取最新稳定版(async () => new Response(JSON.stringify([])), 读取标签), null);
});

test("最高稳定 tag 没有已发布 Release 时回退到上一最高已发布稳定版", async () => {
  const 标签 = async () => [
    { tag: "2.0.0", version: "2.0.0", kind: "stable" },
    { tag: "v1.9.0", version: "1.9.0", kind: "stable" }
  ];
  const 基线 = await 读取最新稳定版(async (网址) => {
    assert.equal(网址, "https://api.github.com/repos/OrekiDawson/Twinny/releases?per_page=100&page=1");
    return new Response(JSON.stringify([{ ...发布, tag_name: "v1.9.0" }]));
  }, 标签);
  assert.equal(基线.版本, "1.9.0");
});

test("更高的 SemVer 稳定标签被 GitHub 标为预发行时仍选用较低正式版", async () => {
  const 标签 = async () => [
    { tag: "2.0.0", version: "2.0.0", kind: "stable" },
    { tag: "v1.9.0", version: "1.9.0", kind: "stable" }
  ];
  const 基线 = await 读取最新稳定版(async () => new Response(JSON.stringify([
    { ...发布, tag_name: "2.0.0", prerelease: true },
    { ...发布, tag_name: "v1.9.0" }
  ])), 标签);
  assert.equal(基线.版本, "1.9.0");
});

test("稳定版基线网络错误不会被当作未发布 tag 跳过", async () => {
  const 读取标签 = async () => [{ tag: `v${版本}`, version: 版本, kind: "stable" }];
  await assert.rejects(读取最新稳定版(async () => new Response("Unavailable", { status: 503 }), 读取标签), /发行列表失败：503/);
});

test("显式升级验收在没有已发布稳定版基线时失败", () => {
  assert.throws(() => 要求稳定版升级基线(null), /没有找到已发布稳定版基线/);
  assert.deepEqual(要求稳定版升级基线({ 版本 }), { 版本 });
});

test("稳定版归档与校验文件下载共用同一超时信号", async () => {
  const 目录 = 创建目录();
  const 下载信号 = [];
  try {
    const 结果 = await 下载并校验稳定版产物({ 发布, 版本 }, 目录, async (网址, 选项) => {
      下载信号.push(选项.signal);
      return new Response(网址.endsWith("SHA256SUMS") ? `${摘要}  codex-twinny-bridge-${版本}.tgz\n` : 归档);
    });
    assert.deepEqual(readFileSync(结果.归档路径), 归档);
    assert.equal(readFileSync(path.join(目录, "SHA256SUMS"), "utf8"), `${摘要}  codex-twinny-bridge-${版本}.tgz\n`);
    assert.equal(await 校验稳定版本地归档(版本, 目录), `codex-twinny-bridge-${版本}.tgz`);
    assert.equal(下载信号.length, 2);
    assert.strictEqual(下载信号[0], 下载信号[1]);
    await assert.rejects(下载并校验稳定版产物({ 发布, 版本 }, path.join(目录, "错误校验"), async (网址) =>
      new Response(网址.endsWith("SHA256SUMS") ? "错误摘要\n" : 归档)), /SHA-256 不匹配/);
    const API摘要不匹配 = { ...发布, assets: 发布.assets.map((资产) => ({ ...资产, digest: `sha256:${"0".repeat(64)}` })) };
    const 错误API目录 = path.join(目录, "错误API摘要");
    await assert.rejects(下载并校验稳定版产物({ 发布: API摘要不匹配, 版本 }, 错误API目录, async (网址) =>
      new Response(网址.endsWith("SHA256SUMS") ? `${摘要}  codex-twinny-bridge-${版本}.tgz\n` : 归档)), /API digest 不匹配/);
    assert.deepEqual(readdirSync(错误API目录), []);
    const 原有包路径 = path.join(目录, "已存在", `codex-twinny-bridge-${版本}.tgz`);
    const 原有包目录 = path.dirname(原有包路径);
    mkdirSync(原有包目录);
    writeFileSync(原有包路径, "用户已有文件");
    await assert.rejects(下载并校验稳定版产物({ 发布, 版本 }, 原有包目录, async (网址) =>
      new Response(网址.endsWith("SHA256SUMS") ? `${摘要}  codex-twinny-bridge-${版本}.tgz\n` : 归档)), /EEXIST/);
    assert.equal(readFileSync(原有包路径, "utf8"), "用户已有文件");
  } finally {
    rmSync(目录, { recursive: true, force: true });
  }
});

test("兼容历史仓库地址的稳定发行资产", async () => {
  const 目录 = 创建目录();
  const 旧发布 = { ...发布, assets: 发布.assets.map((资产) => ({ ...资产, browser_download_url: 资产.browser_download_url.replace("OrekiDawson/Twinny", "OrekiDawson/codex-twinny-bridge") })) };
  try {
    const 结果 = await 下载并校验稳定版产物({ 发布: 旧发布, 版本 }, 目录, async (网址) =>
      new Response(网址.endsWith("SHA256SUMS") ? `${摘要}  codex-twinny-bridge-${版本}.tgz\n` : 归档));
    assert.deepEqual(readFileSync(结果.归档路径), 归档);
  } finally {
    rmSync(目录, { recursive: true, force: true });
  }
});

test("兼容仅提供 GitHub API digest 的旧稳定版", async () => {
  const 目录 = 创建目录();
  try {
    const 旧发布 = {
      ...发布,
      assets: [{
        name: `codex-twinny-bridge-${版本}.tgz`,
        digest: `sha256:${摘要}`,
        browser_download_url: 发布.assets[0].browser_download_url
      }]
    };
    const 结果 = await 下载并校验稳定版产物({ 发布: 旧发布, 版本 }, 目录, async () => new Response(归档));
    assert.equal(readFileSync(结果.归档路径).length, 归档.length);
    assert.equal(结果.校验内容, `${摘要}  codex-twinny-bridge-${版本}.tgz\n`);
    const 无摘要旧发布 = { ...旧发布, assets: [{ ...旧发布.assets[0], digest: undefined }] };
    await assert.rejects(下载并校验稳定版产物({ 发布: 无摘要旧发布, 版本 }, path.join(目录, "无摘要"), async () => new Response(归档)), /缺少 SHA256SUMS 或 GitHub SHA-256 digest/);
  } finally {
    rmSync(目录, { recursive: true, force: true });
  }
});

test("拒绝超限归档及非 Twinny GitHub Release 地址", async () => {
  const 目录 = 创建目录();
  try {
    const 错误地址 = { ...发布, assets: 发布.assets.map((资产) => ({ ...资产, browser_download_url: "https://example.test/package.tgz" })) };
    await assert.rejects(下载并校验稳定版产物({ 发布: 错误地址, 版本 }, path.join(目录, "错误地址"), async () => {
      throw new Error("不能请求不受信任地址");
    }), /资产地址异常/);
    const 非可信跳转请求 = [];
    await assert.rejects(下载并校验稳定版产物({ 发布, 版本 }, path.join(目录, "恶意跳转"), async (网址, 选项) => {
      非可信跳转请求.push({ 网址, 选项 });
      if (网址.endsWith("SHA256SUMS")) return new Response(`${摘要}  codex-twinny-bridge-${版本}.tgz\n`);
      return new Response(null, { status: 302, headers: { location: "https://attacker.example/archive.tgz" } });
    }), /非受信任主机/);
    assert.ok(非可信跳转请求.every(({ 网址 }) => !网址.includes("attacker.example")));
    assert.ok(非可信跳转请求.every(({ 选项 }) => 选项.redirect === "manual"));

    const 可信跳转请求 = [];
    const 重定向结果 = await 下载并校验稳定版产物({ 发布, 版本 }, path.join(目录, "可信跳转"), async (网址, 选项) => {
      可信跳转请求.push({ 网址, 选项 });
      if (new URL(网址).hostname === "github.com") {
        const 文件名 = new URL(网址).pathname.endsWith("SHA256SUMS") ? "SHA256SUMS" : "archive.tgz";
        return new Response(null, { status: 302, headers: { location: `https://release-assets.githubusercontent.com/${版本}/${文件名}` } });
      }
      return new Response(网址.endsWith("SHA256SUMS") ? `${摘要}  codex-twinny-bridge-${版本}.tgz\n` : 归档);
    });
    assert.deepEqual(readFileSync(重定向结果.归档路径), 归档);
    assert.ok(可信跳转请求.some(({ 网址 }) => new URL(网址).hostname === "release-assets.githubusercontent.com"));

    const 超限头 = new Response(归档, { headers: { "content-length": String(128 * 1024 * 1024 + 1) } });
    await assert.rejects(下载并校验稳定版产物({ 发布, 版本 }, path.join(目录, "超限归档"), async (网址) =>
      网址.endsWith("SHA256SUMS") ? new Response(`${摘要}  codex-twinny-bridge-${版本}.tgz\n`) : 超限头), /超过大小限制/);
  } finally {
    rmSync(目录, { recursive: true, force: true });
  }
});
