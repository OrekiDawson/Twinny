import { test } from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { spawnSync } from "node:child_process";
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parse } from "yaml";
import { validateRecovery } from "./核验发行恢复.mjs";

function fixture() {
  const sha = "a".repeat(40), repositoryId = 42, runId = "123", attempt = "1", version = "0.1.3-alpha.123.1";
  return {
    sha, repositoryId, runId, attempt, version, baseVersion: "0.1.2",
    run: { id: 123, event: "push", head_branch: "main", path: ".github/workflows/release.yml", status: "completed", run_attempt: 2, head_sha: sha, repository: { id: repositoryId }, head_repository: { id: repositoryId } },
    jobs: ["构建并验收发行包", ...["ubuntu-latest", "macos-latest", "windows-latest"].map(os => `跨平台验收发行包 (${os})`), "创建发行标签"].map(name => ({ name, status: "completed", conclusion: "success", run_attempt: 1 })),
    artifacts: [{ id: 55, name: `release-${version}`, expired: false, digest: `sha256:${"b".repeat(64)}`, workflow_run: { id: 123, head_sha: sha, repository_id: repositoryId, head_repository_id: repositoryId } }],
    tag: { object: { type: "commit", sha } }
  };
}

test("接受可信运行的原始 Alpha 产物", () => {
  assert.deepEqual(validateRecovery(fixture()), { artifactId: 55, digest: "b".repeat(64), sha: "a".repeat(40), version: "0.1.3-alpha.123.1", lastAttempt: 2 });
});

test("接受当前版本规则生成的 Alpha 并拒绝不同尝试及 RC", () => {
  const input = fixture();
  input.baseVersion = "1.0.0";
  input.version = "1.0.0-alpha.1230001";
  input.artifacts[0].name = `release-${input.version}`;
  assert.equal(validateRecovery(input).version, input.version);
  input.version = "1.0.0-alpha.1230002";
  assert.throws(() => validateRecovery(input), /Version does not match/);
  input.version = "1.0.0-rc.1230001";
  assert.throws(() => validateRecovery(input), /Version does not match/);
});

test("使用查询的尝试号处理未返回 run_attempt 的历史任务", () => {
  const input = fixture();
  input.attempt = "2";
  input.version = "0.1.3-alpha.123.2";
  input.artifacts[0].name = `release-${input.version}`;
  input.jobs = input.jobs.map(({ run_attempt, ...job }) => job);
  assert.equal(validateRecovery(input).artifactId, 55);
  input.jobs[0].conclusion = "failure";
  assert.throws(() => validateRecovery(input), /Required job did not succeed/);
});

test("恢复入口只接受指定尝试的任务响应", { skip: process.platform === "win32" }, () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), "twinny recovery entry "));
  try {
    const input = fixture();
    input.attempt = "2";
    input.version = "0.1.3-alpha.123.2";
    input.artifacts[0].name = `release-${input.version}`;
    input.jobs = input.jobs.map(({ run_attempt, ...job }) => job);
    const fixturePath = path.join(dir, "模拟运行数据.json");
    const callsPath = path.join(dir, "接口调用记录.log");
    const outputPath = path.join(dir, "output");
    const preload = path.join(dir, "模拟接口.mjs");
    const git = path.join(dir, "git");
    writeFileSync(fixturePath, JSON.stringify(input));
    writeFileSync(outputPath, "");
    writeFileSync(git, '#!/bin/sh\ncase "$1" in merge-base) exit 0;; show) printf \'{"version":"0.1.2"}\';; *) exit 1;; esac\n', { mode: 0o755 });
    writeFileSync(preload, `import { appendFileSync, readFileSync } from "node:fs";
globalThis.fetch = async (url) => {
  const path = new URL(url).pathname;
  appendFileSync(process.env.TEST_CALLS, path + "\\n");
  const f = JSON.parse(readFileSync(process.env.TEST_FIXTURE, "utf8"));
  const prefix = "/repos/OrekiDawson/codex-twinny-bridge/";
  const routes = {
    [prefix + "actions/runs/123"]: f.run,
    [prefix + "actions/runs/123/attempts/2/jobs"]: { jobs: f.jobs },
    [prefix + "actions/runs/123/artifacts"]: { artifacts: f.artifacts },
    [prefix + "git/ref/tags/v0.1.3-alpha.123.2"]: f.tag
  };
  if (!(path in routes)) throw new Error("Unexpected API path: " + path);
  return { ok: true, json: async () => routes[path] };
};\n`);
    const run = () => spawnSync(process.execPath, ["--import", preload, fileURLToPath(new URL("./核验发行恢复.mjs", import.meta.url))], {
      cwd: fileURLToPath(new URL("..", import.meta.url)), encoding: "utf8",
      env: { ...process.env, NODE_OPTIONS: "", PATH: `${dir}${path.delimiter}${process.env.PATH}`,
        TEST_CALLS: callsPath, TEST_FIXTURE: fixturePath, GITHUB_OUTPUT: outputPath,
        SOURCE_RUN_ID: "123", SOURCE_ATTEMPT: "2", RELEASE_VERSION: input.version, GITHUB_REPOSITORY_ID: "42" }
    });
    const success = run();
    assert.equal(success.status, 0, success.stderr);
    const calls = readFileSync(callsPath, "utf8").trim().split("\n");
    assert.ok(calls.includes("/repos/OrekiDawson/codex-twinny-bridge/actions/runs/123/attempts/2/jobs"));
    assert.ok(!calls.includes("/repos/OrekiDawson/codex-twinny-bridge/actions/runs/123/jobs"));
    assert.match(readFileSync(outputPath, "utf8"), /artifactId=55/);
    input.jobs[0].conclusion = "failure";
    writeFileSync(fixturePath, JSON.stringify(input));
    writeFileSync(outputPath, "");
    const failed = run();
    assert.notEqual(failed.status, 0);
    assert.match(failed.stderr, /Required job did not succeed/);
    assert.equal(readFileSync(outputPath, "utf8"), "");
  } finally { rmSync(dir, { recursive: true, force: true }); }
});

