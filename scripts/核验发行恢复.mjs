import { execFileSync } from "node:child_process";
import { appendFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { prereleaseVersion } from "./生成Alpha版本.mjs";
import { jobsForAttempt } from "./选择发行验收记录.mjs";

const repo = "OrekiDawson/codex-twinny-bridge";
const requiredJobs = ["构建并验收发行包", ...["ubuntu-latest", "macos-latest", "windows-latest"].map(os => `跨平台验收发行包 (${os})`), "创建发行标签"];

// Historical runs incremented the patch and used two numeric identifiers.
// Keep their identity distinct from the current prerelease allocation scheme.
function legacyAlphaVersion(base, runId, attempt) {
  const match = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.exec(base);
  if (!match) throw new Error("Invalid original package version");
  return `${match[1]}.${match[2]}.${BigInt(match[3]) + 1n}-alpha.${runId}.${attempt}`;
}

export function validateRecovery({ run, jobs, artifacts, tag, version, runId, attempt, baseVersion, repositoryId }) {
  if (!/^[1-9]\d*$/.test(runId) || !/^[1-9]\d*$/.test(attempt)) throw new Error("Invalid run ID or attempt");
  const legacy = version === legacyAlphaVersion(baseVersion, runId, attempt);
  const current = Number(attempt) < 10000 && version === prereleaseVersion(baseVersion, "alpha", runId, attempt);
  if (!legacy && !current) throw new Error("Version does not match original run and attempt");
  if (String(run.id) !== runId || run.event !== "push" || run.head_branch !== "main" || run.path !== ".github/workflows/release.yml" || run.status !== "completed" || run.repository?.id !== repositoryId || run.head_repository?.id !== repositoryId || !/^[a-f0-9]{40}$/.test(run.head_sha) || !Number.isSafeInteger(run.run_attempt) || run.run_attempt < Number(attempt)) throw new Error("Untrusted source run");
  const queriedJobs = jobsForAttempt(jobs, Number(attempt));
  for (const name of requiredJobs) {
    const matches = queriedJobs.filter(job => job.name === name);
    if (matches.length !== 1 || matches[0].status !== "completed" || matches[0].conclusion !== "success" || String(matches[0].run_attempt) !== attempt) throw new Error(`Required job did not succeed: ${name}`);
  }
  if (tag?.object?.type !== "commit" || tag.object.sha !== run.head_sha) throw new Error("Release tag does not point directly to source commit");
  const matches = artifacts.filter(item => item.name === `release-${version}`);
  if (matches.length !== 1) throw new Error("Expected exactly one original artifact");
  const artifact = matches[0];
  if (artifact.expired || !Number.isSafeInteger(artifact.id) || artifact.id <= 0 || !/^sha256:[a-f0-9]{64}$/.test(artifact.digest ?? "") || String(artifact.workflow_run?.id) !== runId || artifact.workflow_run.head_sha !== run.head_sha || artifact.workflow_run.repository_id !== repositoryId || artifact.workflow_run.head_repository_id !== repositoryId) throw new Error("Invalid artifact provenance or digest");
  return { artifactId: artifact.id, digest: artifact.digest.slice(7), sha: run.head_sha, version, lastAttempt: run.run_attempt };
}

async function api(endpoint) {
  const response = await fetch(`https://api.github.com/repos/${repo}/${endpoint}`, { headers: { Authorization: `Bearer ${process.env.GH_TOKEN}`, Accept: "application/vnd.github+json", "User-Agent": "twinny-release-recovery", "X-GitHub-Api-Version": "2022-11-28" }, signal: AbortSignal.timeout(30000) });
  if (!response.ok) throw new Error(`GitHub API failed: ${endpoint}: ${response.status}`);
  return response.json();
}

async function pages(endpoint, key) {
  const result = [];
  for (let page = 1; ; page++) {
    const data = await api(`${endpoint}${endpoint.includes("?") ? "&" : "?"}per_page=100&page=${page}`);
    if (!Array.isArray(data[key])) throw new Error(`Invalid ${key} response`);
    result.push(...data[key]);
    if (data[key].length < 100) return result;
  }
}

async function main() {
  const { SOURCE_RUN_ID: runId = "", SOURCE_ATTEMPT: attempt = "", RELEASE_VERSION: version = "", GITHUB_REPOSITORY_ID: repositoryId } = process.env;
  if (!/^[1-9]\d*$/.test(runId) || !/^[1-9]\d*$/.test(attempt) || !/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)-alpha\.[1-9]\d*(?:\.[1-9]\d*)?$/.test(version)) throw new Error("Invalid recovery inputs");
  const [run, jobs, artifacts, tag] = await Promise.all([api(`actions/runs/${runId}`), pages(`actions/runs/${runId}/attempts/${attempt}/jobs`, "jobs"), pages(`actions/runs/${runId}/artifacts`, "artifacts"), api(`git/ref/tags/v${version}`)]);
  if (!/^[a-f0-9]{40}$/.test(run.head_sha ?? "")) throw new Error("Invalid source commit");
  execFileSync("git", ["merge-base", "--is-ancestor", run.head_sha, "HEAD"]);
  const manifest = JSON.parse(execFileSync("git", ["show", `${run.head_sha}:package.json`], { encoding: "utf8" }));
  const verified = validateRecovery({ run, jobs, artifacts, tag, version, runId, attempt, baseVersion: manifest.version, repositoryId: Number(repositoryId) });
  appendFileSync(process.env.GITHUB_OUTPUT, Object.entries(verified).map(([key, value]) => `${key}=${value}\n`).join(""));
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main().catch(error => { console.error(error); process.exitCode = 1; });
