import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { assertStableUpgrade, checkNpm, checkRelease, readArtifact, releasePolicy } from "./release-channels.mjs";

const version = "0.1.3-alpha.123.1";
const bytes = Buffer.from("release archive");
const sums = Buffer.from("checksums");
const hash = (value, algorithm, encoding = "hex") => createHash(algorithm).update(value).digest(encoding);
const metadata = { name: "codex-twinny-bridge", version, dist: {
  integrity: `sha512-${hash(bytes, "sha512", "base64")}`,
  tarball: "https://registry.example/package.tgz"
} };
const fetchWith = (meta, archive = bytes) => async (url) => url.endsWith("package.tgz")
  ? new Response(archive) : new Response(JSON.stringify(meta), { headers: { "content-type": "application/json" } });

test("stable and alpha releases use distinct channels", () => {
  assert.deepEqual(releasePolicy("1.2.3"), { kind: "stable", npmTag: "latest", prerelease: false });
  assert.deepEqual(releasePolicy(version), { kind: "alpha", npmTag: "next", prerelease: true });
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
  const release = { tag_name: `v${version}`, prerelease: true, draft: false, assets: [
    { name: "package.tgz", state: "uploaded", digest: `sha256:${hash(bytes, "sha256")}` }
  ] };
  assert.deepEqual(checkRelease(release, version, files), ["SHA256SUMS"]);
  assert.deepEqual(checkRelease({ ...release, assets: [...release.assets, { name: "SHA256SUMS", state: "uploaded", digest: `sha256:${hash(sums, "sha256")}` }] }, version, files), []);
  assert.throws(() => checkRelease({ ...release, assets: [{ ...release.assets[0], digest: "sha256:wrong" }] }, version, files), /hash/);
  assert.throws(() => checkRelease({ ...release, assets: [...release.assets, release.assets[0]] }, version, files), /Duplicate/);
  assert.throws(() => checkRelease({ ...release, draft: true }, version, files), /identity/);
  assert.deepEqual(checkRelease({ ...release, tag_name: "v1.2.3", prerelease: false }, "1.2.3", files), ["SHA256SUMS"]);
  assert.throws(() => checkRelease({ ...release, tag_name: "v1.2.3" }, "1.2.3", files), /identity/);
  assert.throws(() => checkRelease({ ...release, tag_name: "v1.2.3", prerelease: false, assets: [{ ...release.assets[0], digest: "sha256:wrong" }] }, "1.2.3", files), /hash/);
});
