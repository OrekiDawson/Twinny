import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { 比较稳定版版本, 下载并校验稳定版产物, 读取最新稳定版, 校验稳定版本地归档 } from "./上一稳定版发行基线.mjs";

const 版本 = "1.2.3";
const 归档 = Buffer.from("historical stable release");
const 摘要 = createHash("sha256").update(归档).digest("hex");
const 发布 = {
  tag_name: `v${版本}`,
  draft: false,
  prerelease: false,
  assets: [
    { name: `codex-twinny-bridge-${版本}.tgz`, digest: `sha256:${摘要}`, browser_download_url: `https://github.com/OrekiDawson/codex-twinny-bridge/releases/download/v${版本}/codex-twinny-bridge-${版本}.tgz` },
    { name: "SHA256SUMS", browser_download_url: `https://github.com/OrekiDawson/codex-twinny-bridge/releases/download/v${版本}/SHA256SUMS` }
  ]
};

function 创建目录() {
  return mkdtempSync(path.join(os.tmpdir(), "twinny-release-baseline-test-"));
}

test("从发行历史按 SemVer 选择最高稳定版并兼容历史 v 标签", async () => {
  let 请求选项;
  const 候选发布 = [
    发布,
    { tag_name: "1.6.0", draft: false, prerelease: false, assets: [] },
    { tag_name: "1.8.0", draft: true, prerelease: false, assets: [] },
    { tag_name: "2.0.0-rc.1", draft: false, prerelease: true, assets: [] }
  ];
  const 基线 = await 读取最新稳定版(async (网址, 选项) => {
    assert.equal(网址, "https://api.github.com/repos/OrekiDawson/codex-twinny-bridge/releases?per_page=100&page=1");
    请求选项 = 选项;
    return new Response(JSON.stringify(候选发布));
  });
  assert.equal(基线.版本, "1.6.0");
  assert.ok(请求选项.signal instanceof AbortSignal);
  assert.equal(比较稳定版版本("1.6.1", 基线.版本), 1);
  assert.equal(比较稳定版版本("1.6.0", 基线.版本), 0);
});

test("稳定版历史分页时继续比较后续发行", async () => {
  const 请求地址 = [];
  const 第一页 = Array.from({ length: 100 }, () => 发布);
  const 基线 = await 读取最新稳定版(async (网址) => {
    请求地址.push(网址);
    return new Response(JSON.stringify(网址.endsWith("page=1") ? 第一页 : [{ ...发布, tag_name: "1.7.0" }]), {
      headers: 网址.endsWith("page=1") ? { link: '<https://api.github.com/repos/OrekiDawson/codex-twinny-bridge/releases?per_page=100&page=2>; rel="next"' } : {}
    });
  });
  assert.equal(基线.版本, "1.7.0");
  assert.equal(请求地址.length, 2);
});

test("正好 2000 个稳定版且最后一页无下一页时正常返回", async () => {
  let 请求次数 = 0;
  const 一页 = Array.from({ length: 100 }, () => 发布);
  const 基线 = await 读取最新稳定版(async () => {
    请求次数++;
    const 页头 = 请求次数 < 20 ? { link: '<https://api.github.com/repos/OrekiDawson/codex-twinny-bridge/releases?per_page=100&page=2>; rel="next"' } : {};
    return new Response(JSON.stringify(一页), { headers: 页头 });
  });
  assert.equal(基线.版本, 版本);
  assert.equal(请求次数, 20);
});

test("没有历史正式版时返回空基线", async () => {
  assert.equal(await 读取最新稳定版(async () => new Response(JSON.stringify([{ ...发布, prerelease: true }]))), null);
});

test("稳定版基线 CLI 拒绝覆盖已存在的输出清单", () => {
  const 目录 = 创建目录();
  const 清单路径 = path.join(目录, "baseline.json");
  writeFileSync(清单路径, "{\"version\":null}\n");
  try {
    const 脚本路径 = fileURLToPath(new URL("./上一稳定版发行基线.mjs", import.meta.url));
    const 结果 = spawnSync(process.execPath, [脚本路径, 目录], { encoding: "utf8", windowsHide: true });
    assert.notEqual(结果.status, 0);
    assert.match(结果.stderr, /output directory must be empty/);
    assert.equal(readFileSync(清单路径, "utf8"), "{\"version\":null}\n");
  } finally {
    rmSync(目录, { recursive: true, force: true });
  }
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
    const 超限头 = new Response(归档, { headers: { "content-length": String(128 * 1024 * 1024 + 1) } });
    await assert.rejects(下载并校验稳定版产物({ 发布, 版本 }, path.join(目录, "超限归档"), async (网址) =>
      网址.endsWith("SHA256SUMS") ? new Response(`${摘要}  codex-twinny-bridge-${版本}.tgz\n`) : 超限头), /超过大小限制/);
  } finally {
    rmSync(目录, { recursive: true, force: true });
  }
});
