import { spawn } from "node:child_process";
import fs from "node:fs/promises";
import { createWriteStream } from "node:fs";
import path from "node:path";
import { createHash, randomUUID } from "node:crypto";
import { createRequire } from "node:module";
import { execa } from "execa";
import { createRuntimePaths } from "../config/paths.js";
import {
  launchAgentLabelForHomeRandom,
  launchAgentPlistPathForLabel,
  launchAgentUsesEntrypoint,
  launchDaemonPlistPathForLabel
} from "../launchd/plist.js";
import { twinnyRunnerBinaryPath, twinnyRunnerDir } from "../platform/runner.js";
import { resolveManagedServiceKind, type ManagedServiceKind } from "../service/index.js";
import { systemdUserServicePathForHomeRandom } from "../systemd/install.js";
import { systemdUnitNameForHomeRandom } from "../systemd/unit.js";
import type { TwinnyConfig, UpgradeChannel } from "../types.js";
import { windowsTaskNameForHomeRandom, windowsTaskUsesEntrypoint } from "../windows/task.js";
import { compareTwinnyVersions, isExpectedTwinnyVersion, parseTwinnyVersion } from "./version.js";

type CommandRunner = typeof execa;

const DEFAULT_PACKAGE_NAME = "codex-twinny-bridge";
const DEFAULT_STARTUP_TIMEOUT_MS = 2 * 60 * 1000;
const DEFAULT_HELPER_DELAY_MS = 1_500;

export type TwinnyUpgradeDisabledReason =
  | "invalid-current-version"
  | "invalid-candidate-version"
  | "prerelease-on-stable-channel"
  | "missing-release";

export interface TwinnyUpgradeCheckResult {
  currentVersion: string;
  currentVersionValid: boolean;
  channel: UpgradeChannel;
  packageName: string;
  candidateVersion?: string;
  candidateVersionValid: boolean;
  candidateReleaseTime?: string;
  artifactUrl?: string;
  artifactSha256?: string;
  changelogUrl?: string;
  updateAvailable: boolean;
  comparison?: number;
  disabledReason?: TwinnyUpgradeDisabledReason;
}

export type TwinnyUpgradeScheduleResult =
  | { kind: "disabled"; check: TwinnyUpgradeCheckResult }
  | { kind: "no_update"; check: TwinnyUpgradeCheckResult }
  | {
      kind: "scheduled";
      check: TwinnyUpgradeCheckResult;
      targetVersion: string;
      preparedRunnerDir: string;
      helperScriptFile: string;
      helperLogFile: string;
      helperStatusFile: string;
    };

export interface TwinnyServiceRestartScheduleResult {
  kind: "scheduled";
  helperScriptFile: string;
  helperLogFile: string;
}

export interface CheckTwinnyUpgradeOptions {
  currentVersion: string;
  channel: UpgradeChannel;
  registry?: string;
  packageName?: string;
  runCommand?: CommandRunner;
  fetchImpl?: typeof fetch;
}

export interface PrepareTwinnyUpgradeOptions extends CheckTwinnyUpgradeOptions {
  config: TwinnyConfig;
  platform?: NodeJS.Platform;
  startupTimeoutMs?: number;
  helperDelayMs?: number;
  spawnHelper?: boolean;
  verifyManagedServiceUsesRunner?: boolean;
}

export interface ScheduleTwinnyServiceRestartOptions {
  config: TwinnyConfig;
  platform?: NodeJS.Platform;
  startupTimeoutMs?: number;
  helperDelayMs?: number;
  expectedVersion?: string;
  spawnHelper?: boolean;
}

interface HelperPayload {
  action: "restart" | "upgrade";
  home: string;
  runnerDir: string;
  runnerBinary: string;
  preparedRunnerDir?: string;
  sqliteDir: string;
  runtimeDir: string;
  lockFile: string;
  updateLockFile: string;
  lockModulePath: string;
  versionModulePath?: string;
  statusFile: string;
  sentinelFile: string;
  backupDir: string;
  targetVersion?: string;
  expectedVersion?: string;
  service: HelperServicePayload;
  initialDelayMs: number;
  startupTimeoutMs: number;
  logFile: string;
  helperStatusFile: string;
}

type HelperServicePayload =
  | {
      kind: "launchd";
      mode: "gui" | "daemon";
      label: string;
      plistPath: string;
      launchctlDomain: string;
      launchctlTarget: string;
    }
  | { kind: "systemd"; unitName: string }
  | { kind: "windows-task"; taskName: string };

