import { test } from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parse } from "yaml";
import { acceptanceRecord, expectedMetadata, platforms, verifyAttestation, verifyBuildAttestation, verifyPackage, verifyRecords } from "./发行验收证明.mjs";

const bytes = Buffer.from("original package");
const env = {
  RELEASE_VERSION: "0.1.3-alpha.123.1", ARCHIVE_SHA256: createHash("sha256").update(bytes).digest("hex"),
  ARTIFACT_ID: "55", ARTIFACT_DIGEST: "b".repeat(64), GITHUB_RUN_ID: "123", SOURCE_ATTEMPT: "1",
  GITHUB_SHA: "a".repeat(40), GITHUB_REPOSITORY: "OrekiDawson/codex-twinny-bridge"
};

test("三个平台记录必须绑定同一运行、尝试、原始产物和包摘要", () => {
  const records = platforms.map(platform => acceptanceRecord({ ...env, ACCEPTANCE_OS: platform }));
  assert.deepEqual(verifyRecords(records, expectedMetadata(env)).platforms, platforms);
  assert.throws(() => verifyRecords(records.slice(1), expectedMetadata(env)));
  assert.throws(() => verifyRecords([records[0], records[0], records[2]], expectedMetadata(env)));
  for (const key of Object.keys(expectedMetadata(env))) {
    const changed = structuredClone(records);
    changed[1][key] = "invalid";
    assert.throws(() => verifyRecords(changed, expectedMetadata(env)), key);
  }
  assert.throws(() => acceptanceRecord({ ...env, ACCEPTANCE_OS: "other" }));
  assert.equal(expectedMetadata({ ...env, GITHUB_RUN_ATTEMPT: "2" }).attempt, "1");
});

test("包内容与构建摘要不一致时失败", () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), "twinny-proof-"));
  try {
    const file = path.join(dir, `codex-twinny-bridge-${env.RELEASE_VERSION}.tgz`);
    writeFileSync(file, bytes);
    verifyPackage(env, dir);
    writeFileSync(file, "changed");
    assert.throws(() => verifyPackage(env, dir), /differs/);
  } finally { rmSync(dir, { recursive: true, force: true }); }
});

test("签名核验结果必须包含当前运行的完整验收声明", () => {
  const expected = expectedMetadata(env);
  const results = [{ verificationResult: { statement: { predicate: { ...expected, platforms } } } }];
  verifyAttestation(results, expected);
  assert.throws(() => verifyAttestation([], expected));
  for (const key of [...Object.keys(expected), "platforms"]) {
    const changed = structuredClone(results);
    changed[0].verificationResult.statement.predicate[key] = "invalid";
    assert.throws(() => verifyAttestation(changed, expected));
  }
});

test("构建签名必须绑定原运行及有效签发尝试", () => {
  const source = { ...env, SOURCE_RUN_ID: "123", SOURCE_LAST_ATTEMPT: "3" };
  const result = attempt => [{ verificationResult: { statement: {
    predicateType: "https://slsa.dev/provenance/v1",
    predicate: { runDetails: { metadata: { invocationId: `https://github.com/${env.GITHUB_REPOSITORY}/actions/runs/123/attempts/${attempt}` } } }
  } } }];
  verifyBuildAttestation(result("1"), source);
  verifyBuildAttestation(result("3"), source);
  for (const attempt of ["0", "4", "2/extra", "02"]) assert.throws(() => verifyBuildAttestation(result(attempt), source));
  const otherRun = result("2");
  otherRun[0].verificationResult.statement.predicate.runDetails.metadata.invocationId = `https://github.com/${env.GITHUB_REPOSITORY}/actions/runs/999/attempts/2`;
  assert.throws(() => verifyBuildAttestation(otherRun, source));
  assert.throws(() => verifyBuildAttestation(result("1"), { ...source, SOURCE_ATTEMPT: "2" }));
  assert.throws(() => verifyBuildAttestation(result("1"), { ...source, SOURCE_LAST_ATTEMPT: "0" }));
});

