import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { createServer } from "node:http";
import { once } from "node:events";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { gunzipSync, gzipSync } from "node:zlib";
import { assertStableUpgrade, checkNpm, checkRelease, compareVersions, ensureReleaseTag, npmPackOutputFilename, parseSemVer, publishNpmArtifact, publishTag, readArtifact, reconcileRelease, releasePolicy, releaseReader, uploadAsset, verifyReleaseArchive } from "./发行渠道.mjs";

const version = "0.1.3-alpha.1230001";
const bytes = Buffer.from("release archive");
const sums = Buffer.from("checksums");
const hash = (value, algorithm, encoding = "hex") => createHash(algorithm).update(value).digest(encoding);
const metadata = { name: "codex-twinny-bridge", version, dist: {
  integrity: `sha512-${hash(bytes, "sha512", "base64")}`,
  tarball: "https://registry.example/package.tgz"
} };
const fetchWith = (meta, archive = bytes) => async (url) => url.endsWith("package.tgz")
  ? new Response(archive) : new Response(JSON.stringify(meta), { headers: { "content-type": "application/json" } });

function tarball(files) {
  const blocks = [];
  for (const [name, value] of Object.entries(files)) {
    const content = Buffer.from(value);
    const header = Buffer.alloc(512);
    header.write(name, 0, 100, "utf8");
    header.write(`${content.length.toString(8).padStart(11, "0")}\0`, 124, 12, "ascii");
    header.fill(0x20, 148, 156);
    let checksum = 0;
    for (const byte of header) checksum += byte;
    header.write(`${checksum.toString(8).padStart(6, "0")}\0 `, 148, 8, "ascii");
    blocks.push(header, content, Buffer.alloc((512 - content.length % 512) % 512));
  }
  blocks.push(Buffer.alloc(1024));
  return gzipSync(Buffer.concat(blocks));
}

test("npm publish receives a filesystem path for a relative artifact directory", () => {
  const filename = `codex-twinny-bridge-${version}.tgz`;
  let invocation;
  publishNpmArtifact("artifacts", filename, "next", (command, args) => { invocation = { command, args }; });
  assert.equal(invocation.command, "npm");
  assert.equal(invocation.args[1], path.resolve("artifacts", filename));
  assert.deepEqual(invocation.args.slice(2), ["--provenance", "--access", "public", "--tag", "next"]);
  assert.throws(() => publishNpmArtifact("artifacts", "codex-twinny-bridge-1.0.0+build.1.tgz", "next", () => {
    throw new Error("must not publish a build-metadata version");
  }), /normalizes SemVer build metadata/);
});

test("uses the npm-reported normalized tarball name and rejects unsafe paths", () => {
  assert.equal(
    npmPackOutputFilename(JSON.stringify([{ filename: "codex-twinny-bridge-1.0.0-beta.1.tgz" }])),
    "codex-twinny-bridge-1.0.0-beta.1.tgz"
  );
  assert.throws(() => npmPackOutputFilename(JSON.stringify([{ filename: "../escape.tgz" }])), /safe tarball filename/);
  assert.throws(() => npmPackOutputFilename("not-json"), /invalid JSON/);
});

test("checks the package and runtime versions inside the release archive", () => {
  const releaseVersion = "1.0.0-beta.10+win.test";
  const archive = tarball({
    "package/package.json": JSON.stringify({ version: releaseVersion }),
    "package/dist/version.json": JSON.stringify({ version: releaseVersion }),
    "package/dist/version.js": `export const TWINNY_VERSION = ${JSON.stringify(releaseVersion)};\n`
  });
  assert.deepEqual(verifyReleaseArchive(archive, releaseVersion), { packageVersion: releaseVersion, runtimeVersion: releaseVersion });
  const damagedTar = gunzipSync(archive);
  damagedTar[0] ^= 1;
  assert.throws(() => verifyReleaseArchive(gzipSync(damagedTar), releaseVersion), /checksum/);
  assert.throws(() => verifyReleaseArchive(archive, "1.0.0-beta.11"), /does not match/);
  const mismatchedRuntime = tarball({
    "package/package.json": JSON.stringify({ version: releaseVersion }),
    "package/dist/version.json": JSON.stringify({ version: releaseVersion }),
    "package/dist/version.js": `// ${JSON.stringify(releaseVersion)} is not the runtime export\nexport const TWINNY_VERSION = "wrong";\n`
  });
  assert.throws(() => verifyReleaseArchive(mismatchedRuntime, releaseVersion), /does not match/);
});