export async function checkForTwinnyUpgrade(options: CheckTwinnyUpgradeOptions): Promise<TwinnyUpgradeCheckResult> {
  const packageName = options.packageName ?? DEFAULT_PACKAGE_NAME;
  const candidate = await readGitHubReleaseMetadata({
    channel: options.channel,
    packageName,
    fetchImpl: options.fetchImpl ?? fetch
  });
  const candidateVersion = candidate?.version;
  const currentVersionValid = isExpectedTwinnyVersion(options.currentVersion);
  const candidateVersionValid = candidateVersion ? isExpectedTwinnyVersion(candidateVersion) : false;
  const base = {
    currentVersion: options.currentVersion,
    currentVersionValid,
    channel: options.channel,
    packageName,
    ...(candidateVersion ? {
      candidateVersion,
      candidateReleaseTime: candidate.publishedAt,
      artifactUrl: candidate.artifactUrl,
      artifactSha256: candidate.artifactSha256,
      changelogUrl: twinnyChangelogUrl(candidateVersion)
    } : {}),
    candidateVersionValid
  };
  if (!candidateVersion) {
    return { ...base, updateAvailable: false, disabledReason: "missing-release" };
  }
  if (!currentVersionValid) {
    return { ...base, updateAvailable: false, disabledReason: "invalid-current-version" };
  }
  if (!candidateVersionValid) {
    return { ...base, updateAvailable: false, disabledReason: "invalid-candidate-version" };
  }
  if (options.channel === "stable" && parseTwinnyVersion(candidateVersion)?.prerelease) {
    return { ...base, updateAvailable: false, disabledReason: "prerelease-on-stable-channel" };
  }
  const comparison = compareTwinnyVersions(candidateVersion, options.currentVersion);
  return {
    ...base,
    updateAvailable: comparison !== undefined && comparison > 0,
    ...(comparison !== undefined ? { comparison } : {})
  };
}

export async function prepareAndScheduleTwinnyUpgrade(
  options: PrepareTwinnyUpgradeOptions
): Promise<TwinnyUpgradeScheduleResult> {
  const check = await checkForTwinnyUpgrade(options);
  if (check.disabledReason) {
    return { kind: "disabled", check };
  }
  if (!check.updateAvailable || !check.candidateVersion) {
    return { kind: "no_update", check };
  }
  const paths = createRuntimePaths(options.config.home);
  if (options.verifyManagedServiceUsesRunner !== false) {
    await 校验托管服务使用运行器(options.config, options.platform ?? process.platform);
  }
  const 已安装清单 = path.join(twinnyRunnerDir(paths.home), "node_modules", DEFAULT_PACKAGE_NAME, "package.json");
  const 已安装版本: unknown = JSON.parse(await fs.readFile(已安装清单, "utf8")).version;
  if (typeof 已安装版本 !== "string") throw new Error("无法确认已安装的 Twinny runner 版本");
  const 版本比较 = compareTwinnyVersions(check.candidateVersion, 已安装版本);
  if (版本比较 === undefined) throw new Error("已安装的 Twinny runner 版本无效");
  if (版本比较 <= 0) return { kind: "no_update", check: { ...check, updateAvailable: false, comparison: 版本比较 } };
  const runId = createRunId(check.candidateVersion);
  const downloadDir = path.join(paths.runtimeDir, "upgrade", `download-${runId}`);
  const preparedRunnerDir = path.join(downloadDir, "runner");
  await fs.rm(downloadDir, { recursive: true, force: true });
  await fs.mkdir(downloadDir, { recursive: true });
  if (!check.artifactUrl || !check.artifactSha256) {
    throw new Error("GitHub Release is missing a verified Twinny package asset");
  }
  await installTwinnyRunner({
    runnerDir: preparedRunnerDir,
    packageUrl: check.artifactUrl,
    expectedSha256: check.artifactSha256,
    registry: options.registry,
    runCommand: options.runCommand ?? execa,
    fetchImpl: options.fetchImpl ?? fetch
  });
  const scheduled = await scheduleHelper({
    action: "upgrade",
    config: options.config,
    platform: options.platform,
    preparedRunnerDir,
    targetVersion: check.candidateVersion,
    expectedVersion: check.candidateVersion,
    runId,
    startupTimeoutMs: options.startupTimeoutMs,
    helperDelayMs: options.helperDelayMs,
    spawnHelper: options.spawnHelper,
    verifyManagedServiceUsesRunner: options.verifyManagedServiceUsesRunner
  });
  return {
    kind: "scheduled",
    check,
    targetVersion: check.candidateVersion,
    preparedRunnerDir,
    helperScriptFile: scheduled.helperScriptFile,
    helperLogFile: scheduled.helperLogFile,
    helperStatusFile: scheduled.helperStatusFile
  };
}

