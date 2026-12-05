import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { createServer } from "node:http";
import { once } from "node:events";
import test from "node:test";
import { assertStableUpgrade, checkRelease, compareVersions, createDraftRelease, 选择发行提交哈希, 确保发行标签, readArtifact, reconcileRelease as 对齐发行, releasePolicy, releaseReader, uploadAsset, 校验发行候选顺序, 校验稳定版候选版本 } from "./发行渠道.mjs";

process.env.GITHUB_RUN_ID = "123";
const 带默认顺序校验的发行对齐 = (参数) => 对齐发行({ verifyOrder: async () => {}, ...参数 });
const version = "0.1.3-alpha.123.1";
const bytes = Buffer.from("release archive");
const sums = Buffer.from("checksums");
const hash = (value, algorithm, encoding = "hex") => createHash(algorithm).update(value).digest(encoding);
const releaseWorkflow = readFileSync(new URL("../.github/workflows/release.yml", import.meta.url), "utf8");
const ciWorkflow = readFileSync(new URL("../.github/workflows/ci.yml", import.meta.url), "utf8");
const buildAction = readFileSync(new URL("../.github/actions/build-release/action.yml", import.meta.url), "utf8");
const offlineVerifier = readFileSync(new URL("./verify-offline-package.mjs", import.meta.url), "utf8");
const packageBuilder = readFileSync(new URL("./pack-release.mjs", import.meta.url), "utf8");
const releasePublisher = readFileSync(new URL("./发行渠道.mjs", import.meta.url), "utf8");
const manifest = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));

