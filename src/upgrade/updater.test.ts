import { createHash } from "node:crypto";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { execa } from "execa";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createTwinnyConfig } from "../config/index.js";
import { acquireTwinnyLock } from "../lock/index.js";
import { twinnyRunnerDir } from "../platform/runner.js";
import { checkForTwinnyUpgrade, prepareAndScheduleTwinnyUpgrade, twinnyChangelogUrl } from "./updater.js";

type RunCommand = NonNullable<Parameters<typeof checkForTwinnyUpgrade>[0]["runCommand"]>;

const tempDirs: string[] = [];
const tempFiles: string[] = [];
const packageBytes = Buffer.from("verified GitHub release package");
const packageSha256 = createHash("sha256").update(packageBytes).digest("hex");

afterEach(async () => {
  await Promise.all(tempDirs.splice(0).map((dir) => fs.rm(dir, { recursive: true, force: true })));
  await Promise.all(tempFiles.splice(0).map((file) => fs.rm(file, { force: true })));
});

describe("Twinny updater", () => {
  it("links legacy changelog tags with v and new releases without v", () => {
    expect(twinnyChangelogUrl("0.1.2")).toBe("https://github.com/OrekiDawson/codex-twinny-bridge/blob/v0.1.2/CHANGELOG.md");
    expect(twinnyChangelogUrl("1.0.0-rc.1")).toBe("https://github.com/OrekiDawson/codex-twinny-bridge/blob/1.0.0-rc.1/CHANGELOG.md");
  });

  it("checks GitHub Releases and selects the newest stable asset", async () => {
    const fetchImpl = fetchForReleases([
      release("1.4.0-rc.1", true),
      release("1.2.0", false, { published_at: "2026-06-05T01:02:03.000Z" })
    ]);
    const result = await checkForTwinnyUpgrade({ currentVersion: "1.1.0", channel: "stable", fetchImpl });

    expect(result).toMatchObject({
      currentVersion: "1.1.0",
      currentVersionValid: true,
      candidateVersion: "1.2.0",
      candidateReleaseTime: "2026-06-05T01:02:03.000Z",
      artifactUrl: "https://github.com/OrekiDawson/codex-twinny-bridge/releases/download/1.2.0/codex-twinny-bridge-1.2.0.tgz",
      artifactSha256: packageSha256,
      updateAvailable: true
    });
    expect(fetchImpl).toHaveBeenCalledWith(
      "https://api.github.com/repos/OrekiDawson/codex-twinny-bridge/releases?per_page=100&page=1",
      expect.objectContaining({ headers: expect.objectContaining({ "User-Agent": "twinny-updater" }) })
    );
  });

  it.each([10, 11])("reads %i full release pages using GitHub pagination", async (pageCount) => {
    const fetchImpl = vi.fn(async (input: string | URL | Request) => {
      const page = Number(new URL(String(input)).searchParams.get("page"));
      const releases = Array.from({ length: 100 }, () => release("1.2.0", false));
      if (page === pageCount) releases[99] = release("2.0.0", false);
      const link = page < pageCount ? `<https://api.github.com/next?page=${page + 1}>; rel="next"` : "";
      return new Response(JSON.stringify(releases), { headers: { link } });
    }) as unknown as typeof fetch;
    const result = await checkForTwinnyUpgrade({ currentVersion: "1.1.0", channel: "stable", fetchImpl });
    expect(result.candidateVersion).toBe("2.0.0");
    expect(fetchImpl).toHaveBeenCalledTimes(pageCount);
  });

  it("disables upgrade decisions when the current version format is invalid", async () => {
    const result = await checkForTwinnyUpgrade({
      currentVersion: "dev",
      channel: "beta",
      fetchImpl: fetchForReleases([release("1.2.0-beta.1", true)])
    });

    expect(result).toMatchObject({
      currentVersionValid: false,
      candidateVersion: "1.2.0-beta.1",
      disabledReason: "invalid-current-version",
      updateAvailable: false
    });
  });

  it("keeps prereleases off stable and ignores build metadata for precedence", async () => {
    const prerelease = await checkForTwinnyUpgrade({
      currentVersion: "1.2.2",
      channel: "stable",
      fetchImpl: fetchForReleases([release("1.2.3-rc.1", true)])
    });
    expect(prerelease).toMatchObject({ candidateVersionValid: false, disabledReason: "missing-release", updateAvailable: false });

    const metadataOnly = await checkForTwinnyUpgrade({
      currentVersion: "1.2.3+windows.1",
      channel: "stable",
      fetchImpl: fetchForReleases([release("1.2.3+windows.2", false)])
    });
    expect(metadataOnly).toMatchObject({ candidateVersionValid: true, updateAvailable: false, comparison: 0 });
  });

  it("selects prereleases only on the beta update channel", async () => {
    const result = await checkForTwinnyUpgrade({
      currentVersion: "1.2.2",
      channel: "beta",
      fetchImpl: fetchForReleases([release("1.2.3-alpha.2", true), release("1.2.3-rc.1", true)])
    });
    expect(result).toMatchObject({ channel: "beta", candidateVersion: "1.2.3-rc.1", updateAvailable: true });
  });

  it("downloads and verifies the GitHub asset before preparing the runner", async () => {
    const home = await tempHome();
    const fetchImpl = fetchForReleases([release("1.2.0", false)]);
    const runCommand = vi.fn(async () => ({ stdout: "", stderr: "", exitCode: 0 }));
    const result = await prepareAndScheduleTwinnyUpgrade({
      config: createConfig(home),
      currentVersion: "1.1.0",
      channel: "stable",
      registry: "https://registry.example.test",
      fetchImpl,
      runCommand: runCommand as unknown as RunCommand,
      platform: "darwin",
      spawnHelper: false,
      helperDelayMs: 0,
      verifyManagedServiceUsesRunner: false
    });

    expect(result.kind).toBe("scheduled");
    if (result.kind !== "scheduled") throw new Error("expected scheduled result");
    tempFiles.push(result.helperLogFile);

    expect(fetchImpl).toHaveBeenCalledTimes(2);
    expect(runCommand).toHaveBeenCalledWith(
      "npm",
      ["install", "--prefix", result.preparedRunnerDir, "--omit=dev", "--no-audit", "--no-fund", expect.stringMatching(/twinny-release\.tgz$/), "--registry", "https://registry.example.test"],
      expect.objectContaining({ stdio: "pipe" })
    );
    const helper = await fs.readFile(result.helperScriptFile, "utf8");
    expect(helper).toContain('"action": "upgrade"');
    expect(helper).toContain('"targetVersion": "1.2.0"');
    expect(helper).toContain("backupSqlite");
    expect(helper).toContain("rollbackUpgrade");
    await expect(execa(process.execPath, ["--check", result.helperScriptFile])).resolves.toMatchObject({ exitCode: 0 });
    const runner = twinnyRunnerDir(home);
    await fs.mkdir(runner, { recursive: true });
    await fs.writeFile(path.join(runner, "marker"), "keep");
    const 更新锁 = await acquireTwinnyLock({ lockFile: path.join(home, "runtime", "runner-update.lock") });
    try {
      await expect(execa(process.execPath, [result.helperScriptFile])).rejects.toThrow();
      expect(await fs.readFile(path.join(runner, "marker"), "utf8")).toBe("keep");
      expect(await fs.readFile(result.helperLogFile, "utf8")).not.toContain("starting rollback");
      expect(JSON.parse(await fs.readFile(result.helperStatusFile, "utf8"))).toEqual({ status: "failed" });
      await expect(fs.stat(path.dirname(result.preparedRunnerDir))).rejects.toMatchObject({ code: "ENOENT" });
    } finally {
      await 更新锁.release();
    }
  }, 15000);

  it("retries a busy update lock and proceeds after it is released", async () => {
    const 主目录 = await tempHome();
    const 结果 = await prepareAndScheduleTwinnyUpgrade({
      config: createConfig(主目录), currentVersion: "1.1.0", channel: "stable",
      fetchImpl: fetchForReleases([release("1.2.0", false)]),
      runCommand: vi.fn(async () => ({ stdout: "", stderr: "", exitCode: 0 })) as unknown as RunCommand,
      platform: "darwin", spawnHelper: false, helperDelayMs: 0, verifyManagedServiceUsesRunner: false
    });
    if (结果.kind !== "scheduled") throw new Error("expected scheduled result");
    tempFiles.push(结果.helperLogFile);

    const 助手源码 = await fs.readFile(结果.helperScriptFile, "utf8");
    expect(助手源码).toContain("await applyUpgrade();");
    await fs.writeFile(结果.helperScriptFile, 助手源码.replace("await applyUpgrade();", "log(\"lock acquired after retry\");"));
    const 更新锁 = await acquireTwinnyLock({ lockFile: path.join(主目录, "runtime", "runner-update.lock") });
    try {
      const 助手进程 = execa(process.execPath, [结果.helperScriptFile]);
      const 截止时间 = Date.now() + 5000;
      while (!(await fs.readFile(结果.helperLogFile, "utf8")).includes("update lock is held; retrying")) {
        if (Date.now() >= 截止时间) throw new Error("未观察到更新锁争用");
        await new Promise((resolve) => setTimeout(resolve, 25));
      }
      expect(JSON.parse(await fs.readFile(结果.helperStatusFile, "utf8"))).toEqual({ status: "waiting_for_lock" });
      await 更新锁.release();
      await expect(助手进程).resolves.toMatchObject({ exitCode: 0 });
      expect(JSON.parse(await fs.readFile(结果.helperStatusFile, "utf8"))).toEqual({ status: "completed" });
      expect(await fs.readFile(结果.helperLogFile, "utf8")).toContain("lock acquired after retry");
    } finally {
      await 更新锁.release().catch(() => {});
    }
  }, 15000);

  it("skips a prepared update if the installed runner changes before the lock is acquired", async () => {
    const 主目录 = await tempHome();
    const 结果 = await prepareAndScheduleTwinnyUpgrade({
      config: createConfig(主目录), currentVersion: "1.1.0", channel: "stable",
      fetchImpl: fetchForReleases([release("1.2.0", false)]),
      runCommand: vi.fn(async () => ({ stdout: "", stderr: "", exitCode: 0 })) as unknown as RunCommand,
      platform: "darwin", spawnHelper: false, helperDelayMs: 0, verifyManagedServiceUsesRunner: false
    });
    if (结果.kind !== "scheduled") throw new Error("expected scheduled result");
    tempFiles.push(结果.helperLogFile);

    const 清单 = path.join(twinnyRunnerDir(主目录), "node_modules", "codex-twinny-bridge", "package.json");
    await fs.writeFile(清单, JSON.stringify({ version: "1.3.0" }));
    await expect(execa(process.execPath, [结果.helperScriptFile])).resolves.toMatchObject({ exitCode: 0 });
    expect(JSON.parse(await fs.readFile(结果.helperStatusFile, "utf8"))).toEqual({ status: "skipped_runner_changed" });
    expect(JSON.parse(await fs.readFile(清单, "utf8"))).toEqual({ version: "1.3.0" });
    await expect(fs.stat(path.dirname(结果.preparedRunnerDir))).rejects.toMatchObject({ code: "ENOENT" });
  });

  it("continues when the runner changed but remains older than the candidate", async () => {
    const 主目录 = await tempHome();
    const 结果 = await prepareAndScheduleTwinnyUpgrade({
      config: createConfig(主目录), currentVersion: "1.1.0", channel: "stable",
      fetchImpl: fetchForReleases([release("1.2.0", false)]),
      runCommand: vi.fn(async () => ({ stdout: "", stderr: "", exitCode: 0 })) as unknown as RunCommand,
      platform: "darwin", spawnHelper: false, helperDelayMs: 0, verifyManagedServiceUsesRunner: false
    });
    if (结果.kind !== "scheduled") throw new Error("expected scheduled result");
    tempFiles.push(结果.helperLogFile);

    const 清单 = path.join(twinnyRunnerDir(主目录), "node_modules", "codex-twinny-bridge", "package.json");
    await fs.writeFile(清单, JSON.stringify({ version: "1.1.5" }));
    const 助手源码 = await fs.readFile(结果.helperScriptFile, "utf8");
    await fs.writeFile(结果.helperScriptFile, 助手源码.replace("await applyUpgrade();", "log(\"candidate remains newer\");"));
    await expect(execa(process.execPath, [结果.helperScriptFile])).resolves.toMatchObject({ exitCode: 0 });
    expect(JSON.parse(await fs.readFile(结果.helperStatusFile, "utf8"))).toEqual({ status: "completed" });
    expect(await fs.readFile(结果.helperLogFile, "utf8")).toContain("candidate remains newer");
  });

  it("does not offer a downgrade when the installed runner is already newer", async () => {
    const 主目录 = await tempHome();
    const 清单 = path.join(twinnyRunnerDir(主目录), "node_modules", "codex-twinny-bridge", "package.json");
    await fs.writeFile(清单, JSON.stringify({ version: "1.3.0" }));
    const 执行 = vi.fn();
    const 结果 = await prepareAndScheduleTwinnyUpgrade({
      config: createConfig(主目录), currentVersion: "1.1.0", channel: "stable",
      fetchImpl: fetchForReleases([release("1.2.0", false)]),
      runCommand: 执行 as unknown as RunCommand, platform: "darwin", spawnHelper: false, verifyManagedServiceUsesRunner: false
    });
    expect(结果.kind).toBe("no_update");
    expect(执行).not.toHaveBeenCalled();
  });

  it("records failure even if the helper log becomes unwritable", async () => {
    const 主目录 = await tempHome();
    const 结果 = await prepareAndScheduleTwinnyUpgrade({
      config: createConfig(主目录), currentVersion: "1.1.0", channel: "stable",
      fetchImpl: fetchForReleases([release("1.2.0", false)]),
      runCommand: vi.fn(async () => ({ stdout: "", stderr: "", exitCode: 0 })) as unknown as RunCommand,
      platform: "darwin", spawnHelper: false, helperDelayMs: 0, verifyManagedServiceUsesRunner: false
    });
    if (结果.kind !== "scheduled") throw new Error("expected scheduled result");
    await fs.rm(结果.helperLogFile);
    await fs.mkdir(结果.helperLogFile);
    tempDirs.push(结果.helperLogFile);
    await fs.rm(path.join(twinnyRunnerDir(主目录), "node_modules", "codex-twinny-bridge", "package.json"));
    await expect(execa(process.execPath, [结果.helperScriptFile])).rejects.toThrow();
    expect(JSON.parse(await fs.readFile(结果.helperStatusFile, "utf8"))).toEqual({ status: "failed" });
    await expect(fs.stat(path.dirname(结果.preparedRunnerDir))).rejects.toMatchObject({ code: "ENOENT" });
  });

  it("does not replace the runner when the old runtime fails to stop", async () => {
    const 主目录 = await tempHome();
    const 结果 = await prepareAndScheduleTwinnyUpgrade({
      config: createConfig(主目录), currentVersion: "1.1.0", channel: "stable",
      fetchImpl: fetchForReleases([release("1.2.0", false)]),
      runCommand: vi.fn(async () => ({ stdout: "", stderr: "", exitCode: 0 })) as unknown as RunCommand,
      platform: "darwin", spawnHelper: false, helperDelayMs: 0, verifyManagedServiceUsesRunner: false
    });
    if (结果.kind !== "scheduled") throw new Error("expected scheduled result");
    tempFiles.push(结果.helperLogFile);

    const 助手源码 = await fs.readFile(结果.helperScriptFile, "utf8");
    const 等待函数 = "async function waitForLockReleased(timeoutMs) {";
    expect(助手源码).toContain(等待函数);
    await fs.writeFile(结果.helperScriptFile, 助手源码.replace(等待函数, 等待函数 + " return false;"));
    await expect(execa(process.execPath, [结果.helperScriptFile])).rejects.toThrow();
    expect(JSON.parse(await fs.readFile(结果.helperStatusFile, "utf8"))).toEqual({ status: "failed" });
    expect(JSON.parse(await fs.readFile(path.join(twinnyRunnerDir(主目录), "node_modules", "codex-twinny-bridge", "package.json"), "utf8")).version).toBe("1.1.0");
    await expect(fs.stat(path.join(主目录, "runtime", "upgrade-in-progress"))).rejects.toMatchObject({ code: "ENOENT" });
    expect(await fs.readFile(结果.helperLogFile, "utf8")).not.toContain("starting rollback");
  });

  it("does not restore an incomplete SQLite backup after a copy failure", async () => {
    const 主目录 = await tempHome();
    const 数据目录 = path.join(主目录, "sqlite");
    await fs.mkdir(数据目录, { recursive: true });
    await fs.writeFile(path.join(数据目录, "twinny.db"), "original");
    await fs.writeFile(path.join(数据目录, "twinny.db-wal"), "committed data");
    const 结果 = await prepareAndScheduleTwinnyUpgrade({
      config: createConfig(主目录), currentVersion: "1.1.0", channel: "stable",
      fetchImpl: fetchForReleases([release("1.2.0", false)]),
      runCommand: vi.fn(async () => ({ stdout: "", stderr: "", exitCode: 0 })) as unknown as RunCommand,
      platform: "darwin", spawnHelper: false, helperDelayMs: 0, verifyManagedServiceUsesRunner: false
    });
    if (结果.kind !== "scheduled") throw new Error("expected scheduled result");
    tempFiles.push(结果.helperLogFile);

    let 助手源码 = await fs.readFile(结果.helperScriptFile, "utf8");
    const 复制数据 = "fs.cpSync(payload.sqliteDir, backup, { recursive: true, preserveTimestamps: true });";
    expect(助手源码).toContain(复制数据);
    助手源码 = 助手源码.replace(复制数据, 'fs.mkdirSync(backup, { recursive: true }); fs.writeFileSync(path.join(backup, "twinny.db"), "partial"); throw new Error("copy failed");');
    助手源码 = 助手源码.replace("async function stopRuntime(options) {", "async function stopRuntime(options) { return;");
    助手源码 = 助手源码.replace("async function startRuntime() {", "async function startRuntime() { return;");
    助手源码 = 助手源码.replace("async function waitForRuntimeHealthy(expectedVersion, timeoutMs) {", "async function waitForRuntimeHealthy(expectedVersion, timeoutMs) { return true;");
    await fs.writeFile(结果.helperScriptFile, 助手源码);
    await expect(execa(process.execPath, [结果.helperScriptFile])).rejects.toThrow();
    expect(await fs.readFile(path.join(数据目录, "twinny.db"), "utf8")).toBe("original");
    expect(await fs.readFile(path.join(数据目录, "twinny.db-wal"), "utf8")).toBe("committed data");
    expect(JSON.parse(await fs.readFile(结果.helperStatusFile, "utf8"))).toEqual({ status: "failed" });
  });

  it("clears the sentinel without restoring files when rollback cannot stop the runtime", async () => {
    const 主目录 = await tempHome();
    const 结果 = await prepareAndScheduleTwinnyUpgrade({
      config: createConfig(主目录), currentVersion: "1.1.0", channel: "stable",
      fetchImpl: fetchForReleases([release("1.2.0", false)]),
      runCommand: vi.fn(async () => ({ stdout: "", stderr: "", exitCode: 0 })) as unknown as RunCommand,
      platform: "darwin", spawnHelper: false, helperDelayMs: 0, verifyManagedServiceUsesRunner: false
    });
    if (结果.kind !== "scheduled") throw new Error("expected scheduled result");
    tempFiles.push(结果.helperLogFile);

    let 助手源码 = await fs.readFile(结果.helperScriptFile, "utf8");
    const 升级 = "await applyUpgrade();";
    expect(助手源码).toContain(升级);
    助手源码 = 助手源码.replace(升级, '升级前运行时已停止 = true; throw new Error("health check failed");');
    助手源码 = 助手源码.replace("async function stopRuntime(options) {", 'async function stopRuntime(options) { throw new Error("stop timed out");');
    await fs.writeFile(结果.helperScriptFile, 助手源码);
    await expect(execa(process.execPath, [结果.helperScriptFile])).rejects.toThrow();
    await expect(fs.stat(path.join(主目录, "runtime", "upgrade-in-progress"))).rejects.toMatchObject({ code: "ENOENT" });
    expect(JSON.parse(await fs.readFile(path.join(twinnyRunnerDir(主目录), "node_modules", "codex-twinny-bridge", "package.json"), "utf8")).version).toBe("1.1.0");
    expect(await fs.readFile(结果.helperLogFile, "utf8")).toContain("rollback failed: stop timed out");
  });

  it("rejects a downloaded artifact whose hash differs from the release metadata", async () => {
    const home = await tempHome();
    const fetchImpl = fetchForReleases([release("1.2.0", false)], Buffer.from("tampered"));
    const runCommand = vi.fn(async () => ({ stdout: "", stderr: "", exitCode: 0 }));
    await expect(prepareAndScheduleTwinnyUpgrade({
      config: createConfig(home),
      currentVersion: "1.1.0",
      channel: "stable",
      fetchImpl,
      runCommand: runCommand as unknown as RunCommand,
      platform: "darwin",
      spawnHelper: false,
      verifyManagedServiceUsesRunner: false
    })).rejects.toThrow("SHA-256 mismatch");
    expect(runCommand).not.toHaveBeenCalled();
    expect(await fs.readdir(home, { recursive: true })).not.toContainEqual(expect.stringMatching(/twinny-release\.tgz$/));
  });

  it("removes a partial archive when the download stream fails", async () => {
    const home = await tempHome();
    const runCommand = vi.fn();
    const fetchImpl = vi.fn(async (input: string | URL | Request) => {
      if (String(input).startsWith("https://api.github.com/")) {
        return new Response(JSON.stringify([release("1.2.0", false)]));
      }
      return new Response(new ReadableStream({
        start(controller) {
          controller.enqueue(new Uint8Array([1, 2, 3]));
        },
        pull(controller) {
          controller.error(new Error("download interrupted"));
        }
      }));
    }) as unknown as typeof fetch;
    await expect(prepareAndScheduleTwinnyUpgrade({
      config: createConfig(home),
      currentVersion: "1.1.0",
      channel: "stable",
      fetchImpl,
      runCommand: runCommand as unknown as RunCommand,
      platform: "darwin",
      spawnHelper: false,
      verifyManagedServiceUsesRunner: false
    })).rejects.toThrow("download interrupted");
    expect(runCommand).not.toHaveBeenCalled();
    expect(await fs.readdir(home, { recursive: true })).not.toContainEqual(expect.stringMatching(/twinny-release\.tgz$/));
  });

  it("cancels the download when the archive cannot be created", async () => {
    const home = await tempHome();
    const cancel = vi.fn(async () => { throw new Error("cancellation failed"); });
    let existingArchive = "";
    const fetchImpl = vi.fn(async (input: string | URL | Request) => {
      if (String(input).startsWith("https://api.github.com/")) {
        return new Response(JSON.stringify([release("1.2.0", false)]));
      }
      const downloadRoot = path.join(home, "runtime", "upgrade");
      const [downloadDir] = await fs.readdir(downloadRoot);
      existingArchive = path.join(downloadRoot, downloadDir, "twinny-release.tgz");
      await fs.writeFile(existingArchive, "existing file");
      return new Response(new ReadableStream({ cancel }));
    }) as unknown as typeof fetch;
    const runCommand = vi.fn();
    await expect(prepareAndScheduleTwinnyUpgrade({
      config: createConfig(home),
      currentVersion: "1.1.0",
      channel: "stable",
      fetchImpl,
      runCommand: runCommand as unknown as RunCommand,
      platform: "darwin",
      spawnHelper: false,
      verifyManagedServiceUsesRunner: false
    })).rejects.toMatchObject({ code: "EEXIST" });
    expect(cancel).toHaveBeenCalledOnce();
    expect(await fs.readFile(existingArchive, "utf8")).toBe("existing file");
    expect(runCommand).not.toHaveBeenCalled();
  });

  it("does not install when the selected release is not newer", async () => {
    const runCommand = vi.fn(async () => ({ stdout: "", stderr: "", exitCode: 0 }));
    const result = await prepareAndScheduleTwinnyUpgrade({
      config: createConfig(await tempHome()),
      currentVersion: "1.1.0",
      channel: "stable",
      fetchImpl: fetchForReleases([release("1.1.0", false)]),
      runCommand: runCommand as unknown as RunCommand,
      spawnHelper: false,
      verifyManagedServiceUsesRunner: false
    });
    expect(result.kind).toBe("no_update");
    expect(runCommand).not.toHaveBeenCalled();
  });

  it("refuses to schedule when the managed service is not using the runner", async () => {
    const home = await tempHome();
    await fs.rm(path.join(twinnyRunnerDir(home), "node_modules", "codex-twinny-bridge", "package.json"));
    const runCommand = vi.fn(async () => ({ stdout: "", stderr: "", exitCode: 0 }));
    await expect(prepareAndScheduleTwinnyUpgrade({
      config: createConfig(home),
      currentVersion: "1.1.0",
      channel: "stable",
      fetchImpl: fetchForReleases([release("1.2.0", false)]),
      runCommand: runCommand as unknown as RunCommand,
      platform: "darwin",
      spawnHelper: false
    })).rejects.toThrow("当前托管服务没有使用 Twinny runner");
  });
});