export async function scheduleTwinnyServiceRestart(
  options: ScheduleTwinnyServiceRestartOptions
): Promise<TwinnyServiceRestartScheduleResult> {
  const runId = createRunId("restart");
  return {
    kind: "scheduled",
    ...(await scheduleHelper({
      action: "restart",
      config: options.config,
      platform: options.platform,
      expectedVersion: options.expectedVersion,
      runId,
      startupTimeoutMs: options.startupTimeoutMs,
      helperDelayMs: options.helperDelayMs,
      spawnHelper: options.spawnHelper
    }))
  };
}

export function twinnyChangelogUrl(version: string): string {
  const legacyVTags = new Set([
    "0.1.0",
    "0.1.1",
    "0.1.2",
    "0.1.3-alpha.46621190094.1",
    "0.1.3-alpha.46622803584.1",
    "0.1.4-alpha.46630942148.1",
    "0.1.4-alpha.46644477413.1",
    "1.0.0-alpha.466697613120001",
    "1.0.0-alpha.473223930770001",
    "1.0.0-alpha.473277009090001"
  ]);
  const tag = `${legacyVTags.has(version) ? "v" : ""}${encodeURIComponent(version)}`;
  return `https://github.com/OrekiDawson/codex-twinny-bridge/blob/${tag}/CHANGELOG.md`;
}

interface GitHubReleaseCandidate {
  version: string;
  publishedAt?: string;
  artifactUrl: string;
  artifactSha256: string;
}

async function readGitHubReleaseMetadata(options: {
  channel: UpgradeChannel;
  packageName: string;
  fetchImpl: typeof fetch;
}): Promise<GitHubReleaseCandidate | undefined> {
  let newest: GitHubReleaseCandidate | undefined;
  const headers = { Accept: "application/vnd.github+json", "User-Agent": "twinny-updater" };
  for (let page = 1; page <= 1000; page += 1) {
    const response = await options.fetchImpl(
      `https://api.github.com/repos/OrekiDawson/codex-twinny-bridge/releases?per_page=100&page=${page}`,
      { headers, signal: AbortSignal.timeout(15_000) }
    );
    if (!response.ok) throw new Error(`GitHub Release lookup failed: ${response.status}`);
    const pageReleases: unknown = await response.json();
    if (!Array.isArray(pageReleases)) throw new Error("GitHub Release response is not an array");
    for (const value of pageReleases) {
      const candidate = parseGitHubRelease(value, options);
      if (!candidate) continue;
      const comparison = newest ? compareTwinnyVersions(candidate.version, newest.version) : 1;
      if (comparison !== undefined && comparison > 0) newest = candidate;
    }
    const hasNextPage = /<[^>]+>\s*;\s*rel="next"/i.test(response.headers.get("link") ?? "");
    if (!hasNextPage) break;
    if (page === 1000) throw new Error("GitHub Release lookup exceeded the supported page limit");
  }

  return newest;
}

function parseGitHubRelease(value: unknown, options: { channel: UpgradeChannel; packageName: string }): GitHubReleaseCandidate | undefined {
    if (!value || typeof value !== "object") return undefined;
    const release = value as Record<string, unknown>;
    if (release.draft !== false || release.prerelease !== (options.channel === "beta") || typeof release.tag_name !== "string") return undefined;
    const version = release.tag_name.startsWith("v") ? release.tag_name.slice(1) : release.tag_name;
    if (!isExpectedTwinnyVersion(version)) return undefined;
    const parsed = parseTwinnyVersion(version);
    if (!parsed || Boolean(parsed.prerelease) !== (options.channel === "beta")) return undefined;
    if (!Array.isArray(release.assets)) return undefined;
    const assetName = `${options.packageName}-${version}.tgz`;
    const assets = release.assets.filter((asset): asset is Record<string, unknown> =>
      Boolean(asset) && typeof asset === "object" && (asset as Record<string, unknown>).name === assetName
    );
    if (assets.length !== 1) return undefined;
    const asset = assets[0];
    if (asset.state !== "uploaded" || typeof asset.digest !== "string" || !/^sha256:[0-9a-f]{64}$/i.test(asset.digest)) return undefined;
    if (typeof asset.browser_download_url !== "string") return undefined;
    const url = new URL(asset.browser_download_url);
    if (url.protocol !== "https:" || url.hostname !== "github.com" || !url.pathname.startsWith("/OrekiDawson/codex-twinny-bridge/releases/download/")) return undefined;
    return {
      version,
      ...(typeof release.published_at === "string" ? { publishedAt: release.published_at } : {}),
      artifactUrl: url.href,
      artifactSha256: asset.digest.slice("sha256:".length).toLowerCase()
    };
}

