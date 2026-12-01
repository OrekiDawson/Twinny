import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { parse } from "yaml";
import { validateRecovery } from "./核验发行恢复.mjs";

function fixture() {
  const sha = "a".repeat(40), repositoryId = 42, runId = "123", attempt = "1", version = "0.1.3-alpha.123.1";
  return {
    sha, repositoryId, runId, attempt, version, baseVersion: "0.1.2",
    run: { id: 123, event: "push", head_branch: "main", path: ".github/workflows/release.yml", status: "completed", head_sha: sha, repository: { id: repositoryId }, head_repository: { id: repositoryId } },
    jobs: ["构建并验收发行包", ...["ubuntu-latest", "macos-latest", "windows-latest"].map(os => `跨平台验收发行包 (${os})`), "创建发行标签"].map(name => ({ name, status: "completed", conclusion: "success", run_attempt: 1 })),
    artifacts: [{ id: 55, name: `release-${version}`, expired: false, digest: `sha256:${"b".repeat(64)}`, workflow_run: { id: 123, head_sha: sha, repository_id: repositoryId, head_repository_id: repositoryId } }],
    tag: { object: { type: "commit", sha } }
  };
}

test("接受可信运行的原始 Alpha 产物", () => {
  assert.deepEqual(validateRecovery(fixture()), { artifactId: 55, digest: "b".repeat(64), sha: "a".repeat(40), version: "0.1.3-alpha.123.1" });
});

test("拒绝不可信来源、版本和标签", () => {
  for (const mutate of [
    x => { x.run.event = "pull_request"; }, x => { x.run.head_branch = "other"; },
    x => { x.run.path = ".github/workflows/other.yml"; }, x => { x.run.status = "in_progress"; },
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