test("GitHub Releases 不依赖 npm 发布", () => {
  assert.match(releaseWorkflow, /github\.repository_id == '1475715305' && github\.ref == 'refs\/heads\/main'/);
  assert.match(releaseWorkflow, /^\s+github:\s*$/m);
  assert.match(releaseWorkflow, /^\s+needs:\s*\[build, tag\]\s*$/m);
  assert.match(releasePublisher, /校验发行候选顺序\(版本, 令牌, 接口基址, 请求函数, 读取标签\)/);
  assert.match(releaseWorkflow, /queue: max/);
  assert.match(releaseWorkflow, /options:\s*\[alpha, rc, stable\]/);
  assert.match(releaseWorkflow, /scripts\/上一稳定版发行基线\.test\.mjs/);
  assert.match(releaseWorkflow, /name: 稳定版完整启动和升级验收门禁[\s\S]*?exit 1[\s\S]*?name: 保存已验收发行包/);
  assert.doesNotMatch(releaseWorkflow, /stable-upgrade-baseline|--upgrade-from-github-stable/);
  assert.doesNotMatch(releaseWorkflow, /^\s+npm:\s*$/m);
  assert.doesNotMatch(releaseWorkflow, /npm publish|registry-url:\s*https:\/\/registry\.npmjs\.org|id-token:\s*write|发行渠道\.mjs npm/);
  assert.doesNotMatch(ciWorkflow, /npm publish|registry-url:\s*https:\/\/registry\.npmjs\.org|id-token:\s*write|发行渠道\.mjs npm/);
  assert.match(ciWorkflow, /docker:\/\/rhysd\/actionlint@sha256:[a-f0-9]{64}/);
  assert.match(ciWorkflow, /persist-credentials:\s*false/);
  assert.doesNotMatch(offlineVerifier, /npm view|npm publish/);
  assert.match(offlineVerifier, /npm_config_registry:\s*"https:\/\/registry\.npmjs\.org\//);
  assert.match(offlineVerifier, /\["--upgrade-from-github-stable", "--upgrade-from-latest"\]/);
  assert.match(offlineVerifier, /path\.join\(上一发行目录, 下载结果\.文件名\)/);
  assert.doesNotMatch(offlineVerifier, /校验稳定版本地归档/);
  assert.match(offlineVerifier, /上一版本缓存/);
  assert.doesNotMatch(packageBuilder, /prepack|prepublishOnly/);
  assert.match(ciWorkflow, /uses: \.\/\.github\/actions\/build-release/);
  assert.match(releaseWorkflow, /uses: \.\/\.github\/actions\/build-release/);
  assert.match(buildAction, /sha256sum/);
  assert.match(ciWorkflow, /retention-days: 7/);
  assert.equal(manifest.publishConfig, undefined);
  assert.equal(manifest.scripts.prepack, undefined);
  assert.equal(manifest.scripts.prepublishOnly, undefined);
  assert.equal(manifest.scripts["release:dry-run"], undefined);
});

test("新发行标签不带 v 且历史标签保持不可变", async () => {
  const sha = "a".repeat(40);
  const 请求记录 = [];
  const 标签创建结果 = await 确保发行标签(version, sha, "fake-token", "https://api.example.test", async (请求地址, 请求选项) => {
    请求记录.push({ 请求地址, 请求选项 });
    if (请求地址.endsWith(`/git/ref/tags/v${version}`)) return new Response(null, { status: 404 });
    assert.equal(请求地址, "https://api.example.test/repos/OrekiDawson/Twinny/git/refs");
    assert.deepEqual(JSON.parse(请求选项.body), { ref: `refs/tags/${version}`, sha });
    return new Response(null, { status: 201 });
  }, async () => []);
  assert.equal(标签创建结果, "created");
  await assert.rejects(确保发行标签(version, sha, "fake-token", "https://api.example.test", async (请求地址) => {
    return new Response("{}", { status: 200 });
  }, async () => []), /Historical v-prefixed tag/);
  assert.equal(请求记录.length, 2);
});

test("release ordering rejects an older run after a newer same-channel release", async () => {
  let 请求次数 = 0;
  const 最新版本 = "0.1.3-alpha.1230002";
  const 结果 = await 校验发行候选顺序("0.1.3-alpha.1230003", "fake-token", "https://api.example.test", async (网址) => {
    assert.equal(网址, "https://api.example.test/repos/OrekiDawson/Twinny/releases?per_page=100&page=1");
    请求次数++;
    return new Response(JSON.stringify([{ tag_name: 最新版本, draft: false, prerelease: true }]));
  }, async () => [{ tag: 最新版本, version: 最新版本, kind: "alpha" }]);
  assert.equal(结果, 最新版本);
  assert.equal(请求次数, 1);
  await assert.rejects(
    校验发行候选顺序("0.1.3-alpha.1230001", "fake-token", "https://api.example.test", async () =>
      new Response(JSON.stringify([{ tag_name: 最新版本, draft: false, prerelease: true }])),
    async () => [{ tag: 最新版本, version: 最新版本, kind: "alpha" }]),
    /Refusing stale alpha release/
  );
});

test("发行列表拒绝字段缺失或格式错误的 GitHub 记录", async () => {
  for (const 记录 of [
    { tag_name: version, prerelease: true },
    { tag_name: version, draft: false },
    { tag_name: version, draft: "false", prerelease: true },
    { draft: false, prerelease: true }
  ]) {
    await assert.rejects(
      校验发行候选顺序("0.1.3-alpha.124", "fake-token", "https://api.example.test", async () => new Response(JSON.stringify([记录])), async () => [
        { tag: version, version, kind: "alpha" }
      ]),
      /发行记录元数据无效/
    );
  }
});

test("发行列表页面大小受限", async () => {
  await assert.rejects(
    校验发行候选顺序("0.1.3-alpha.124", "fake-token", "https://api.example.test", async () => new Response("[]", {
      headers: { "content-length": String(16 * 1024 * 1024 + 1) }
    }), async () => [{ tag: version, version, kind: "alpha" }]),
    /发行列表页面超过大小限制/
  );
});

test("发行列表页面超限后减小分页并从头重扫", async () => {
  const 请求地址列表 = [];
  const 最新记录 = { tag_name: version, draft: false, prerelease: true };
  const 最高版本 = await 校验发行候选顺序("0.1.3-alpha.124", "fake-token", "https://api.example.test", async (网址) => {
    请求地址列表.push(网址);
    if (网址.includes("per_page=100")) {
      return new Response("[]", { headers: { "content-length": String(16 * 1024 * 1024 + 1) } });
    }
    return new Response(JSON.stringify([最新记录]));
  }, async () => [{ tag: version, version, kind: "alpha" }]);
  assert.equal(最高版本, version);
  assert.deepEqual(请求地址列表, [
    "https://api.example.test/repos/OrekiDawson/Twinny/releases?per_page=100&page=1",
    "https://api.example.test/repos/OrekiDawson/Twinny/releases?per_page=50&page=1"
  ]);
});

test("发行列表缩页后能完整扫描到第 101 页", async () => {
  const 最新版本 = "0.1.3-alpha.125";
  const 记录总数 = 5100;
  let 请求次数 = 0;
  const 最高版本 = await 校验发行候选顺序("0.1.3-alpha.126", "fake-token", "https://api.example.test", async (网址) => {
    请求次数++;
    const 请求网址 = new URL(网址);
    const 每页数量 = Number(请求网址.searchParams.get("per_page"));
    const 页码 = Number(请求网址.searchParams.get("page"));
    if (每页数量 === 100) {
      return new Response("[]", { headers: { "content-length": String(16 * 1024 * 1024 + 1) } });
    }
    const 起点 = (页码 - 1) * 每页数量;
    const 页面记录 = Array.from({ length: Math.min(每页数量, 记录总数 - 起点) }, (_, 页内索引) => ({
      tag_name: 起点 + 页内索引 === 5000 ? 最新版本 : "unrelated",
      draft: 起点 + 页内索引 !== 5000,
      prerelease: true
    }));
    const headers = 页码 < 103
      ? { link: `<https://api.example.test/repos/OrekiDawson/Twinny/releases?per_page=50&page=${页码 + 1}>; rel="next"` }
      : {};
    return new Response(JSON.stringify(页面记录), { headers });
  }, async () => [{ tag: 最新版本, version: 最新版本, kind: "alpha" }]);
  assert.equal(最高版本, 最新版本);
  assert.equal(请求次数, 104);
});

test("发行历史扫描严格遵守分页请求预算", async () => {
  let 请求次数 = 0;
  const 页面记录 = Array.from({ length: 100 }, () => ({ tag_name: "unrelated", draft: true, prerelease: false }));
  await assert.rejects(
    校验发行候选顺序("0.1.3-alpha.124", "fake-token", "https://api.example.test", async (网址) => {
      请求次数++;
      const 请求网址 = new URL(网址);
      const 每页数量 = Number(请求网址.searchParams.get("per_page"));
      const 页码 = Number(请求网址.searchParams.get("page"));
      if (每页数量 === 100 && 页码 === 100) {
        return new Response("[]", { headers: { "content-length": String(16 * 1024 * 1024 + 1) } });
      }
      const 下一页链接 = `https://api.example.test/repos/OrekiDawson/Twinny/releases?per_page=${每页数量}&page=${页码 + 1}`;
      return new Response(JSON.stringify(页面记录.slice(0, 每页数量)), {
        headers: { link: `<${下一页链接}>; rel="next"` }
      });
    }, async () => [{ tag: version, version, kind: "alpha" }]),
    /查询预算/
  );
  assert.equal(请求次数, 150);
});

test("分页元数据允许恰好耗尽预算的完整末页正常结束", async () => {
  const 最新版本 = "0.1.3-alpha.127";
  let 请求次数 = 0;
  const 最高版本 = await 校验发行候选顺序("0.1.3-alpha.128", "fake-token", "https://api.example.test", async (网址) => {
    请求次数++;
    const 请求网址 = new URL(网址);
    const 每页数量 = Number(请求网址.searchParams.get("per_page"));
    const 页码 = Number(请求网址.searchParams.get("page"));
    if (每页数量 === 100) {
      return new Response("[]", { headers: { "content-length": String(16 * 1024 * 1024 + 1) } });
    }
    const 最后一页 = 页码 === 149;
    const 页面记录 = Array.from({ length: 每页数量 }, (_, 页内索引) => {
      const 是最高记录 = 最后一页 && 页内索引 === 每页数量 - 1;
      return {
        tag_name: 是最高记录 ? 最新版本 : "unrelated",
        draft: !是最高记录,
        prerelease: true
      };
    });
    const headers = 最后一页
      ? {}
      : { link: `<https://api.example.test/repos/OrekiDawson/Twinny/releases?per_page=50&page=${页码 + 1}>; rel="next"` };
    return new Response(JSON.stringify(页面记录), { headers });
  }, async () => [{ tag: 最新版本, version: 最新版本, kind: "alpha" }]);
  assert.equal(最高版本, 最新版本);
  assert.equal(请求次数, 150);
});

test("release ordering uses the highest SemVer tag regardless of release API order", async () => {
  const 高版本 = "0.1.3-alpha.1230004";
  await assert.rejects(
    校验发行候选顺序("0.1.3-alpha.1230003", "fake-token", "https://api.example.test", async () =>
      new Response(JSON.stringify([{ tag_name: 高版本, draft: false, prerelease: true }])),
    async () => [
      { tag: "0.1.3-alpha.1230002", version: "0.1.3-alpha.1230002", kind: "alpha" },
      { tag: 高版本, version: 高版本, kind: "alpha" }
    ]),
    /Refusing stale alpha release/
  );
});

test("a first RC release is not blocked by a long Alpha-only history", async () => {
  const alphaHistory = Array.from({ length: 2500 }, (_, index) => ({
    tag: `0.1.3-alpha.${index + 1}`,
    version: `0.1.3-alpha.${index + 1}`,
    kind: "alpha"
  }));
  const result = await 校验发行候选顺序("0.1.3-rc.1230001", "fake-token", "https://api.example.test", async () => {
    throw new Error("A first RC should not query an RC release record");
  }, async () => alphaHistory);
  assert.equal(result, null);
});

test("an unpublished higher tag does not block a newer run than the highest published same-channel release", async () => {
  const 第二版 = "0.1.3-rc.2";
  const 未发布第四版 = "0.1.3-rc.4";
  const 结果 = await 校验发行候选顺序("0.1.3-rc.3", "fake-token", "https://api.example.test", async () =>
    new Response(JSON.stringify([{ tag_name: 第二版, draft: false, prerelease: true }])),
  async () => [
    { tag: 未发布第四版, version: 未发布第四版, kind: "rc" },
    { tag: "0.1.3-rc.3", version: "0.1.3-rc.3", kind: "rc" },
    { tag: 第二版, version: 第二版, kind: "rc" }
  ]);
  assert.equal(结果, 第二版);
});

test("stable, alpha and RC releases use distinct channels", () => {
  assert.deepEqual(releasePolicy("1.2.3"), { kind: "stable", prerelease: false });
  assert.deepEqual(releasePolicy(version), { kind: "alpha", prerelease: true });
  assert.deepEqual(releasePolicy("1.0.0-alpha.123"), { kind: "alpha", prerelease: true });
  assert.deepEqual(releasePolicy("1.0.0-rc.123"), { kind: "rc", prerelease: true });
  for (const invalid of ["1.2.3-beta.1", "01.2.3", "1.2.3+test", "1.2.3-alpha.1.0"]) {
    assert.throws(() => releasePolicy(invalid), /Invalid/);
  }
});

test("stable upgrade requires a strictly newer stable version", () => {
  assert.doesNotThrow(() => assertStableUpgrade("1.9.99", "2.0.0"));
  assert.doesNotThrow(() => assertStableUpgrade("1.2.3", "1.2.4"));
  assert.throws(() => assertStableUpgrade("1.2.3", "1.2.3"), /newer/);
  assert.throws(() => assertStableUpgrade("1.9.9", "1.2.99"), /newer/);
  assert.throws(() => assertStableUpgrade("1.2.3", "1.2.4-alpha.1.1"), /stable/);
});

test("稳定版升级验收即使没有历史基线也拒绝预发行候选", () => {
  assert.equal(校验稳定版候选版本("1.2.3"), "1.2.3");
  assert.throws(() => 校验稳定版候选版本("1.2.3-alpha.1"), /stable candidate version/);
  assert.throws(() => 校验稳定版候选版本("1.2.3-rc.1"), /stable candidate version/);
});

test("local artifact verification rejects tampering and invalid versions", () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), "twinny-release-test-"));
  try {
    const name = `codex-twinny-bridge-${version}.tgz`;
    writeFileSync(path.join(dir, name), bytes);
    writeFileSync(path.join(dir, "SHA256SUMS"), `${hash(bytes, "sha256")}  ${name}\n`);
    assert.deepEqual(readArtifact(version, dir).archive, bytes);
    writeFileSync(path.join(dir, name), "tampered");
    assert.throws(() => readArtifact(version, dir), /SHA256SUMS/);
    assert.throws(() => readArtifact("../bad", dir), /Invalid/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("GitHub retry only fills missing assets and rejects conflicting content", () => {
  const files = new Map([["package.tgz", bytes], ["SHA256SUMS", sums]]);
  const release = { id: 42, tag_name: `${version}`, prerelease: true, draft: false, assets: [
    { name: "package.tgz", state: "uploaded", digest: `sha256:${hash(bytes, "sha256")}` }
  ] };
  assert.deepEqual(checkRelease(release, version, files), ["SHA256SUMS"]);
  assert.deepEqual(checkRelease({ ...release, assets: [...release.assets, { name: "SHA256SUMS", state: "uploaded", digest: `sha256:${hash(sums, "sha256")}` }] }, version, files), []);
  assert.throws(() => checkRelease({ ...release, assets: [{ ...release.assets[0], digest: "sha256:wrong" }] }, version, files), /hash/);
  assert.throws(() => checkRelease({ ...release, assets: [...release.assets, release.assets[0]] }, version, files), /Duplicate/);
  assert.deepEqual(checkRelease({ ...release, draft: true }, version, files), ["SHA256SUMS"]);
  assert.deepEqual(checkRelease({ ...release, tag_name: "1.2.3", prerelease: false }, "1.2.3", files), ["SHA256SUMS"]);
  assert.throws(() => checkRelease({ ...release, tag_name: "1.2.3" }, "1.2.3", files), /identity/);
  assert.throws(() => checkRelease({ ...release, tag_name: "1.2.3", prerelease: false, assets: [{ ...release.assets[0], digest: "sha256:wrong" }] }, "1.2.3", files), /hash/);
});

test("GitHub release stays draft until uploaded assets match", async () => {
  const files = new Map([["package.tgz", bytes], ["SHA256SUMS", sums]]);
  let state = null;
  const commands = [];
  const command = (_cmd, args) => {
    if (args[1] === "create") {
      commands.push("create");
      assert.ok(args.includes("--draft"));
      state = { id: 42, tag_name: `${version}`, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] };
    } else if (args.includes("PATCH")) {
      commands.push("edit");
      assert.match(args[3], /releases\/42$/);
      assert.ok(args.includes("-F") && args.includes("draft=false"));
      assert.ok(args.includes("-f") && args.includes("make_latest=false"));
      assert.deepEqual(checkRelease(state, version, files), []);
      state.draft = false;
    }
  };
  const upload = async (id, name, content) => {
    commands.push("upload");
    assert.equal(id, 42);
    assert.equal(state.draft, true);
    state.assets.push({ name, state: "uploaded", digest: `sha256:${hash(content, "sha256")}` });
  };
  await 带默认顺序校验的发行对齐({ version, files, directory: "artifacts", getRelease: async () => state, createDraft: async () => { command("gh", ["release", "create", version, "--draft", "--prerelease"]); return { id: 42 }; }, command, upload });
  assert.deepEqual(commands, ["create", "upload", "upload", "edit"]);
  state = { id: 42, tag_name: `${version}`, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [{ name: "package.tgz", state: "uploaded", digest: "sha256:wrong" }] };
  commands.length = 0;
  await assert.rejects(带默认顺序校验的发行对齐({ version, files, directory: "artifacts", getRelease: async () => state, command, upload }), /hash/);
  assert.equal(state.draft, true);
  assert.deepEqual(commands, []);
});

test("发布稳定版时显式设为 Latest", async () => {
  const stable = "1.2.3";
  const state = { id: 43, tag_name: stable, prerelease: false, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] };
  let patchArgs;
  await 带默认顺序校验的发行对齐({
    version: stable,
    files: new Map(),
    directory: "artifacts",
    getRelease: async () => state,
    command: (_command, args) => { patchArgs = args; state.draft = false; },
    upload: async () => {}
  });
  assert.ok(patchArgs.includes("make_latest=true"));
  assert.equal(state.draft, false);
});