async function installTwinnyRunner(options: {
  runnerDir: string;
  packageUrl: string;
  expectedSha256: string;
  registry?: string;
  runCommand: CommandRunner;
  fetchImpl: typeof fetch;
}): Promise<void> {
  const response = await options.fetchImpl(options.packageUrl, { signal: AbortSignal.timeout(120_000) });
  if (!response.ok) throw new Error(`GitHub Release package download failed: ${response.status}`);
  const archivePath = path.join(path.dirname(options.runnerDir), "twinny-release.tgz");
  if (!response.body) throw new Error("GitHub Release package response has no body");
  let archive: Awaited<ReturnType<typeof fs.open>>;
  try {
    archive = await fs.open(archivePath, "wx");
  } catch (error) {
    await response.body.cancel().catch(() => undefined);
    throw error;
  }
  try {
    const hash = createHash("sha256");
    const reader = response.body.getReader();
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        hash.update(value);
        await archive.writeFile(value);
      }
    } catch (error) {
      await reader.cancel().catch(() => undefined);
      throw error;
    } finally {
      reader.releaseLock();
    }
    if (hash.digest("hex") !== options.expectedSha256) throw new Error("GitHub Release package SHA-256 mismatch");
    await archive.close();
  } catch (error) {
    await archive.close().catch(() => undefined);
    await fs.rm(archivePath, { force: true }).catch(() => undefined);
    throw error;
  }
  const args = ["install", "--prefix", options.runnerDir, "--omit=dev", "--no-audit", "--no-fund", archivePath];
  if (options.registry) {
    args.push("--registry", options.registry);
  }
  try {
    await options.runCommand("npm", args, { stdio: "pipe" });
  } catch (error) {
    throw new Error(errorOutput(error) || `failed to install ${options.packageUrl}`, { cause: error });
  }
}

async function scheduleHelper(options: {
  action: "restart" | "upgrade";
  config: TwinnyConfig;
  platform?: NodeJS.Platform;
  preparedRunnerDir?: string;
  targetVersion?: string;
  expectedVersion?: string;
  runId: string;
  startupTimeoutMs?: number;
  helperDelayMs?: number;
  spawnHelper?: boolean;
  verifyManagedServiceUsesRunner?: boolean;
}): Promise<{ helperScriptFile: string; helperLogFile: string; helperStatusFile: string }> {
  const paths = createRuntimePaths(options.config.home);
  const service = await helperServicePayload(options.config, options.platform ?? process.platform);
  const runnerBinary = twinnyRunnerBinaryPath(paths.home, options.platform ?? process.platform);
  if (options.action === "upgrade" && options.verifyManagedServiceUsesRunner !== false) {
    await 校验托管服务使用运行器(options.config, options.platform ?? process.platform);
  }
  const helperDir = path.join(paths.runtimeDir, "upgrade");
  const helperScriptFile = path.join(helperDir, `${options.action}-${options.runId}.mjs`);
  const 版本模块扩展名 = new URL(import.meta.url).pathname.endsWith(".ts") ? ".ts" : ".mjs";
  const 版本模块路径 = path.join(helperDir, `version-${options.runId}${版本模块扩展名}`);
  const helperLogFile = path.join(paths.logsDir, `twinny-${options.action}-${options.runId}.log`);
  const 助手状态文件路径 = path.join(helperDir, `${options.action}-${options.runId}.status.json`);
  const payload: HelperPayload = {
    action: options.action,
    home: paths.home,
    runnerDir: twinnyRunnerDir(paths.home),
    runnerBinary,
    ...(options.preparedRunnerDir ? { preparedRunnerDir: options.preparedRunnerDir } : {}),
    sqliteDir: paths.sqliteDir,
    runtimeDir: paths.runtimeDir,
    lockFile: paths.lockFile,
    updateLockFile: path.join(paths.runtimeDir, "runner-update.lock"),
    lockModulePath: createRequire(import.meta.url).resolve("proper-lockfile"),
    ...(options.action === "upgrade" ? { versionModulePath: 版本模块路径 } : {}),
    statusFile: paths.statusFile,
    sentinelFile: path.join(paths.runtimeDir, "upgrade-in-progress"),
    backupDir: path.join(helperDir, `backup-${options.runId}`),
    ...(options.targetVersion ? { targetVersion: options.targetVersion } : {}),
    ...(options.expectedVersion ? { expectedVersion: options.expectedVersion } : {}),
    service,
    initialDelayMs: options.helperDelayMs ?? DEFAULT_HELPER_DELAY_MS,
    startupTimeoutMs: options.startupTimeoutMs ?? DEFAULT_STARTUP_TIMEOUT_MS,
    logFile: helperLogFile,
    helperStatusFile: 助手状态文件路径
  };
  await fs.mkdir(helperDir, { recursive: true });
  if (options.action === "upgrade") {
    const 当前模块 = new URL(版本模块扩展名 === ".ts" ? "./version.ts" : "./version.js", import.meta.url);
    await fs.copyFile(当前模块, 版本模块路径);
  }
  await fs.mkdir(path.dirname(helperLogFile), { recursive: true });
  await fs.writeFile(helperScriptFile, createHelperScript(payload), { encoding: "utf8", mode: 0o700 });
  await fs.writeFile(助手状态文件路径, JSON.stringify({ status: "scheduled" }), "utf8");
  await appendHelperLog(helperLogFile, `scheduled ${options.action} helper: ${helperScriptFile}`);
  if (options.spawnHelper !== false) {
    const child = spawn(process.execPath, [helperScriptFile], {
      detached: true,
      windowsHide: process.platform === "win32",
      stdio: "ignore",
      env: { ...process.env, TWINNY_HOME: paths.home }
    });
    child.unref();
  }
  return { helperScriptFile, helperLogFile, helperStatusFile: 助手状态文件路径 };
}