test("refuses a new tag when an immutable historical v-prefixed tag exists", async () => {
  const calls = [];
  await assert.rejects(ensureReleaseTag("0.1.2", "a".repeat(40), "fake-token", "https://api.example.test", async (url, options) => {
    calls.push({ url, options });
    return new Response(JSON.stringify({ ref: "refs/tags/v0.1.2" }), { status: 200 });
  }), /Historical v-prefixed tag v0.1.2 exists/);
  assert.equal(calls.length, 1);
  assert.equal(calls[0].options.method, undefined);
  await assert.rejects(ensureReleaseTag("1.0.0-beta.1+build.1", "a".repeat(40), "fake-token", "https://api.example.test", async () => {
    throw new Error("must not contact GitHub before rejecting npm-incompatible version metadata");
  }), /normalizes SemVer build metadata/);
  await assert.rejects(ensureReleaseTag("9007199254740992.0.0", "a".repeat(40), "fake-token", "https://api.example.test", async () => {
    throw new Error("must not contact GitHub before rejecting npm-incompatible core version");
  }), /npm's supported SemVer limits/);
});

test("SemVer release channels accept stable, alpha, beta and RC project prereleases", () => {
  assert.deepEqual(releasePolicy("1.2.3"), { kind: "stable", npmTag: "latest", prerelease: false });
  assert.deepEqual(releasePolicy(version), { kind: "alpha", npmTag: "next", prerelease: true });
  assert.deepEqual(releasePolicy("1.0.0-alpha.123"), { kind: "alpha", npmTag: "next", prerelease: true });
  assert.deepEqual(releasePolicy("1.0.0-beta.123+win.x64"), { kind: "beta", npmTag: "beta", prerelease: true });
  assert.deepEqual(releasePolicy("1.0.0-rc.123"), { kind: "rc", npmTag: "next", prerelease: true });
  assert.throws(() => releasePolicy("0.1.3-alpha.46622803584.1"), /Invalid release version/);
  assert.deepEqual(releasePolicy("0.1.3-alpha.46622803584.1", { allowLegacyAlpha: true }), { kind: "alpha", npmTag: "next", prerelease: true });
  assert.deepEqual(releasePolicy("1.2.3+build.001"), { kind: "stable", npmTag: "latest", prerelease: false });
  for (const invalid of ["v1.2.3", "01.2.3", "1.2.3-alpha.01", "1.2.3-alpha.1.0", "1.2.3-01", "1.2.3+", "1.2.3+build..id"]) {
    assert.throws(() => releasePolicy(invalid), /Invalid/);
  }
  assert.equal(parseSemVer("1.2.3+build.001").build.join("."), "build.001");
});

test("stable upgrade requires a strictly newer stable version", () => {
  assert.doesNotThrow(() => assertStableUpgrade("1.9.99", "2.0.0"));
  assert.doesNotThrow(() => assertStableUpgrade("1.2.3", "1.2.4"));
  assert.throws(() => assertStableUpgrade("1.2.3", "1.2.3"), /newer/);
  assert.throws(() => assertStableUpgrade("1.9.9", "1.2.99"), /newer/);
  assert.throws(() => assertStableUpgrade("1.2.3", "1.2.4-rc.1"), /stable/);
});

test("older recovery does not move next or latest backwards", async () => {
  const tags = (value) => async () => new Response(JSON.stringify(value));
  assert.equal(await publishTag(version, "next", "https://registry.example", tags({ next: "0.1.3-alpha.1240001" })), "recovery-0-1-3-alpha-1230001");
  assert.equal(await publishTag(version, "next", "https://registry.example", tags({ next: "0.1.3-alpha.1220001" })), "next");
  assert.equal(await publishTag("1.2.3", "latest", "https://registry.example", tags({ latest: "1.2.4" })), "recovery-1-2-3");
  assert.equal(await publishTag("1.2.3+build.4", "latest", "https://registry.example", tags({ latest: "1.2.3+build.3" })), "recovery-1-2-3-build-4");
  assert.equal(compareVersions("1.0.0-alpha.10", "1.0.0-alpha.9"), 1);
  assert.equal(compareVersions("1.0.0", "1.0.0-rc.1"), 1);
  assert.equal(compareVersions("1.0.0+build.2", "1.0.0+build.1"), 0);
  assert.equal(compareVersions("1.0.0-alpha.beta", "1.0.0-alpha.1"), 1);
  assert.equal(compareVersions("1.0.0-alpha", "1.0.0-alpha.1"), -1);
  assert.throws(() => compareVersions("1.0.0-01", "1.0.0"), /SemVer/);
  await assert.rejects(publishTag(version, "next", "https://registry.example", tags({ next: "bad" })), /Invalid/);
  await assert.rejects(publishTag(version, "next", "https://registry.example", async () => new Response(null, { status: 503 })), /503/);
});

test("RC keeps next ahead of later Alpha builds of the same version", async () => {
  const tags = async () => new Response(JSON.stringify({ next: "1.0.0-rc.1" }));
  assert.equal(await publishTag("1.0.0-alpha.999", "next", "https://registry.example", tags), "recovery-1-0-0-alpha-999");
  assert.equal(await publishTag("1.0.0-rc.2", "next", "https://registry.example", tags), "next");
});

test("first publication requires both tag and package metadata to be absent", async () => {
  const missing = async () => new Response(null, { status: 404 });
  assert.equal(await checkNpm(version, bytes, "https://registry.example", missing), false);
  assert.equal(await publishTag(version, "next", "https://registry.example", missing), "next");
  await assert.rejects(publishTag(version, "next", "https://registry.example", async (url) =>
    url.includes("dist-tags") ? new Response(null, { status: 404 }) : new Response("{}")), /existing package/);
  await assert.rejects(publishTag(version, "next", "https://registry.example", async (url) =>
    url.includes("dist-tags") ? new Response(null, { status: 404 }) : new Response(null, { status: 503 })), /503/);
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

test("npm retry accepts only the same version and archive", async () => {
  assert.equal(await checkNpm(version, bytes, "https://registry.example", fetchWith(metadata)), true);
  assert.equal(await checkNpm(version, bytes, "https://registry.example", async () => new Response(null, { status: 404 })), false);
  await assert.rejects(checkNpm(version, bytes, "https://registry.example", fetchWith({ ...metadata, version: "0.0.1" })), /identity/);
  await assert.rejects(checkNpm(version, bytes, "https://registry.example", fetchWith(metadata, Buffer.from("other"))), /hash/);
  await assert.rejects(checkNpm(version, bytes, "https://registry.example", fetchWith({ ...metadata, dist: { ...metadata.dist, integrity: "sha512-wrong" } })), /integrity/);
  await assert.rejects(checkNpm(version, bytes, "https://registry.example", fetchWith({ ...metadata, dist: { ...metadata.dist, tarball: "https://other.example/a" } })), /origin/);
  await assert.rejects(checkNpm(version, bytes, "https://registry.example", async () => new Response(null, { status: 503 })), /503/);
});

test("GitHub retry only fills missing assets and rejects conflicting content", () => {
  const files = new Map([["package.tgz", bytes], ["SHA256SUMS", sums]]);
  const release = { id: 42, tag_name: version, prerelease: true, draft: false, assets: [
    { name: "package.tgz", state: "uploaded", digest: `sha256:${hash(bytes, "sha256")}` }
  ] };
  assert.deepEqual(checkRelease(release, version, files), ["SHA256SUMS"]);
  assert.deepEqual(checkRelease({ ...release, assets: [...release.assets, { name: "SHA256SUMS", state: "uploaded", digest: `sha256:${hash(sums, "sha256")}` }] }, version, files), []);
  assert.throws(() => checkRelease({ ...release, assets: [{ ...release.assets[0], digest: "sha256:wrong" }] }, version, files), /hash/);
  assert.throws(() => checkRelease({ ...release, assets: [...release.assets, release.assets[0]] }, version, files), /Duplicate/);
  assert.deepEqual(checkRelease({ ...release, draft: true }, version, files), ["SHA256SUMS"]);
  assert.deepEqual(checkRelease({ ...release, tag_name: "v1.2.3", prerelease: false }, "1.2.3", files), ["SHA256SUMS"]);
  assert.throws(() => checkRelease({ ...release, tag_name: "other", prerelease: true }, version, files), /identity/);
  assert.throws(() => checkRelease({ ...release, tag_name: "v1.2.3", prerelease: false, assets: [{ ...release.assets[0], digest: "sha256:wrong" }] }, "1.2.3", files), /hash/);
});

test("GitHub release stays draft until uploaded assets match", async () => {
  const files = new Map([["package.tgz", bytes], ["SHA256SUMS", sums]]);
  let state = null;
  const commands = [];
  const command = (_cmd, args) => {
    if (args[1] === "create") {
      commands.push("create");
      assert.ok(args.includes("--draft"));
      const notesIndex = args.indexOf("--notes");
      assert.equal(args[notesIndex + 1], "自动构建的 Alpha 预发行版本。\n\n<!-- twinny-release-run:123 -->");
      assert.ok(!args.includes("--notes-footer"));
      state = { id: 42, tag_name: version, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] };
    } else if (args.includes("PATCH")) {
      commands.push("edit");
      assert.match(args[3], /releases\/42$/);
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
  await reconcileRelease({ version, files, directory: "artifacts", getRelease: async () => state, command, upload, runId: "123" });
  assert.deepEqual(commands, ["create", "upload", "upload", "edit"]);
  state = { id: 42, tag_name: version, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [{ name: "package.tgz", state: "uploaded", digest: "sha256:wrong" }] };
  commands.length = 0;
  await assert.rejects(reconcileRelease({ version, files, directory: "artifacts", getRelease: async () => state, command, upload, runId: "123" }), /hash/);
  assert.equal(state.draft, true);
  assert.deepEqual(commands, []);
});

test("RC creates a GitHub prerelease with an RC title", async () => {
  const rc = "1.0.0-rc.1230001";
  let state = null;
  const command = (_cmd, args) => {
    if (args[1] === "create") {
      assert.ok(args.includes("--prerelease"));
      assert.ok(args.includes(`RC ${rc}`));
      state = { id: 42, tag_name: rc, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] };
    } else if (args.includes("PATCH")) state.draft = false;
  };
  await reconcileRelease({ version: rc, files: new Map(), directory: "artifacts", getRelease: async () => state, command, upload: async () => {}, runId: "123" });
  assert.equal(state.draft, false);
});

test("failed upload requires manual inspection of starter assets before retry", async () => {
  const files = new Map([["package.tgz", Buffer.from("payload")]]);
  let state = { id: 42, tag_name: version, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] };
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
  const args = { version, files, directory: "artifacts", getRelease, command, upload, runId: "123" };
  await assert.rejects(reconcileRelease(args), /upload failed/);
  failUpload = false;
  await assert.rejects(reconcileRelease(args), (error) => {
    assert.match(error.message, /manual inspection/);
    assert.match(error.message, /release ID 42/);
    assert.match(error.message, /"package\.tgz" \(asset ID 17\)/);
    assert.match(error.message, /docs\/发行恢复\.md/);
    return true;
  });
  assert.equal(state.assets[0].state, "starter");
  state.assets = [];
  await reconcileRelease(args);
  assert.equal(state.draft, false);
  state.draft = true;
  state.assets = [{ name: "package.tgz", state: "starter" }];
  await assert.rejects(reconcileRelease(args), /Unsafe/);
});

test("a later duplicate starter prevents all asset deletions", async () => {
  const files = new Map([["package.tgz", Buffer.from("payload")], ["SHA256SUMS", Buffer.from("sums")]]);
  const release = { id: 42, tag_name: version, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [
    { id: 17, name: "package.tgz", state: "starter" },
    { id: 18, name: "SHA256SUMS", state: "starter" },
    { id: 19, name: "SHA256SUMS", state: "starter" }
  ] };
  let commands = 0;
  await assert.rejects(reconcileRelease({ version, files, directory: "artifacts", getRelease: async () => release, command: () => { commands++; }, upload: async () => {}, runId: "123" }), /Duplicate/);
  assert.equal(commands, 0);
});

test("legacy v-prefixed draft releases are rejected before inspecting starter assets", async () => {
  const legacyDraft = { id: 77, tag_name: `v${version}`, prerelease: true, draft: true, assets: [
    { id: 78, name: "package.tgz", state: "starter" }
  ] };
  let mutations = 0;
  await assert.rejects(reconcileRelease({
    version,
    files: new Map([["package.tgz", bytes]]),
    directory: "artifacts",
    getRelease: async () => legacyDraft,
    command: () => { mutations += 1; },
    upload: async () => { mutations += 1; },
    runId: "123"
  }), /Legacy releases are immutable/);
  assert.equal(mutations, 0);
});

test("existing unprefixed releases are read-only unless a draft belongs to this workflow run", async () => {
  const files = new Map([["package.tgz", bytes]]);
  const published = { id: 77, tag_name: version, prerelease: true, draft: false, assets: [
    { name: "package.tgz", state: "uploaded", digest: `sha256:${hash(bytes, "sha256")}` }
  ] };
  let mutations = 0;
  await reconcileRelease({
    version, files, directory: "artifacts", getRelease: async () => published,
    command: () => { mutations += 1; }, upload: async () => { mutations += 1; }, runId: "123"
  });
  const unrelatedDraft = { ...published, draft: true, body: "manual draft", assets: [
    { id: 78, name: "package.tgz", state: "starter" }
  ] };
  await assert.rejects(reconcileRelease({
    version, files, directory: "artifacts", getRelease: async () => unrelatedDraft,
    command: () => { mutations += 1; }, upload: async () => { mutations += 1; }, runId: "123"
  }), /belongs to another workflow run/);
  assert.equal(mutations, 0);
});

test("release creation rechecks ownership before changing the returned draft", async () => {
  let reads = 0;
  let subsequentMutations = 0;
  const unrelatedDraft = { id: 91, tag_name: version, prerelease: true, draft: true, body: "operator draft", assets: [] };
  await assert.rejects(reconcileRelease({
    version,
    files: new Map([["package.tgz", bytes]]),
    directory: "artifacts",
    getRelease: async () => ++reads === 1 ? null : unrelatedDraft,
    command: (_cmd, args) => {
      assert.equal(args[1], "create");
    },
    upload: async () => { subsequentMutations += 1; },
    runId: "123"
  }), /belongs to another workflow run/);
  assert.equal(reads, 2);
  assert.equal(subsequentMutations, 0);
});

test("release rechecks the current run marker before uploads and publication", async () => {
  let reads = 0;
  let mutations = 0;
  const ownedDraft = { id: 92, tag_name: version, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] };
  const replacedDraft = { ...ownedDraft, body: "operator changed the draft" };
  await assert.rejects(reconcileRelease({
    version,
    files: new Map([["package.tgz", bytes]]),
    directory: "artifacts",
    getRelease: async () => ++reads === 1 ? ownedDraft : replacedDraft,
    command: () => { mutations += 1; },
    upload: async () => { mutations += 1; },
    runId: "123"
  }), /belongs to another workflow run/);
  assert.equal(reads, 2);
  assert.equal(mutations, 0);
});

test("release rejects a historical tag returned by a later draft read before writes", async () => {
  let reads = 0;
  let mutations = 0;
  const ownedDraft = { id: 93, tag_name: version, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] };
  await assert.rejects(reconcileRelease({
    version,
    files: new Map([["package.tgz", bytes]]),
    directory: "artifacts",
    getRelease: async () => ++reads === 1 ? ownedDraft : { ...ownedDraft, tag_name: `v${version}` },
    command: () => { mutations += 1; },
    upload: async () => { mutations += 1; },
    runId: "123"
  }), /release tag mismatch/);
  assert.equal(reads, 2);
  assert.equal(mutations, 0);
});