test("发行提交校验优先使用 Actions SHA，并支持独立 CLI 参数", () => {
  const actionsSha = "a".repeat(40);
  const explicitSha = "b".repeat(40);
  assert.equal(选择发行提交哈希(actionsSha, explicitSha), actionsSha);
  assert.equal(选择发行提交哈希(undefined, explicitSha), explicitSha);
  assert.throws(() => 选择发行提交哈希(undefined, undefined), /explicit commit SHA/);
});

test("恢复或核验已有发行时不要求新建标签所需的提交 SHA", async () => {
  const 已有发行 = { id: 44, tag_name: version, prerelease: true, draft: false, assets: [] };
  let 创建草稿次数 = 0;
  await 带默认顺序校验的发行对齐({
    version,
    files: new Map(),
    directory: "artifacts",
    getRelease: async () => 已有发行,
    createDraft: async () => { 创建草稿次数++; throw new Error("should not create a draft"); },
    command: () => assert.fail("published releases should not be edited"),
    upload: async () => assert.fail("complete releases should not upload assets")
  });
  assert.equal(创建草稿次数, 0);
});

test("newly created GitHub drafts tolerate bounded release-index delay", async () => {
  const files = new Map([["package.tgz", bytes], ["SHA256SUMS", sums]]);
  let state = null;
  let reads = 0;
  const waits = [];
  const getRelease = async (options = {}) => {
    reads++;
    if (reads > 1 && reads < 5) assert.equal(options.releaseId, 42);
    if (!state || reads < 4) return null;
    return state;
  };
  const command = (_cmd, args) => {
    if (args[1] === "create") {
      state = { id: 42, tag_name: `${version}`, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] };
    } else if (args.includes("PATCH")) {
      state.draft = false;
    }
  };
  const 模拟上传附件 = async (发行编号, 附件名称, 附件内容) => {
    assert.equal(发行编号, 42);
    state.assets.push({ name: 附件名称, state: "uploaded", digest: `sha256:${hash(附件内容, "sha256")}` });
  };

  await 带默认顺序校验的发行对齐({
    version,
    files,
    directory: "artifacts",
    getRelease,
    createDraft: async () => { command("gh", ["release", "create", version, "--draft", "--prerelease"]); return { id: 42 }; },
    command,
    upload: 模拟上传附件,
    waitForRelease: async (milliseconds) => waits.push(milliseconds)
  });

  assert.deepEqual(waits, [250, 500, 1000]);
  assert.equal(reads, 11);
  assert.equal(state.draft, false);
});