async function 校验托管服务使用运行器(配置: TwinnyConfig, 目标平台: NodeJS.Platform): Promise<void> {
  const paths = createRuntimePaths(配置.home);
  const service = await helperServicePayload(配置, 目标平台);
  const usesRunner = await currentServiceUsesRunner({
    config: 配置, home: paths.home, runnerBinary: twinnyRunnerBinaryPath(paths.home, 目标平台), service
  });
  if (!usesRunner) {
    throw new Error("当前托管服务没有使用 Twinny runner，无法通过 /upgrade 安全替换。请先用 `twinny install` 以 runner 方式安装。");
  }
}

async function currentServiceUsesRunner(input: {
  config: TwinnyConfig;
  home: string;
  runnerBinary: string;
  service: HelperServicePayload;
}): Promise<boolean> {
  if (input.service.kind === "launchd") {
    let plist: string;
    try {
      plist = await fs.readFile(input.service.plistPath, "utf8");
    } catch (error) {
      if (isNodeError(error, "ENOENT")) {
        return false;
      }
      throw error;
    }
    return launchAgentUsesEntrypoint(plist, input.runnerBinary);
  }
  if (input.service.kind === "systemd") {
    const servicePath = systemdUserServicePathForHomeRandom(input.config.homeIdentity.random);
    return textFileIncludes(servicePath, input.runnerBinary);
  }
  return windowsTaskUsesEntrypoint({
    home: input.home,
    entrypoint: input.runnerBinary
  });
}

async function textFileIncludes(filePath: string, expected: string): Promise<boolean> {
  let content: string;
  try {
    content = await fs.readFile(filePath, "utf8");
  } catch (error) {
    if (isNodeError(error, "ENOENT")) {
      return false;
    }
    throw error;
  }
  return content.includes(path.resolve(expected));
}

async function helperServicePayload(config: TwinnyConfig, platform: NodeJS.Platform): Promise<HelperServicePayload> {
  const kind = await resolveManagedServiceKind({ platform });
  if (kind === "manual") {
    throw new Error("当前运行环境不支持托管服务重启/升级；请使用 launchd、systemd user service 或 Windows Task Scheduler。");
  }
  if (kind === "launchd") {
    const label = launchAgentLabelForHomeRandom(config.homeIdentity.random);
    const mode = config.service.launchd.mode;
    const uid = process.getuid?.();
    const launchctlDomain = mode === "daemon" ? "system" : `gui/${uid ?? ""}`;
    return {
      kind,
      mode,
      label,
      plistPath: mode === "daemon" ? launchDaemonPlistPathForLabel(label) : launchAgentPlistPathForLabel(label),
      launchctlDomain,
      launchctlTarget: `${launchctlDomain}/${label}`
    };
  }
  if (kind === "systemd") {
    return { kind, unitName: systemdUnitNameForHomeRandom(config.homeIdentity.random) };
  }
  return { kind: "windows-task", taskName: windowsTaskNameForHomeRandom(config.homeIdentity.random) };
}

