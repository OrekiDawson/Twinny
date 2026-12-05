import fs from "node:fs/promises";
import { createReadStream } from "node:fs";
import { createHash, randomUUID } from "node:crypto";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { execa } from "execa";
import { readConfigStatus } from "../config/index.js";
import { acquireTwinnyLock } from "../lock/index.js";
import { restartLaunchAgent } from "../launchd/install.js";
import {
  launchAgentLabelForHomeRandom,
  launchAgentPlistPathForLabel,
  launchDaemonPlistPathForLabel,
  launchAgentUsesEntrypoint
} from "../launchd/plist.js";
import { twinnyRunnerBinaryPath, twinnyRunnerDir } from "../platform/runner.js";
import { resolveManagedServiceKind, restartManagedService, type ManagedServiceKind } from "../service/index.js";
import { systemdUserServicePathForHomeRandom } from "../systemd/install.js";
import type { LaunchdServiceMode } from "../types.js";
import { windowsTaskUsesEntrypoint } from "../windows/task.js";

export { twinnyRunnerBinaryPath, twinnyRunnerDir } from "../platform/runner.js";

type CommandRunner = typeof execa;
type UpdateOutput = Pick<NodeJS.WriteStream, "write">;
type RestartLaunchAgentFn = typeof restartLaunchAgent;
type RestartManagedServiceFn = typeof restartManagedService;

export interface RunUpdateCommandOptions {
  home?: string;
  restart?: boolean;
  packageSpec?: string;
  registry?: string;
  runCommand?: CommandRunner;
  restartLaunchAgent?: RestartLaunchAgentFn;
  restartManagedService?: RestartManagedServiceFn;
  stdout?: UpdateOutput;
  platform?: NodeJS.Platform;
  launchAgentPlistPath?: string;
  serviceFilePath?: string;
}

export interface UpdateRunnerResult {
  home: string;
  runnerDir: string;
  runnerBinary: string;
  packageSpec: string;
  managedServiceUsesRunner: boolean;
  launchAgentUsesRunner: boolean;
  restarted: boolean;
}

export async function runUpdateCommand(options: RunUpdateCommandOptions = {}): Promise<UpdateRunnerResult> {
  const output = options.stdout ?? process.stdout;
  const status = await readConfigStatus({ home: options.home });
  if (!status.exists || !status.complete || !status.config) {
    throw new Error(`Twinny home is not configured. Issues: ${status.issues.join("; ")}`);
  }

  const home = status.paths.home;
  const runnerDir = twinnyRunnerDir(home);
  const platform = options.platform ?? process.platform;
  const runnerBinary = twinnyRunnerBinaryPath(home, platform);
  const packageSpec = options.packageSpec ?? fileURLToPath(new URL("../../", import.meta.url));
  const registry = options.registry ?? status.config.upgrade.registry;
  const runCommand = options.runCommand ?? execa;
  const 更新锁 = await acquireTwinnyLock({ lockFile: path.join(status.paths.runtimeDir, "runner-update.lock") });
  try {
    if (options.packageSpec) {
      await installRunnerPackage(runnerDir, packageSpec, runCommand, registry);
    } else {
    const stage = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-runner-update-"));
    try {
      const packed = await runCommand("npm", ["pack", "--ignore-scripts", "--silent", "--json", "--pack-destination", stage, packageSpec], { stdio: "pipe" });
      const result: unknown = JSON.parse(packed.stdout);
      const filename = Array.isArray(result) && result.length === 1 && typeof result[0]?.filename === "string" ? result[0].filename : "";
      if (!/^[^/\\]+\.tgz$/.test(filename) || path.basename(filename) !== filename) {
        throw new Error("npm pack did not return a safe archive filename");
      }
      const files: unknown = Array.isArray(result) ? result[0]?.files : undefined;
      if (!Array.isArray(files) || !files.some((file: unknown) =>
        file !== null && typeof file === "object" && "path" in file && file.path === "dist/main.js"
      )) {
        throw new Error("Twinny package is missing dist/main.js; build the package before updating");
      }
      const 归档目录 = path.join(runnerDir, ".twinny-archives");
      await fs.mkdir(归档目录, { recursive: true });
      const 来源归档 = path.join(stage, filename);
      const 摘要 = await 计算归档摘要(来源归档);
      const 持久归档 = path.join(归档目录, `${摘要}.tgz`);
      let 需要写入 = false;
      try {
        需要写入 = await 计算归档摘要(持久归档) !== 摘要;
      } catch (error) {
        if (!isNodeError(error, "ENOENT")) throw error;
        需要写入 = true;
      }
      if (需要写入) {
        const 临时归档 = path.join(归档目录, `${randomUUID()}.tmp`);
        try {
          await fs.copyFile(来源归档, 临时归档);
          await fs.rename(临时归档, 持久归档);
        } finally {
          await fs.rm(临时归档, { force: true });
        }
      }
      await installRunnerPackage(runnerDir, 持久归档, runCommand, registry);
    } finally {
      await fs.rm(stage, { recursive: true, force: true });
    }
    }
  } finally {
    await 更新锁.release();
  }
  output.write(`Updated Twinny runner: ${runnerBinary}\n`);

  const serviceKind = await resolveManagedServiceKind({ platform });
  const managedServiceUsesRunner = await currentManagedServiceUsesRunner({
    kind: serviceKind,
    home,
    homeRandom: status.config.homeIdentity.random,
    launchdMode: status.config.service.launchd.mode,
    runnerBinary,
    serviceFilePath: options.serviceFilePath ?? options.launchAgentPlistPath
  });
  const launchAgentUsesRunner = managedServiceUsesRunner;
  const shouldRestart = options.restart ?? true;
  if (!shouldRestart) {
    output.write("Skipped restart. Run `codex-twinny-bridge restart` when you are ready to use the updated runner.\n");
    return { home, runnerDir, runnerBinary, packageSpec, managedServiceUsesRunner, launchAgentUsesRunner, restarted: false };
  }
  if (!managedServiceUsesRunner) {
    output.write(`Skipped restart because the current ${managedServiceLabel(serviceKind)} does not use the Twinny runner.\n`);
    output.write("Re-run `codex-twinny-bridge install` with npx if you want managed service updates to use this runner.\n");
    return { home, runnerDir, runnerBinary, packageSpec, managedServiceUsesRunner, launchAgentUsesRunner, restarted: false };
  }

  output.write("Restarting Twinny...\n");
  try {
    if (options.restartLaunchAgent) {
      await options.restartLaunchAgent({ home });
    } else {
      await (options.restartManagedService ?? restartManagedService)({ home, platform });
    }
  } catch (error) {
    throw new Error(`Twinny runner was updated, but restart failed: ${error instanceof Error ? error.message : String(error)}`, {
      cause: error
    });
  }
  output.write("Twinny restarted.\n");
  return { home, runnerDir, runnerBinary, packageSpec, managedServiceUsesRunner, launchAgentUsesRunner, restarted: true };
}