test("新建草稿按 ID 查询超时后重试同一发行且不重复创建", async () => {
  const 文件 = new Map();
  let 发行状态 = null;
  let 已创建草稿数 = 0;
  let 按编号读取数 = 0;
  const 等待间隔 = [];
  const 读取发行 = async (选项 = {}) => {
    if (选项.releaseId !== undefined) {
      assert.equal(选项.releaseId, 42);
      按编号读取数++;
      if (按编号读取数 === 1) throw Object.assign(new Error("request timed out"), { name: "TimeoutError" });
    }
    return 发行状态;
  };
  const 执行命令 = (_command, args) => {
    if (args.includes("PATCH")) 发行状态.draft = false;
  };

  await 带默认顺序校验的发行对齐({
    version,
    files: 文件,
    directory: "artifacts",
    getRelease: 读取发行,
    createDraft: async () => {
      已创建草稿数++;
      发行状态 = { id: 42, tag_name: `${version}`, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] };
      return { id: 42 };
    },
    command: 执行命令,
    upload: async () => {},
    waitForRelease: async (milliseconds) => 等待间隔.push(milliseconds)
  });

  assert.equal(已创建草稿数, 1);
  assert.equal(按编号读取数, 2);
  assert.deepEqual(等待间隔, [250, 500]);
  assert.equal(发行状态.draft, false);
});