test("release refuses publication if draft ownership changes after asset upload", async () => {
  let reads = 0;
  let uploads = 0;
  let commands = 0;
  const finalDraftWithoutMarker = {
    id: 94, tag_name: version, prerelease: true, draft: true, assets: [
      { name: "package.tgz", state: "uploaded", digest: `sha256:${hash(bytes, "sha256")}` }
    ]
  };
  await assert.rejects(reconcileRelease({
    version,
    files: new Map([["package.tgz", bytes]]),
    directory: "artifacts",
    getRelease: async () => {
      reads += 1;
      return reads < 4
        ? { id: 94, tag_name: version, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] }
        : finalDraftWithoutMarker;
    },
    command: () => { commands += 1; },
    upload: async () => { uploads += 1; },
    runId: "123"
  }), /belongs to another workflow run/);
  assert.equal(reads, 4);
  assert.equal(uploads, 1);
  assert.equal(commands, 0);
});

test("release stops later asset uploads if the draft becomes public", async () => {
  let reads = 0;
  let uploads = 0;
  let commands = 0;
  const files = new Map([["package.tgz", bytes], ["SHA256SUMS", sums]]);
  const ownedDraft = { id: 95, tag_name: version, prerelease: true, draft: true, body: "<!-- twinny-release-run:123 -->", assets: [] };
  const publishedAfterFirstUpload = {
    ...ownedDraft,
    draft: false,
    assets: [{ name: "package.tgz", state: "uploaded", digest: `sha256:${hash(bytes, "sha256")}` }]
  };
  await assert.rejects(reconcileRelease({
    version,
    files,
    directory: "artifacts",
    getRelease: async () => ++reads <= 3 ? ownedDraft : publishedAfterFirstUpload,
    command: () => { commands += 1; },
    upload: async () => { uploads += 1; },
    runId: "123"
  }), /no longer a draft/);
  assert.equal(reads, 4);
  assert.equal(uploads, 1);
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
      ? [{ id: 42, tag_name: version, draft: true }]
      : { id: 42, tag_name: version, draft: true }));
  });
  assert.equal((await reader()).draft, true);
  assert.equal((await reader()).id, 42);
  assert.equal(urls.filter((url) => url.includes("?per_page=")).length, 1);
  const invalid = releaseReader(version, {}, async (url) => new Response(JSON.stringify(url.includes("?per_page=")
    ? [{ id: 42, tag_name: `v${version}` }] : { id: 43 })));
  await assert.rejects(invalid(), /ID mismatch/);
  const duplicate = releaseReader(version, {}, async () => new Response(JSON.stringify([
    { id: 42, tag_name: version }, { id: 43, tag_name: `v${version}` }
  ])));
  await assert.rejects(duplicate(), /Duplicate/);
});