async function 计算归档摘要(归档: string): Promise<string> {
  const 摘要 = createHash("sha256");
  for await (const 数据 of createReadStream(归档)) 摘要.update(数据);
  return 摘要.digest("hex");
}

async function installRunnerPackage(
  runnerDir: string,
  packageSpec: string,
  runCommand: CommandRunner,
  registry?: string
): Promise<void> {
  const args = ["install", "--prefix", runnerDir, "--omit=dev", "--no-audit", "--no-fund", packageSpec];
  if (registry) {
    args.push("--registry", registry);
  }
  try {
    await runCommand("npm", args, {
      stdio: "pipe"
    });
  } catch (error) {
    const output = childProcessErrorOutput(error);
    throw new Error(output ? `failed to update Twinny runner:\n${output}` : "failed to update Twinny runner", {
      cause: error
    });
  }
}

async function currentLaunchAgentUsesRunner(input: {
  homeRandom: string;
  launchdMode: LaunchdServiceMode;
  runnerBinary: string;
  launchAgentPlistPath?: string;
}): Promise<boolean> {
  const label = launchAgentLabelForHomeRandom(input.homeRandom);
  const plistPath = input.launchAgentPlistPath
    ?? (input.launchdMode === "daemon" ? launchDaemonPlistPathForLabel(label) : launchAgentPlistPathForLabel(label));
  let plist: string;
  try {
    plist = await fs.readFile(plistPath, "utf8");
  } catch (error) {
    if (isNodeError(error, "ENOENT")) {
      return false;
    }
    throw error;
  }
  return launchAgentUsesEntrypoint(plist, input.runnerBinary);
}

async function currentManagedServiceUsesRunner(input: {
  kind: ManagedServiceKind;
  home: string;
  homeRandom: string;
  launchdMode: LaunchdServiceMode;
  runnerBinary: string;
  serviceFilePath?: string;
}): Promise<boolean> {
  if (input.kind === "launchd") {
    return currentLaunchAgentUsesRunner({
      homeRandom: input.homeRandom,
      launchdMode: input.launchdMode,
      runnerBinary: input.runnerBinary,
      launchAgentPlistPath: input.serviceFilePath
    });
  }
  if (input.kind === "systemd") {
    return textFileIncludes(input.serviceFilePath ?? systemdUserServicePathForHomeRandom(input.homeRandom), input.runnerBinary);
  }
  if (input.kind === "windows-task") {
    return windowsTaskUsesEntrypoint({
      home: input.home,
      entrypoint: input.runnerBinary,
      launcherPath: input.serviceFilePath
    });
  }
  return false;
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

function managedServiceLabel(kind: ManagedServiceKind): string {
  switch (kind) {
    case "launchd":
      return "LaunchAgent";
    case "systemd":
      return "systemd user service";
    case "windows-task":
      return "Windows scheduled task";
    case "manual":
      return "foreground runner";
  }
}

function childProcessErrorOutput(error: unknown): string {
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
