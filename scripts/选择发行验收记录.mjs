import { appendFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { platforms } from "./发行验收证明.mjs";

export function jobsForAttempt(jobs, attempt) {
  if (!Number.isSafeInteger(attempt) || attempt < 1 || !Array.isArray(jobs)) throw new Error("Invalid job attempt");
  return jobs.map(job => {
    if (!job || typeof job !== "object" || (job.run_attempt !== undefined && job.run_attempt !== attempt)) {
      throw new Error("Job attempt does not match queried attempt");
    }
    return { ...job, run_attempt: attempt };
  });
}

export function selectRecords({ jobs, artifacts, version, runId, sourceSha, repositoryId, buildAttempt, currentAttempt }) {
  if (!/^[1-9]\d*$/.test(runId) || !/^[1-9]\d*$/.test(buildAttempt) || !/^[1-9]\d*$/.test(currentAttempt) ||
      !/^[a-f0-9]{40}$/.test(sourceSha) || !Number.isSafeInteger(repositoryId) || repositoryId <= 0 ||
      !Number.isSafeInteger(Number(buildAttempt)) || !Number.isSafeInteger(Number(currentAttempt)) ||
      Number(buildAttempt) > Number(currentAttempt)) throw new Error("Invalid acceptance selection identity");
  return platforms.map(platform => {
    const name = `跨平台验收发行包 (${platform})`;
    const candidates = jobs.filter(job => job.name === name && Number.isSafeInteger(job.run_attempt) &&
      job.run_attempt >= Number(buildAttempt) && job.run_attempt <= Number(currentAttempt));
    if (!candidates.length) throw new Error(`Missing acceptance job: ${name}`);
    const latest = Math.max(...candidates.map(job => job.run_attempt));
    const selected = candidates.filter(job => job.run_attempt === latest);
    if (selected.length !== 1 || selected[0].status !== "completed" || selected[0].conclusion !== "success") {
      throw new Error(`Latest acceptance job did not succeed: ${name}`);
    }
    const artifactName = `发行验收记录-${version}-${latest}-${platform}`;
    const matches = artifacts.filter(item => item.name === artifactName);
    if (matches.length !== 1) throw new Error(`Missing or duplicate acceptance artifact: ${platform}`);
    const item = matches[0];
    if (item.expired || !Number.isSafeInteger(item.id) || item.id <= 0 ||
        !/^sha256:[a-f0-9]{64}$/.test(item.digest ?? "") || String(item.workflow_run?.id) !== runId ||
        item.workflow_run.head_sha !== sourceSha || item.workflow_run.repository_id !== repositoryId ||
        item.workflow_run.head_repository_id !== repositoryId) throw new Error(`Invalid acceptance artifact: ${platform}`);
    return item.id;
  });
}

async function pages(endpoint, key) {
  const items = [];
  for (let page = 1; ; page++) {
    const response = await fetch(`https://api.github.com/repos/OrekiDawson/codex-twinny-bridge/${endpoint}?per_page=100&page=${page}`, {
      headers: { Authorization: `Bearer ${process.env.GH_TOKEN}`, Accept: "application/vnd.github+json", "User-Agent": "twinny-release-acceptance", "X-GitHub-Api-Version": "2022-11-28" },
      signal: AbortSignal.timeout(30_000)
    });
    if (!response.ok) throw new Error(`GitHub API failed: ${response.status}`);
    const data = await response.json();
    if (!Array.isArray(data[key])) throw new Error(`Invalid ${key} response`);
    items.push(...data[key]);
    if (data[key].length < 100) return items;
  }
}

async function main() {
  const { RELEASE_VERSION: version, GITHUB_RUN_ID: runId, GITHUB_SHA: sourceSha, GITHUB_REPOSITORY_ID,
    BUILD_ATTEMPT: buildAttempt, GITHUB_RUN_ATTEMPT: currentAttempt } = process.env;
  if (process.env.GITHUB_REPOSITORY !== "OrekiDawson/codex-twinny-bridge" || !/^[1-9]\d*$/.test(runId ?? "") ||
      !/^[1-9]\d*$/.test(buildAttempt ?? "") || !/^[1-9]\d*$/.test(currentAttempt ?? "") ||
      !Number.isSafeInteger(Number(buildAttempt)) || !Number.isSafeInteger(Number(currentAttempt)) ||
      Number(buildAttempt) > Number(currentAttempt) || Number(currentAttempt) - Number(buildAttempt) > 100) throw new Error("Invalid run identity");
  const attempts = Array.from({ length: Number(currentAttempt) - Number(buildAttempt) + 1 }, (_, i) => Number(buildAttempt) + i);
  const [allJobs, artifacts] = await Promise.all([
    Promise.all(attempts.map(async attempt => jobsForAttempt(await pages(`actions/runs/${runId}/attempts/${attempt}/jobs`, "jobs"), attempt))),
    pages(`actions/runs/${runId}/artifacts`, "artifacts")
  ]);
  const ids = selectRecords({ jobs: allJobs.flat(), artifacts, version, runId, sourceSha,
    repositoryId: Number(GITHUB_REPOSITORY_ID), buildAttempt, currentAttempt });
  appendFileSync(process.env.GITHUB_OUTPUT, `ids=${ids.join(",")}\n`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main().catch(error => { console.error(error); process.exitCode = 1; });