function createHelperScript(payload: HelperPayload): string {
  return `#!/usr/bin/env node
import { spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";

const payload = ${JSON.stringify(payload, null, 2)};
let 升级前运行时已停止 = false;
let 数据备份完整 = false;

main().finally(() => {
  if (payload.versionModulePath) {
    try { fs.rmSync(payload.versionModulePath, { force: true }); } catch (错误) { log("version module cleanup failed: " + errorMessage(错误)); }
  }
}).catch(async (error) => {
  写入助手状态("failed");
  log("helper failed: " + errorMessage(error));
  process.exit(1);
});

async function main() {
  await sleep(payload.initialDelayMs);
  log("helper started: " + payload.action);
  if (payload.action === "upgrade") {
    let 释放更新锁;
    try {
      const 更新锁模块 = createRequire(import.meta.url)(payload.lockModulePath);
      fs.mkdirSync(path.dirname(payload.updateLockFile), { recursive: true });
      fs.appendFileSync(payload.updateLockFile, "");
      写入助手状态("waiting_for_lock");
      for (let 次数 = 0; ; 次数 += 1) {
        try {
          释放更新锁 = await 更新锁模块.lock(payload.updateLockFile, { realpath: false });
          break;
        } catch (错误) {
          if (错误?.code !== "ELOCKED" || 次数 >= 5) throw 错误;
          log("update lock is held; retrying");
          await sleep(Math.min(250 * 2 ** 次数, 1000));
        }
      }
    } catch (错误) {
      清理未启用的工作区();
      throw 错误;
    }
    try {
      const 清单 = path.join(payload.runnerDir, "node_modules", "codex-twinny-bridge", "package.json");
      let 当前版本;
      try {
        当前版本 = JSON.parse(fs.readFileSync(清单, "utf8")).version;
        if (typeof 当前版本 !== "string" || typeof payload.targetVersion !== "string") throw new Error("cannot verify installed runner version");
      } catch (错误) {
        清理未启用的工作区();
        throw 错误;
      }
      let 版本比较;
      try {
        if (!payload.versionModulePath) throw new Error("missing version comparison module");
        const 版本模块 = await import(pathToFileURL(payload.versionModulePath).href);
        版本比较 = 版本模块.compareTwinnyVersions(payload.targetVersion, 当前版本);
        if (版本比较 === undefined) throw new Error("invalid installed runner version");
      } catch (错误) {
        清理未启用的工作区();
        throw 错误;
      }
      if (版本比较 <= 0) {
        清理未启用的工作区();
        写入助手状态("skipped_runner_changed");
        log("installed runner is not older than candidate; upgrade skipped");
        return;
      }
      写入助手状态("running");
      try {
        await applyUpgrade();
        写入助手状态("completed");
      } catch (error) {
        if (升级前运行时已停止) {
          await rollbackUpgrade().catch((rollbackError) => {
            log("rollback failed: " + errorMessage(rollbackError));
          });
        } else {
          removeSentinel();
          清理未启用的工作区();
        }
        throw error;
      }
    } finally {
      try { await 释放更新锁(); } catch (错误) { log("failed to release update lock: " + errorMessage(错误)); }
    }
    return;
  }
  写入助手状态("running");
  await restartRuntime();
  写入助手状态("completed");
}

function 写入助手状态(状态) {
  try {
    const 临时文件 = payload.helperStatusFile + ".tmp";
    fs.writeFileSync(临时文件, JSON.stringify({ status: 状态 }));
    fs.renameSync(临时文件, payload.helperStatusFile);
  } catch (错误) {
    log("failed to write helper status: " + errorMessage(错误));
  }
}

function 清理未启用的工作区() {
  try {
    if (!payload.preparedRunnerDir) return;
    const 升级目录 = path.resolve(payload.runtimeDir, "upgrade");
    const 相对路径 = path.relative(升级目录, path.resolve(payload.preparedRunnerDir));
    const 路径段 = 相对路径.split(path.sep);
    if (路径段.length !== 2 || !/^download-[^\\/]+$/.test(路径段[0]) || 路径段[1] !== "runner") return;
    fs.rmSync(path.join(升级目录, 路径段[0]), { recursive: true, force: true });
  } catch (错误) {
    log("preinstalled workspace cleanup failed: " + errorMessage(错误));
  }
}

async function applyUpgrade() {
  if (!payload.preparedRunnerDir || !payload.targetVersion) {
    throw new Error("upgrade helper is missing target runner information");
  }
  writeSentinel();
  await stopRuntime({ sentinel: true });
  升级前运行时已停止 = true;
  backupSqlite();
  backupRunner();
  replaceRunner();
  await startRuntime();
  const ok = await waitForRuntimeHealthy(payload.expectedVersion, payload.startupTimeoutMs);
  if (!ok) {
    throw new Error("new Twinny version did not become healthy within " + payload.startupTimeoutMs + "ms");
  }
  log("upgrade completed: " + payload.targetVersion);
}

async function rollbackUpgrade() {
  log("starting rollback");
  writeSentinel();
  try {
    await stopRuntime({ sentinel: true });
  } catch (错误) {
    removeSentinel();
    throw 错误;
  }
  restoreRunner();
  restoreSqlite();
  await startRuntime();
  const ok = await waitForRuntimeHealthy(undefined, payload.startupTimeoutMs);
  log(ok ? "rollback completed" : "rollback started old runner but health check timed out");
}

async function restartRuntime() {
  await stopRuntime({ sentinel: false });
  await startRuntime();
  const ok = await waitForRuntimeHealthy(payload.expectedVersion, payload.startupTimeoutMs);
  if (!ok) {
    throw new Error("Twinny did not restart within " + payload.startupTimeoutMs + "ms");
  }
  log("restart completed");
}

async function stopRuntime(options) {
  if (options.sentinel) {
    writeSentinel();
  }
  const pid = readLockPid();
  if (pid) {
    try {
      process.kill(pid, "SIGTERM");
      log("sent SIGTERM to pid " + pid);
    } catch (error) {
      log("failed to signal pid " + pid + ": " + errorMessage(error));
    }
  }
  if (payload.service.kind === "windows-task") {
    await runBestEffort("schtasks", ["/End", "/TN", payload.service.taskName]);
  } else if (payload.service.kind === "systemd" && !options.sentinel) {
    await runBestEffort("systemctl", ["--user", "stop", payload.service.unitName]);
  } else if (payload.service.kind === "launchd" && payload.service.mode === "gui" && !options.sentinel) {
    await runBestEffort("launchctl", ["bootout", payload.service.launchctlDomain, payload.service.plistPath]);
  }
  if (!(await waitForLockReleased(120000))) {
    throw new Error("Twinny runtime did not stop before the timeout");
  }
}

async function startRuntime() {
  removeSentinel();
  if (payload.service.kind === "windows-task") {
    await runBestEffort("schtasks", ["/Run", "/TN", payload.service.taskName]);
    return;
  }
  if (payload.service.kind === "systemd") {
    await runBestEffort("systemctl", ["--user", "start", payload.service.unitName]);
    return;
  }
  if (payload.service.mode === "gui") {
    await runBestEffort("launchctl", ["bootstrap", payload.service.launchctlDomain, payload.service.plistPath]);
    await runBestEffort("launchctl", ["kickstart", "-k", payload.service.launchctlTarget]);
    return;
  }
  await runBestEffort("sudo", ["-n", "launchctl", "kickstart", "-k", payload.service.launchctlTarget]);
}

function backupSqlite() {
  const backup = path.join(payload.backupDir, "sqlite");
  fs.rmSync(backup, { recursive: true, force: true });
  if (!fs.existsSync(payload.sqliteDir)) {
    log("sqlite dir missing; skipped backup");
    return;
  }
  fs.mkdirSync(path.dirname(backup), { recursive: true });
  fs.cpSync(payload.sqliteDir, backup, { recursive: true, preserveTimestamps: true });
  数据备份完整 = true;
  log("backed up sqlite dir to " + backup);
}

function backupRunner() {
  const backup = path.join(payload.backupDir, "runner");
  fs.rmSync(backup, { recursive: true, force: true });
  if (!fs.existsSync(payload.runnerDir)) {
    throw new Error("runner dir is missing: " + payload.runnerDir);
  }
  fs.mkdirSync(path.dirname(backup), { recursive: true });
  fs.renameSync(payload.runnerDir, backup);
  log("moved current runner to " + backup);
}

function replaceRunner() {
  if (!fs.existsSync(payload.preparedRunnerDir)) {
    throw new Error("prepared runner dir is missing: " + payload.preparedRunnerDir);
  }
  fs.renameSync(payload.preparedRunnerDir, payload.runnerDir);
  log("installed prepared runner " + payload.runnerDir);
}

function restoreRunner() {
  const backup = path.join(payload.backupDir, "runner");
  if (!fs.existsSync(backup)) {
    log("runner backup missing; skipped runner restore");
    return;
  }
  fs.rmSync(payload.runnerDir, { recursive: true, force: true });
  fs.renameSync(backup, payload.runnerDir);
  log("restored runner backup");
}

function restoreSqlite() {
  const backup = path.join(payload.backupDir, "sqlite");
  if (!数据备份完整 || !fs.existsSync(backup)) {
    log("sqlite backup missing; skipped sqlite restore");
    return;
  }
  fs.rmSync(payload.sqliteDir, { recursive: true, force: true });
  fs.cpSync(backup, payload.sqliteDir, { recursive: true, preserveTimestamps: true });
  log("restored sqlite backup");
}

function writeSentinel() {
  fs.mkdirSync(path.dirname(payload.sentinelFile), { recursive: true });
  fs.writeFileSync(payload.sentinelFile, JSON.stringify({ pid: process.pid, action: payload.action, startedAt: Date.now() }) + "\\n");
}

function removeSentinel() {
  fs.rmSync(payload.sentinelFile, { force: true });
}

async function waitForLockReleased(timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (!lockLooksActive()) {
      return true;
    }
    await sleep(500);
  }
  return false;
}

async function waitForRuntimeHealthy(expectedVersion, timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const status = readRuntimeStatus();
    if (lockLooksActive() && (!expectedVersion || status?.version === expectedVersion)) {
      return true;
    }
    await sleep(1000);
  }
  return false;
}

function lockLooksActive() {
  const pid = readLockPid();
  if (pid) {
    return processIsAlive(pid);
  }
  return fs.existsSync(payload.lockFile + ".lock");
}

function readLockPid() {
  try {
    const raw = fs.readFileSync(payload.lockFile, "utf8").trim();
    if (!raw) {
      return undefined;
    }
    const parsed = JSON.parse(raw);
    return typeof parsed.pid === "number" ? parsed.pid : undefined;
  } catch {
    return undefined;
  }
}

function readRuntimeStatus() {
  try {
    const parsed = JSON.parse(fs.readFileSync(payload.statusFile, "utf8"));
    if (typeof parsed.pid === "number" && !processIsAlive(parsed.pid)) {
      return undefined;
    }
    return parsed;
  } catch {
    return undefined;
  }
}

function processIsAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error && typeof error === "object" && error.code === "EPERM";
  }
}

function run(command, args) {
  return new Promise((resolve) => {
    const child = spawn(command, args, {
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: process.platform === "win32"
    });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (chunk) => {
      stdout += chunk.toString();
    });
    child.stderr.on("data", (chunk) => {
      stderr += chunk.toString();
    });
    child.on("error", (error) => resolve({ exitCode: 1, stdout, stderr: errorMessage(error) }));
    child.on("close", (code) => resolve({ exitCode: code ?? 0, stdout, stderr }));
  });
}

async function runBestEffort(command, args) {
  const result = await run(command, args);
  log("$ " + [command, ...args].join(" ") + " -> " + result.exitCode);
  const output = [result.stdout, result.stderr].filter((item) => item && item.trim()).join("\\n").trim();
  if (output) {
    log(output);
  }
  return result;
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function log(message) {
  try {
    fs.mkdirSync(path.dirname(payload.logFile), { recursive: true });
    fs.appendFileSync(payload.logFile, "[" + new Date().toISOString() + "] " + message + "\\n");
  } catch { /* 日志故障不得遮蔽升级状态或阻止恢复。 */ }
}

function errorMessage(error) {
  return error instanceof Error ? error.message : String(error);
}
`;
}

function createRunId(label: string): string {
  return `${label.replace(/[^A-Za-z0-9._-]/g, "_")}-${Date.now()}-${randomUUID().slice(0, 8)}`;
}

async function appendHelperLog(file: string, message: string): Promise<void> {
  await fs.mkdir(path.dirname(file), { recursive: true });
  await new Promise<void>((resolve, reject) => {
    const stream = createWriteStream(file, { flags: "a" });
    stream.once("error", reject);
    stream.end(`[${new Date().toISOString()}] ${message}\n`, () => resolve());
  });
}

function errorOutput(error: unknown): string {
  if (!error || typeof error !== "object") {
    return "";
  }
  const record = error as { shortMessage?: unknown; stderr?: unknown; stdout?: unknown };
  return [record.shortMessage, record.stderr, record.stdout]
    .filter((value): value is string => typeof value === "string" && value.trim().length > 0)
    .map((value) => value.trim())
    .filter((value, index, values) => values.indexOf(value) === index)
    .join("\n");
}

function isNodeError(error: unknown, code: string): boolean {
  return typeof error === "object" && error !== null && "code" in error && (error as { code?: string }).code === code;
}