test("RC creates a GitHub prerelease with an RC title", async () => {
  const rc = "1.0.0-rc.1230001";
  let state = null;
  const command = (_cmd, args) => {
    if (args[1] === "create") {
      assert.ok(args.includes("--prerelease"));
      assert.ok(args.includes(`RC ${rc}`));
      assert.ok(args.includes(rc));
      assert.ok(!args.includes(`v${rc}`));
      state = { id: 42, tag_name: rc, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] };
    } else if (args.includes("PATCH")) state.draft = false;
  };
  await 带默认顺序校验的发行对齐({ version: rc, files: new Map(), directory: "artifacts", getRelease: async () => state, createDraft: async () => { command("gh", ["release", "create", rc, "--draft", "--prerelease", `RC ${rc}`]); return { id: 42 }; }, command, upload: async () => {} });
  assert.equal(state.draft, false);
});

test("failed upload requires manual inspection of starter assets before retry", async () => {
  const files = new Map([["package.tgz", Buffer.from("payload")]]);
  let state = { id: 42, tag_name: `${version}`, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] };
  let failUpload = true;
  const getRelease = async () => structuredClone(state);
  const command = (_cmd, args) => {
    if (args.includes("DELETE")) throw new Error("unexpected delete");
    if (args.includes("PATCH")) state.draft = false;
  };
  const upload = async (_id, name, content) => {
    if (failUpload) {
      state.assets.push({ id: 17, name, state: "starter" });
      throw new Error("upload failed");
    }
    state.assets.push({ id: 18, name, state: "uploaded", digest: `sha256:${hash(content, "sha256")}` });
  };
  const args = { version, files, directory: "artifacts", getRelease, createDraft: async () => { command("gh", ["release", "create", version]); return { id: 42 }; }, command, upload };
  await assert.rejects(带默认顺序校验的发行对齐(args), /upload failed/);
  failUpload = false;
  await assert.rejects(带默认顺序校验的发行对齐(args), (error) => {
    assert.match(error.message, /manual inspection/);
    assert.match(error.message, /release ID 42/);
    assert.match(error.message, /"package\.tgz" \(asset ID 17\)/);
    assert.match(error.message, /docs\/发行恢复\.md/);
    return true;
  });
  assert.equal(state.assets[0].state, "starter");
  state.assets = [];
  await 带默认顺序校验的发行对齐(args);
  assert.equal(state.draft, false);
  state.assets = [{ id: 17, name: "package.tgz", state: "starter" }];
  await assert.rejects(带默认顺序校验的发行对齐(args), /Unsafe/);
});

test("a later duplicate starter prevents all asset deletions", async () => {
  const files = new Map([["package.tgz", Buffer.from("payload")], ["SHA256SUMS", Buffer.from("sums")]]);
  const release = { id: 42, tag_name: `${version}`, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [
    { id: 17, name: "package.tgz", state: "starter" },
    { id: 18, name: "SHA256SUMS", state: "starter" },
    { id: 19, name: "SHA256SUMS", state: "starter" }
  ] };
  let commands = 0;
  await assert.rejects(带默认顺序校验的发行对齐({ version, files, directory: "artifacts", getRelease: async () => release, createDraft: async () => { commands++; return { id: 42 }; }, command: () => { commands++; }, upload: async () => {} }), /Duplicate/);
  assert.equal(commands, 0);
});

test("asset upload sends the exact byte length over HTTP", async () => {
  let received;
  const server = createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    received = { url: req.url, length: req.headers["content-length"], body: Buffer.concat(chunks) };
    res.writeHead(201).end();
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  try {
    await uploadAsset(42, "package.tgz", bytes, "fake-token", `http://127.0.0.1:${server.address().port}`);
    assert.equal(received.url, "/42/assets?name=package.tgz");
    assert.equal(received.length, String(bytes.length));
    assert.deepEqual(received.body, bytes);
  } finally {
    server.close();
    await once(server, "close");
  }
});

