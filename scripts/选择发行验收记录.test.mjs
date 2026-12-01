import { test } from "node:test";
import assert from "node:assert/strict";
import { platforms } from "./发行验收证明.mjs";
import { jobsForAttempt, selectRecords } from "./选择发行验收记录.mjs";

function fixture() {
  const version = "1.0.0-alpha.123.1", runId = "123", sourceSha = "a".repeat(40), repositoryId = 42;
  const job = (platform, attempt) => ({ name: `跨平台验收发行包 (${platform})`, run_attempt: attempt, status: "completed", conclusion: "success" });
  const artifact = (platform, attempt, id) => ({ id, name: `发行验收记录-${version}-${attempt}-${platform}`, expired: false,
    digest: `sha256:${"b".repeat(64)}`, workflow_run: { id: 123, head_sha: sourceSha, repository_id: repositoryId, head_repository_id: repositoryId } });
  return { version, runId, sourceSha, repositoryId, buildAttempt: "1", currentAttempt: "3",
    jobs: [...platforms.map(p => job(p, 1)), job(platforms[1], 2)],
    artifacts: [...platforms.map((p, i) => artifact(p, 1, i + 10)), artifact(platforms[1], 2, 20)] };
}

test("仅重跑签发或部分平台时选择各平台最近成功记录", () => {
  assert.deepEqual(selectRecords(fixture()), [10, 20, 12]);
});

test("按查询尝试号补全缺失字段并拒绝不一致的响应", () => {
  const x = fixture();
  const first = x.jobs.slice(0, 3).map(({ run_attempt, ...job }) => job);
  const second = [{ ...x.jobs[3] }];
  x.jobs = [...jobsForAttempt(first, 1), ...jobsForAttempt(second, 2)];
  assert.deepEqual(selectRecords(x), [10, 20, 12]);
  assert.throws(() => jobsForAttempt(second, 1), /does not match/);
  assert.throws(() => jobsForAttempt([null], 1), /does not match/);
});

test("第二次平台重跑缺少尝试号时仍选择第二次验收记录", () => {
  const x = fixture();
  const first = x.jobs.slice(0, 3).map(({ run_attempt, ...job }) => job);
  const second = x.jobs.slice(3).map(({ run_attempt, ...job }) => job);
  x.jobs = [...jobsForAttempt(first, 1), ...jobsForAttempt(second, 2)];
  assert.deepEqual(selectRecords(x), [10, 20, 12]);
});

test("第二次平台任务失败且缺少尝试号时不得回退旧成功记录", () => {
  const x = fixture();
  const first = x.jobs.slice(0, 3).map(({ run_attempt, ...job }) => job);
  const second = x.jobs.slice(3).map(({ run_attempt, ...job }) => ({ ...job, conclusion: "failure" }));
  x.jobs = [...jobsForAttempt(first, 1), ...jobsForAttempt(second, 2)];
  assert.throws(() => selectRecords(x), /Latest acceptance job did not succeed/);
});

test("最近平台任务失败、重复、缺失或未完成时拒绝旧成功记录", () => {
  for (const mutate of [
    x => { x.jobs[3].conclusion = "failure"; },
    x => { x.jobs[3].status = "in_progress"; },
    x => { x.jobs.push({ ...x.jobs[3] }); },
    x => { x.jobs = x.jobs.filter(j => !j.name.includes("ubuntu")); }
  ]) {
    const x = fixture(); mutate(x); assert.throws(() => selectRecords(x));
  }
});

test("拒绝缺失、重复、过期或来源不符的验收记录", () => {
  for (const mutate of [
    x => { x.artifacts.pop(); },
    x => { x.artifacts.push({ ...x.artifacts[3] }); },
    x => { x.artifacts[3].expired = true; },
    x => { x.artifacts[3].workflow_run.head_sha = "c".repeat(40); },
    x => { x.artifacts[3].workflow_run.repository_id = 43; },
    x => { x.artifacts[3].workflow_run.id = 124; },
    x => { x.artifacts[3].digest = "invalid"; }
  ]) {
    const x = fixture(); mutate(x); assert.throws(() => selectRecords(x));
  }
});