function release(
  version: string,
  prerelease: boolean,
  extra: Record<string, unknown> = {},
  digest = `sha256:${packageSha256}`
) {
  return {
    tag_name: version,
    draft: false,
    prerelease,
    published_at: "2026-06-05T01:02:03.000Z",
    assets: [{
      name: `codex-twinny-bridge-${version}.tgz`,
      state: "uploaded",
      digest,
      browser_download_url: `https://github.com/OrekiDawson/codex-twinny-bridge/releases/download/${version}/codex-twinny-bridge-${version}.tgz`
    }],
    ...extra
  };
}

function fetchForReleases(releases: unknown[], archive = packageBytes) {
  return vi.fn(async (input: string | URL | Request) => {
    if (String(input).startsWith("https://api.github.com/")) {
      return new Response(JSON.stringify(releases), { status: 200, headers: { "content-type": "application/json" } });
    }
    return new Response(new ReadableStream({
      start(controller) {
        controller.enqueue(archive.subarray(0, 5));
        controller.enqueue(archive.subarray(5));
        controller.close();
      }
    }), { status: 200 });
  }) as unknown as typeof fetch;
}

async function tempHome(): Promise<string> {
  const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-updater-"));
  tempDirs.push(home);
  const 清单路径 = path.join(twinnyRunnerDir(home), "node_modules", "codex-twinny-bridge", "package.json");
  await fs.mkdir(path.dirname(清单路径), { recursive: true });
  await fs.writeFile(清单路径, JSON.stringify({ version: "1.1.0" }));
  return home;
}

function createConfig(home: string) {
  return createTwinnyConfig({
    home,
    homeRandom: "0123456789abcdef0123456789abcdef",
    auth: { larkAppId: "cli_test", larkBrand: "feishu", ownerOpenId: "ou_owner", displayName: "Owner" },
    profiles: {
      host: {},
      guest: {}
    }
  });
}