test("asset upload aborts when the request exceeds its deadline", async () => {
  const server = createServer((_req, _res) => {});
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  try {
    await assert.rejects(uploadAsset(42, "package.tgz", bytes, "fake-token", `http://127.0.0.1:${server.address().port}`, fetch, 100), { name: "TimeoutError" });
  } finally {
    server.closeAllConnections();
    server.close();
    await once(server, "close");
  }
});

test("GitHub release reader finds drafts in the release list and verifies their ID", async () => {
  const urls = [];
  const reader = releaseReader(version, {}, async (url) => {
    urls.push(url);
    return new Response(JSON.stringify(url.includes("?per_page=")
      ? [{ id: 42, tag_name: `${version}`, draft: true }]
      : { id: 42, tag_name: `${version}`, draft: true }));
  });
  assert.equal((await reader()).draft, true);
  assert.equal((await reader()).id, 42);
  assert.equal(urls.filter((url) => url.includes("?per_page=")).length, 1);
  const invalid = releaseReader(version, {}, async (url) => new Response(JSON.stringify(url.includes("?per_page=")
    ? [{ id: 42, tag_name: `${version}` }] : { id: 43 })));
  await assert.rejects(invalid(), /ID mismatch/);
  const duplicate = releaseReader(version, {}, async () => new Response(JSON.stringify([
    { id: 42, tag_name: `${version}` }, { id: 43, tag_name: `${version}` }
  ])));
  await assert.rejects(duplicate(), /Duplicate/);
});

test("draft creation returns and validates the GitHub release ID", async () => {
  let capturedRequest;
  const expectedCommitSha = "0123456789abcdef0123456789abcdef01234567";
  const created = await createDraftRelease(version, "fake-token", expectedCommitSha, async (url, options) => {
    capturedRequest = { url, options };
    if (options.method !== "POST") {
      assert.ok(url.endsWith(`/git/ref/tags/${version}`));
      return new Response(JSON.stringify({ ref: `refs/tags/${version}`, object: { type: "commit", sha: expectedCommitSha } }));
    }
    return new Response(JSON.stringify({ id: 42, tag_name: version, draft: true, prerelease: true }), { status: 201 });
  }, "https://api.example.test");
  assert.equal(created.id, 42);
  assert.equal(capturedRequest.url, "https://api.example.test/repos/OrekiDawson/Twinny/releases");
  assert.deepEqual(JSON.parse(capturedRequest.options.body), {
    tag_name: version,
    name: `Alpha ${version}`,
    body: "自动构建的 Alpha 预发行版本。\n\n<!-- twinny-release-run:123 -->",
    draft: true,
    prerelease: true,
    make_latest: "false"
  });
  assert.equal(capturedRequest.options.headers.Authorization, "Bearer fake-token");
});

test("draft creation requires an existing tag pointing to the expected commit", async (t) => {
  const expectedCommitSha = "0123456789abcdef0123456789abcdef01234567";
  for (const { name, response, message } of [
    { name: "missing tag", response: new Response(null, { status: 404 }), message: /tag is missing/ },
    { name: "tag points to another commit", response: new Response(JSON.stringify({ ref: `refs/tags/${version}`, object: { type: "commit", sha: "abcdef0123456789abcdef0123456789abcdef01" } })), message: /expected commit/ },
    { name: "annotated or non-commit tag", response: new Response(JSON.stringify({ ref: `refs/tags/${version}`, object: { type: "tag", sha: expectedCommitSha } })), message: /expected commit/ }
  ]) {
    await t.test(name, async () => {
      let created = false;
      await assert.rejects(createDraftRelease(version, "fake-token", expectedCommitSha, async (_url, options) => {
        if (options.method === "POST") created = true;
        return response;
      }, "https://api.example.test"), message);
      assert.equal(created, false);
    });
  }
});

test("draft creation rejects unexpected GitHub release metadata", async (t) => {
  const invalidMetadata = [
    { name: "invalid ID", release: { id: 0, tag_name: version, draft: true, prerelease: true } },
    { name: "wrong tag", release: { id: 42, tag_name: "0.1.4-alpha.123.1", draft: true, prerelease: true } },
    { name: "wrong prerelease state", release: { id: 42, tag_name: version, draft: true, prerelease: false } },
    { name: "not a draft", release: { id: 42, tag_name: version, draft: false, prerelease: true } }
  ];
  const expectedCommitSha = "0123456789abcdef0123456789abcdef01234567";
  for (const { name, release } of invalidMetadata) {
    await t.test(name, async () => {
      await assert.rejects(createDraftRelease(version, "fake-token", expectedCommitSha, async (_url, options) => options.method === "POST"
        ? new Response(JSON.stringify(release), { status: 201 })
        : new Response(JSON.stringify({ ref: `refs/tags/${version}`, object: { type: "commit", sha: expectedCommitSha } }))), /unexpected release metadata/);
    });
  }
});

test("RC draft sends the prerelease title and flag to GitHub", async () => {
  const rc = "1.0.0-rc.1230001";
  const expectedCommitSha = "0123456789abcdef0123456789abcdef01234567";
  let releaseRequest;
  await createDraftRelease(rc, "fake-token", expectedCommitSha, async (_url, options) => {
    if (options.method !== "POST") return new Response(JSON.stringify({ ref: `refs/tags/${rc}`, object: { type: "commit", sha: expectedCommitSha } }));
    releaseRequest = JSON.parse(options.body);
    return new Response(JSON.stringify({ id: 42, tag_name: rc, draft: true, prerelease: true }), { status: 201 });
  }, "https://api.example.test");
  assert.equal(releaseRequest.name, `RC ${rc}`);
  assert.equal(releaseRequest.prerelease, true);
  assert.equal(releaseRequest.make_latest, "false");
});