test("拒绝不可信来源、版本和标签", () => {
  for (const mutate of [
    x => { x.run.event = "pull_request"; }, x => { x.run.head_branch = "other"; },
    x => { x.run.path = ".github/workflows/other.yml"; }, x => { x.run.status = "in_progress"; },
    x => { x.run.run_attempt = 0; }, x => { delete x.run.run_attempt; },
    x => { x.run.head_repository.id = 9; }, x => { x.version = "0.1.3-alpha.123.2"; },
    x => { x.tag.object.sha = "c".repeat(40); }, x => { x.tag.object.type = "tag"; }
  ]) { const input = fixture(); mutate(input); assert.throws(() => validateRecovery(input)); }
});

test("拒绝缺失、失败、重复或不同尝试的验收任务", () => {
  for (const mutate of [
    x => { x.jobs.pop(); }, x => { x.jobs[2].conclusion = "failure"; },
    x => { x.jobs[1].run_attempt = 2; }, x => { x.jobs.push({ ...x.jobs[0] }); }
  ]) { const input = fixture(); mutate(input); assert.throws(() => validateRecovery(input)); }
});

test("拒绝过期、重复、来源不符或缺少摘要的产物", () => {
  for (const mutate of [
    x => { x.artifacts[0].expired = true; }, x => { x.artifacts.push({ ...x.artifacts[0] }); },
    x => { x.artifacts[0].workflow_run.id = 456; }, x => { x.artifacts[0].workflow_run.head_sha = "c".repeat(40); },
    x => { x.artifacts[0].digest = null; }, x => { x.artifacts[0].name = "other"; }
  ]) { const input = fixture(); mutate(input); assert.throws(() => validateRecovery(input)); }
});

function assertRecoveryGate({ jobs }) {
  const recovery = jobs.recovery;
  assert.equal(recovery["continue-on-error"], undefined);
  const gate = recovery.steps.find(step => step.name === "等待来源证明和标签保护");
  const contentCheck = recovery.steps.find(step => step.name === "核验原始发行包内容");
  assert.ok(contentCheck);
  assert.ok(recovery.steps.indexOf(contentCheck) < recovery.steps.indexOf(gate));
  assert.equal(contentCheck.if, undefined);
  assert.equal(contentCheck["continue-on-error"], undefined);
  assert.match(contentCheck.run, /sha256sum -c/);
  assert.match(contentCheck.run, /release-artifact-check\.mjs/);
  assert.ok(gate);
  assert.equal(gate.if, undefined);
  assert.equal(gate["continue-on-error"], undefined);
  assert.match(gate.run, /原始构建来源证明/);
  assert.match(gate.run, /发行标签不可变保护/);
  assert.match(gate.run, /各平台验收的产物 ID 与摘要绑定/);
  assert.match(gate.run, /(?:^|\n)exit 1\s*$/);
  assert.equal(jobs["recovery-npm"].needs, "recovery");
  assert.deepEqual(jobs["recovery-github"].needs, ["recovery", "recovery-npm"]);
  assert.equal(jobs["recovery-npm"].if, undefined);
  assert.equal(jobs["recovery-github"].if, undefined);
}