test("legacy v-prefixed releases remain readable but immutable", async () => {
  const files = new Map([[
    "package.tgz", bytes
  ]]);
  const legacy = { id: 77, tag_name: `v${version}`, prerelease: true, draft: false, assets: [
    { name: "package.tgz", state: "uploaded", digest: `sha256:${hash(bytes, "sha256")}` }
  ] };
  let calls = 0;
  await reconcileRelease({
    version, files, directory: "artifacts", getRelease: async () => legacy,
    command: () => { calls += 1; }, upload: async () => { calls += 1; }, runId: "123"
  });
  assert.equal(calls, 0);
  await assert.rejects(reconcileRelease({
    version, files: new Map([["missing.tgz", bytes]]), directory: "artifacts", getRelease: async () => legacy,
    command: () => { calls += 1; }, upload: async () => { calls += 1; }, runId: "123"
  }), /immutable/);
});

test("legacy multi-part Alpha history is read-only and cannot create new releases", async () => {
  const legacyVersion = "0.1.3-alpha.46622803584.1";
  const release = { id: 77, tag_name: legacyVersion, prerelease: true, draft: false, assets: [] };
  let mutations = 0;
  await reconcileRelease({
    version: legacyVersion, files: new Map(), directory: "artifacts", getRelease: async () => release,
    command: () => { mutations += 1; }, upload: async () => { mutations += 1; }, runId: "123"
  });
  await assert.rejects(reconcileRelease({
    version: legacyVersion, files: new Map(), directory: "artifacts", getRelease: async () => null,
    command: () => { mutations += 1; }, upload: async () => { mutations += 1; }, runId: "123"
  }), /read-only and cannot create new releases/);
  assert.equal(mutations, 0);
});

test("verify CLI accepts a historical multi-part Alpha archive for read-only checks", () => {
  const legacyVersion = "0.1.3-alpha.46622803584.1";
  const directory = mkdtempSync(path.join(os.tmpdir(), "twinny-legacy-release-"));
  const archive = tarball({
    "package/package.json": JSON.stringify({ version: legacyVersion }),
    "package/dist/version.json": JSON.stringify({ version: legacyVersion }),
    "package/dist/version.js": `export const TWINNY_VERSION = ${JSON.stringify(legacyVersion)};\n`
  });
  try {
    writeFileSync(path.join(directory, `codex-twinny-bridge-${legacyVersion}.tgz`), archive);
    const script = fileURLToPath(new URL("./发行渠道.mjs", import.meta.url));
    const result = spawnSync(process.execPath, [script, "verify", legacyVersion, directory], { encoding: "utf8" });
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /version metadata verified/);
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});