test("stable releases may become latest while prereleases cannot", async () => {
  const payloads = [];
  for (const candidate of [version, "1.0.0"]) {
    const prerelease = releasePolicy(candidate).kind !== "stable";
    const expectedCommitSha = "0123456789abcdef0123456789abcdef01234567";
    await createDraftRelease(candidate, "fake-token", expectedCommitSha, async (url, options) => {
      if (options.method !== "POST") return new Response(JSON.stringify({ ref: `refs/tags/${candidate}`, object: { type: "commit", sha: expectedCommitSha } }));
      payloads.push(JSON.parse(options.body));
      return new Response(JSON.stringify({ id: payloads.length, tag_name: candidate, draft: true, prerelease }), { status: 201 });
    }, "https://api.example.test");
  }
  assert.equal(payloads[0].make_latest, "false");
  assert.equal(payloads[1].make_latest, "true");
});

test("release reader refuses to cache a match before uniqueness scanning completes", async () => {
  const 请求地址 = [];
  const 读取发行 = releaseReader(version, {}, async (网址) => {
    请求地址.push(网址);
    const 页码 = Number(new URL(网址).searchParams.get("page"));
    const releases = 页码 === 1
      ? [{ id: 42, tag_name: version, draft: true }, ...Array.from({ length: 99 }, (_, index) => ({ id: index + 1, tag_name: `other-${index}` }))]
      : [{ id: 43, tag_name: version, draft: true }];
    return new Response(JSON.stringify(releases));
  });

  await assert.rejects(读取发行({ pageBudget: 1 }), /exceeds query budget/);
  await assert.rejects(读取发行(), /Duplicate/);
  assert.equal(请求地址.filter((网址) => 网址.includes("?per_page=")).length, 3);
});

test("new-draft visibility retries query the release by ID", async () => {
  const 请求地址 = [];
  const 读取发行 = releaseReader(version, {}, async (网址) => {
    请求地址.push(网址);
    return new Response(JSON.stringify({ id: 42, tag_name: version, draft: true }));
  });

  assert.equal((await 读取发行({ releaseId: 42 })).id, 42);
  assert.equal((await 读取发行()).id, 42);
  assert.ok(请求地址[0].endsWith("/releases/42"));
  assert.ok(请求地址[1].endsWith("/releases/42"));
});

test("new-draft lookup stops after its bounded visibility retries", async () => {
  const 等待间隔 = [];
  let 读取次数 = 0;
  await assert.rejects(带默认顺序校验的发行对齐({
    version,
    files: new Map(),
    directory: "artifacts",
    createDraft: async () => ({ id: 42 }),
    getRelease: async () => { 读取次数++; return null; },
    command: (_命令, 参数) => { if (参数[1] === "create") return; },
    upload: async () => {},
    waitForRelease: async (毫秒) => 等待间隔.push(毫秒)
  }), /draft missing/);
  assert.equal(读取次数, 6);
  assert.deepEqual(等待间隔, [250, 500, 1000, 2000, 4000]);
});


test("发行草稿必须属于当前运行且每次写入前复核", async () => {
  const 文件 = new Map([["one", bytes], ["two", sums]]);
  const 草稿 = { id: 42, tag_name: version, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] };
  for (const 原文 of [undefined, "<!-- twinny-release-run:124 -->", "prefix <!-- twinny-release-run:123 -->"]) {
    let 写入 = 0;
    await assert.rejects(带默认顺序校验的发行对齐({ version, files: 文件, getRelease: async () => ({ ...草稿, body: 原文 }), upload: async () => { 写入++; }, command: () => { 写入++; } }), /another workflow run/);
    assert.equal(写入, 0);
  }
  for (const 变更 of [ { body: "<!-- twinny-release-run:124 -->" }, { draft: false }, { id: 43 } ]) {
    let 读取 = 0, 写入 = 0;
    await assert.rejects(带默认顺序校验的发行对齐({ version, files: 文件, getRelease: async () => ++读取 === 1 ? 草稿 : { ...草稿, ...变更 }, upload: async () => { 写入++; }, command: () => { 写入++; } }));
    assert.equal(写入, 0);
  }
});

test("新建草稿读回缺少归属标识或编号变化时拒绝写入", async () => {
  for (const 发行 of [
    { id: 42, tag_name: version, prerelease: true, draft: true, assets: [] },
    { id: 43, tag_name: version, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] }
  ]) {
    let 读取 = 0, 写入 = 0;
    await assert.rejects(带默认顺序校验的发行对齐({ version, files: new Map(), getRelease: async () => ++读取 === 1 ? null : 发行, createDraft: async () => ({ id: 42 }), waitForRelease: async () => {}, upload: async () => { 写入++; }, command: () => { 写入++; } }));
    assert.equal(写入, 0);
  }
});

test("已有公开发行只校验不修改", async () => {
  const 发行 = { id: 42, tag_name: version, prerelease: true, draft: false, assets: [{ name: "one", state: "uploaded", digest: `sha256:${hash(bytes, "sha256")}` }] };
  let 写入 = 0;
  const 参数 = { version, files: new Map([["one", bytes]]), getRelease: async () => 发行, upload: async () => { 写入++; }, command: () => { 写入++; } };
  await 带默认顺序校验的发行对齐(参数);
  await assert.rejects(带默认顺序校验的发行对齐({ ...参数, files: new Map([["missing", sums]]) }), /missing assets/);
  assert.equal(写入, 0);
});