test("历史补发在保护措施完成前保持关闭", () => {
  const workflow = parse(readFileSync(new URL("../.github/workflows/release.yml", import.meta.url), "utf8"));
  assertRecoveryGate(workflow);
  for (const mutate of [
    jobs => { jobs.recovery["continue-on-error"] = true; },
    jobs => { jobs.recovery.steps.find(step => step.name === "等待来源证明和标签保护")["continue-on-error"] = true; },
    jobs => { jobs.recovery.steps.find(step => step.name === "等待来源证明和标签保护").if = "${{ false }}"; },
    jobs => { jobs["recovery-npm"].if = "${{ always() }}"; },
    jobs => { jobs["recovery-github"].if = "${{ always() }}"; }
  ]) {
    const changed = structuredClone(workflow);
    mutate(changed.jobs);
    assert.throws(() => assertRecoveryGate(changed));
  }
});

test("手动发行保留 RC、稳定版和互斥的历史补发入口", () => {
  const workflow = parse(readFileSync(new URL("../.github/workflows/release.yml", import.meta.url), "utf8"));
  const inputs = workflow.on.workflow_dispatch.inputs;
  assert.deepEqual(inputs.channel.options, ["rc", "stable"]);
  for (const name of ["source_run_id", "source_attempt", "source_version"]) {
    assert.equal(inputs[name].required, false);
    assert.match(workflow.jobs.build.if, new RegExp(`inputs\\.${name} == ''`));
    assert.match(workflow.jobs.recovery.if, new RegExp(`inputs\\.${name} != ''`));
  }
  assertRecoveryGate(workflow);
});

test("实际归档校验步骤拒绝错误的 ZIP 和包内摘要", { skip: process.platform !== "linux" }, () => {
  const dir = mkdtempSync(path.join(os.tmpdir(), "twinny-recovery-test-"));
  try {
    const version = "0.1.3-alpha.123.1";
    const archive = `codex-twinny-bridge-${version}.tgz`;
    const hash = bytes => createHash("sha256").update(bytes).digest("hex");
    const bytes = Buffer.from("release archive fixture");
    const zip = path.join(dir, "source.zip");
    writeFileSync(path.join(dir, archive), bytes);
    writeFileSync(path.join(dir, "SHA256SUMS"), `${hash(bytes)}  ${archive}\n`);
    const makeZip = () => {
      rmSync(zip, { force: true });
      const result = spawnSync("zip", ["-q", zip, archive, "SHA256SUMS"], { cwd: dir, encoding: "utf8" });
      assert.equal(result.status, 0, result.stderr);
      return hash(readFileSync(zip));
    };
    const gh = path.join(dir, "gh");
    writeFileSync(gh, '#!/bin/sh\nexec cat "$FIXTURE_ZIP"\n');
    chmodSync(gh, 0o755);
    const workflow = parse(readFileSync(new URL("../.github/workflows/release.yml", import.meta.url), "utf8"));
    const step = workflow.jobs.recovery.steps.find(item => item.name === "核验原始发行包内容");
    const run = digest => spawnSync("bash", ["-c", step.run], {
      cwd: fileURLToPath(new URL("..", import.meta.url)),
      encoding: "utf8",
      env: { ...process.env, LC_ALL: "C", PATH: `${dir}:${process.env.PATH}`, FIXTURE_ZIP: zip, RUNNER_TEMP: dir,
        GITHUB_REPOSITORY: "example/repo", ARTIFACT_ID: "55", ARTIFACT_DIGEST: digest, RELEASE_VERSION: version }
    });
    const digest = makeZip();
    const valid = run(digest);
    assert.equal(valid.status, 0, valid.stderr);
    const wrongZip = run("0".repeat(64));
    assert.notEqual(wrongZip.status, 0);
    assert.match(wrongZip.stderr, /FAILED|did NOT match/);
    writeFileSync(path.join(dir, "SHA256SUMS"), `${"0".repeat(64)}  ${archive}\n`);
    const wrongPackage = run(makeZip());
    assert.notEqual(wrongPackage.status, 0);
    assert.match(wrongPackage.stderr, /Local SHA256SUMS mismatch/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