test("历史包必须通过签名核验并匹配原运行与验收产物", { skip: process.platform === "win32" }, () => {
  const { jobs } = parse(readFileSync(new URL("../.github/workflows/release.yml", import.meta.url), "utf8"));
  const step = jobs.recovery.steps.find(item => item.name === "核验原始构建和验收签名");
  assert.ok(step);
  const dir = mkdtempSync(path.join(os.tmpdir(), "twinny recovery proof "));
  try {
    const bin = path.join(dir, "bin"), artifact = path.join(dir, "recovery-artifact"), proof = path.join(dir, "模拟验收签名结果.json"), log = path.join(dir, "gh调用记录.log");
    mkdirSync(bin); mkdirSync(artifact);
    writeFileSync(path.join(artifact, `codex-twinny-bridge-${env.RELEASE_VERSION}.tgz`), bytes);
    writeFileSync(path.join(bin, "gh"), '#!/bin/sh\nfirst=0\n[ -s "$TEST_LOG" ] || first=1\nprintf "%s\\n" "$*" >> "$TEST_LOG"\ncase " $* " in *" --predicate-type "*) cat "$TEST_PROOF";; *) cat "$TEST_BUILD_PROOF";; esac\n[ "$TEST_GH_FAIL" != 1 ] || [ "$first" != 1 ] || exit 1\n', { mode: 0o755 });
    const expected = expectedMetadata(env);
    const buildProof = path.join(dir, "模拟构建签名结果.json");
    writeFileSync(buildProof, JSON.stringify([{ verificationResult: { statement: { predicateType: "https://slsa.dev/provenance/v1", predicate: { runDetails: { metadata: { invocationId: `https://github.com/${env.GITHUB_REPOSITORY}/actions/runs/123/attempts/1` } } } } } }]));
    const results = [{ verificationResult: { statement: { predicate: { ...expected, platforms } } } }];
    writeFileSync(proof, JSON.stringify(results));
    const testEnv = { ...process.env, ...env, RUNNER_TEMP: dir, PATH: `${bin}${path.delimiter}${process.env.PATH}`,
      SOURCE_SHA: env.GITHUB_SHA, SOURCE_RUN_ID: env.GITHUB_RUN_ID, SOURCE_LAST_ATTEMPT: "1", TEST_BUILD_PROOF: buildProof, TEST_PROOF: proof, TEST_LOG: log };
    const run = (extra, script = step.run) => spawnSync("bash", ["-c", script], {
      cwd: fileURLToPath(new URL("..", import.meta.url)), env: { ...testEnv, ...extra }, encoding: "utf8"
    });
    assert.equal(run({}).status, 0);
    const calls = readFileSync(log, "utf8").trim().split("\n");
    assert.equal(calls.length, 2);
    for (const call of calls) {
      assert.ok(call.includes(`--source-digest ${env.GITHUB_SHA}`));
      assert.ok(call.includes("--source-ref refs/heads/main"));
      assert.ok(call.includes("--signer-workflow github.com/OrekiDawson/codex-twinny-bridge/.github/workflows/release.yml"));
      assert.ok(call.includes("--deny-self-hosted-runners"));
    }
    assert.ok(calls[1].includes("--predicate-type https://github.com/OrekiDawson/codex-twinny-bridge/attestations/release-acceptance/v1"));
    results[0].verificationResult.statement.predicate.artifactId = "99";
    writeFileSync(proof, JSON.stringify(results));
    assert.notEqual(run({}).status, 0);
    results[0].verificationResult.statement.predicate.artifactId = env.ARTIFACT_ID;
    writeFileSync(proof, JSON.stringify(results));
    writeFileSync(log, "");
    assert.notEqual(run({ TEST_GH_FAIL: "1" }).status, 0);
    assert.equal(readFileSync(log, "utf8").trim().split("\n").length, 1);
    // Prove the test fails if the first verifier's error is ignored: the fake
    // verifier still emits a valid statement and subsequent verification succeeds.
    const nonFatal = step.run.replace('> "$RUNNER_TEMP/已核验构建签名.json"', '> "$RUNNER_TEMP/已核验构建签名.json" || true');
    assert.notEqual(nonFatal, step.run);
    writeFileSync(log, "");
    assert.equal(run({ TEST_GH_FAIL: "1" }, nonFatal).status, 0);
    assert.equal(readFileSync(log, "utf8").trim().split("\n").length, 2);
  } finally { rmSync(dir, { recursive: true, force: true }); }
});

test("验收及证明均为发布前置条件且使用固定产物", () => {
  const { jobs } = parse(readFileSync(new URL("../.github/workflows/release.yml", import.meta.url), "utf8"));
  assert.deepEqual(jobs.provenance.needs, ["build", "acceptance"]);
  assert.deepEqual(jobs.tag.needs, ["build", "acceptance", "provenance"]);
  assert.equal(jobs.provenance["continue-on-error"], undefined);
  assert.equal(jobs.provenance.if, undefined);
  assert.equal(jobs.tag.if, undefined);
  assert.equal(jobs.acceptance["continue-on-error"], undefined);
  assert.deepEqual(jobs.acceptance.strategy.matrix.os, platforms);
  for (const job of ["acceptance", "provenance", "npm", "github"]) {
    const download = jobs[job].steps.find(step => step.with?.["artifact-ids"]);
    assert.equal(download.with["artifact-ids"], "${{ needs.build.outputs.artifact_id }}");
    assert.equal(download.with["merge-multiple"], true);
  }
  const steps = jobs.acceptance.steps;
  assert.ok(steps.findIndex(step => step.name === "记录本平台验收") > steps.findIndex(step => step.name === "校验并离线安装、重复安装和卸载"));
  assert.equal(jobs.build.outputs.build_attempt, "${{ github.run_attempt }}");
  assert.equal(jobs.acceptance.steps.find(step => step.name === "记录本平台验收").env.SOURCE_ATTEMPT, "${{ needs.build.outputs.build_attempt }}");
  assert.equal(jobs.provenance.steps.find(step => step.with?.["artifact-ids"] === "${{ steps.acceptance_records.outputs.ids }}").with["merge-multiple"], true);
  for (const name of ["核验各平台记录与原包", "验证来源和验收签名"]) {
    assert.equal(jobs.provenance.steps.find(step => step.name === name).env.SOURCE_ATTEMPT, "${{ needs.build.outputs.build_attempt }}");
  }
  const attestations = jobs.provenance.steps.filter(step => step.uses?.startsWith("actions/attest@"));
  assert.equal(attestations.length, 2);
  assert.ok(attestations.some(step => step.with["predicate-path"] === "acceptance-predicate.json"));
  for (const step of jobs.provenance.steps) {
    assert.equal(step.if, undefined);
    assert.equal(step["continue-on-error"], undefined);
  }
  const verification = jobs.provenance.steps.find(step => step.name === "验证来源和验收签名");
  assert.match(verification.run, /gh attestation verify/);
  assert.match(verification.run, /verify-attestation/);
});