test("上传后草稿身份或状态变化时不得公开发行", async () => {
  const 草稿 = { id: 42, tag_name: version, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] };
  for (const 变更 of [{ body: "<!-- twinny-release-run:124 -->" }, { draft: false }, { tag_name: "1.0.0" }]) {
    let 公开 = 0;
    const 状态 = structuredClone(草稿);
    await assert.rejects(带默认顺序校验的发行对齐({
      version,
      files: new Map([["one", bytes]]),
      getRelease: async () => 状态.assets.length === 0 ? structuredClone(状态) : { ...structuredClone(状态), ...变更 },
      upload: async (_id, 名称, 内容) => 状态.assets.push({ name: 名称, state: "uploaded", digest: `sha256:${hash(内容, "sha256")}` }),
      command: () => { 公开++; }
    }));
    assert.equal(状态.assets.length, 1);
    assert.equal(公开, 0);
  }
});

test("发行运行标识缺失或无效时拒绝远端操作", async () => {
  for (const 标识 of ["", "0", "-1", "1.2", "123\n"]) {
    let 读取 = 0;
    await assert.rejects(带默认顺序校验的发行对齐({ version, files: new Map(), runId: 标识, getRelease: async () => { 读取++; } }), /run ID/);
    assert.equal(读取, 0);
  }
});


test("重试发行在上传和公开前检查版本顺序", async () => {
  const 草稿 = { id: 42, tag_name: version, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] };
  for (const 失败阶段 of [1, 2]) {
    let 检查 = 0, 上传 = 0, 公开 = 0;
    const 状态 = structuredClone(草稿);
    await assert.rejects(带默认顺序校验的发行对齐({
      version,
      files: new Map([["one", bytes]]),
      getRelease: async () => structuredClone(状态),
      verifyOrder: async (候选版本) => {
        assert.equal(候选版本, version);
        if (++检查 === 失败阶段) throw new Error("newer release already exists");
      },
      upload: async (_id, 名称, 内容) => {
        上传++;
        状态.assets.push({ name: 名称, state: "uploaded", digest: `sha256:${hash(内容, "sha256")}` });
      },
      command: () => { 公开++; }
    }), /newer release/);
    assert.equal(上传, 失败阶段 - 1);
    assert.equal(公开, 0);
  }
  await assert.rejects(对齐发行({ version, files: new Map(), getRelease: async () => 草稿 }), /order verifier/);
});


test("过期版本不得创建新发行草稿", async () => {
  let 新建 = 0;
  await assert.rejects(带默认顺序校验的发行对齐({
    version,
    files: new Map(),
    getRelease: async () => null,
    verifyOrder: async () => { throw new Error("newer release already exists"); },
    createDraft: async () => { 新建++; }
  }), /newer release/);
  assert.equal(新建, 0);
});


test("版本顺序查询期间草稿归属改变时拒绝公开", async () => {
  const 状态 = { id: 42, tag_name: version, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] };
  let 检查 = 0, 公开 = 0;
  await assert.rejects(带默认顺序校验的发行对齐({
    version,
    files: new Map(),
    getRelease: async () => structuredClone(状态),
    verifyOrder: async () => { if (++检查 === 1) 状态.body = "<!-- twinny-release-run:124 -->"; },
    command: () => { 公开++; }
  }), /another workflow run/);
  assert.equal(公开, 0);
});

test("后续资产上传前发现更高版本时停止发行", async () => {
  const 状态 = { id: 42, tag_name: version, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] };
  let 检查 = 0, 公开 = 0;
  const 上传 = [];
  await assert.rejects(带默认顺序校验的发行对齐({
    version, files: new Map([["one", bytes], ["two", bytes]]),
    getRelease: async () => structuredClone(状态),
    verifyOrder: async () => { if (++检查 === 2) throw new Error("newer release already exists"); },
    upload: async (_id, 名称, 内容) => {
      上传.push(名称);
      状态.assets.push({ name: 名称, state: "uploaded", digest: `sha256:${hash(内容, "sha256")}` });
    },
    command: () => { 公开++; }
  }), /newer release/);
  assert.deepEqual(上传, ["one"]);
  assert.equal(公开, 0);
});

test("顺序查询期间并发补齐资产时跳过上传并在公开前再次检查", async () => {
  const 状态 = { id: 42, tag_name: version, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] };
  let 检查 = 0, 上传 = 0;
  await 带默认顺序校验的发行对齐({
    version, files: new Map([["one", bytes]]),
    getRelease: async () => structuredClone(状态),
    verifyOrder: async () => {
      if (++检查 === 1) 状态.assets.push({ name: "one", state: "uploaded", digest: `sha256:${hash(bytes, "sha256")}` });
    },
    upload: async () => { 上传++; },
    command: () => { 状态.draft = false; }
  });
  assert.equal(上传, 0);
  assert.equal(检查, 2);
});

test("资产齐全的草稿仅在公开前检查顺序", async () => {
  const 状态 = { id: 42, tag_name: version, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [{ name: "one", state: "uploaded", digest: `sha256:${hash(bytes, "sha256")}` }] };
  let 检查 = 0;
  await 带默认顺序校验的发行对齐({
    version, files: new Map([["one", bytes]]), getRelease: async () => structuredClone(状态),
    verifyOrder: async () => { 检查++; },
    upload: async () => { throw new Error("unexpected upload"); },
    command: () => { 状态.draft = false; }
  });
  assert.equal(检查, 1);
});

test("上传前顺序查询期间草稿归属改变时拒绝上传", async () => {
  const 状态 = { id: 42, tag_name: version, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] };
  let 上传 = 0;
  await assert.rejects(带默认顺序校验的发行对齐({
    version, files: new Map([["one", bytes]]), getRelease: async () => structuredClone(状态),
    verifyOrder: async () => { 状态.body = "<!-- twinny-release-run:124 -->"; },
    upload: async () => { 上传++; }
  }), /another workflow run/);
  assert.equal(上传, 0);
});
