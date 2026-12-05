import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { execa } from "execa";
import { afterEach, describe, expect, it, vi } from "vitest";
import { bootstrapTwinnyHome, createTwinnyConfig } from "../config/index.js";
import { createLaunchAgentPlist, launchAgentLabelForHomeRandom } from "../launchd/plist.js";
import { createWindowsTaskLauncher, windowsTaskLauncherPath } from "../windows/task.js";
import { runUpdateCommand, twinnyRunnerBinaryPath, twinnyRunnerDir } from "./update.js";

type UpdateOptions = NonNullable<Parameters<typeof runUpdateCommand>[0]>;
type UpdateCommandRunner = NonNullable<UpdateOptions["runCommand"]>;
type RestartLaunchAgent = NonNullable<UpdateOptions["restartLaunchAgent"]>;
type RestartManagedService = NonNullable<UpdateOptions["restartManagedService"]>;

const tempDirs: string[] = [];

afterEach(async () => {
  await Promise.all(tempDirs.splice(0).map((dir) => fs.rm(dir, { recursive: true, force: true })));
});

describe("update command", () => {
  it("rejects a concurrent runner update while installation is in progress", async () => {
    const home = await configuredHome();
    let 放行!: () => void;
    let 已开始!: () => void;
    const 等待安装 = new Promise<void>((resolve) => { 放行 = resolve; });
    const 安装开始 = new Promise<void>((resolve) => { 已开始 = resolve; });
    const runCommand = vi.fn(async () => {
      已开始();
      await 等待安装;
      return { stdout: "", stderr: "", exitCode: 0 };
    });
    const options = { home, restart: false, packageSpec: "fixture", runCommand: runCommand as unknown as UpdateCommandRunner, stdout: createOutput().writer };
    const 首次更新 = runUpdateCommand(options);
    await 安装开始;
    try {
      await expect(runUpdateCommand(options)).rejects.toThrow();
      expect(runCommand).toHaveBeenCalledTimes(1);
    } finally {
      放行();
      await 首次更新;
    }
  });

  it("installs a temporary archive of the currently executing package", async () => {
    const home = await configuredHome();
    const runCommand = vi.fn(async (_command: string, args: string[]) => {
      if (args[0] === "pack") await fs.writeFile(path.join(args[args.indexOf("--pack-destination") + 1]!, "twinny.tgz"), "archive");
      return { stdout: args[0] === "pack" ? '[{"filename":"twinny.tgz","files":[{"path":"dist/main.js"}]}]' : "", stderr: "", exitCode: 0 };
    });
    const output = createOutput();

    await expect(runUpdateCommand({
      home,
      platform: "darwin",
      restart: false,
      runCommand: runCommand as unknown as UpdateCommandRunner,
      stdout: output.writer,
      launchAgentPlistPath: path.join(home, "missing.plist")
    })).resolves.toMatchObject({ packageSpec: expect.any(String) });

    expect(runCommand).toHaveBeenCalledWith(
      "npm",
      ["install", "--prefix", twinnyRunnerDir(home), "--omit=dev", "--no-audit", "--no-fund", expect.stringMatching(/\.twinny-archives[/\\].+\.tgz$/)],
      expect.objectContaining({ stdio: "pipe" })
    );
    expect(runCommand.mock.calls[0][1]).toContain("--ignore-scripts");
    await runUpdateCommand({ home, platform: "darwin", restart: false, runCommand: runCommand as unknown as UpdateCommandRunner, stdout: output.writer });
    const 归档目录 = path.join(twinnyRunnerDir(home), ".twinny-archives");
    const 归档 = await fs.readdir(归档目录);
    expect(归档).toHaveLength(1);
    await fs.writeFile(path.join(归档目录, 归档[0]!), "corrupted");
    await runUpdateCommand({ home, platform: "darwin", restart: false, runCommand: runCommand as unknown as UpdateCommandRunner, stdout: output.writer });
    expect(await fs.readFile(path.join(归档目录, 归档[0]!), "utf8")).toBe("archive");
  });

  it("reinstalls from the lockfile after the temporary pack directory is removed", async () => {
    const home = await configuredHome();
    const fixture = path.join(home, "built-package");
    await fs.mkdir(path.join(fixture, "dist"), { recursive: true });
    await fs.writeFile(path.join(fixture, "package.json"), JSON.stringify({ name: "twinny-runner-fixture", version: "1.0.0", bin: { "twinny-fixture": "dist/main.js" } }));
    await fs.writeFile(path.join(fixture, "dist", "main.js"), "console.log('fixture');\n");
    const runCommand = vi.fn(async (command: string, args: string[]) => {
      const actual = args[0] === "pack" ? [...args.slice(0, -1), fixture] : [...args, "--offline", "--ignore-scripts"];
      return execa(command, actual, { stdio: "pipe" });
    });
    await runUpdateCommand({ home, restart: false, runCommand: runCommand as unknown as UpdateCommandRunner, stdout: createOutput().writer });
    const runner = twinnyRunnerDir(home);
    const lock = JSON.parse(await fs.readFile(path.join(runner, "package-lock.json"), "utf8"));
    expect(lock.packages[""].dependencies["twinny-runner-fixture"]).toContain(".twinny-archives");
    const resolved = lock.packages["node_modules/twinny-runner-fixture"].resolved;
    expect(resolved).toMatch(/^file:/);
    expect((await fs.stat(path.resolve(runner, resolved.slice("file:".length)))).isFile()).toBe(true);
    const cache = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-reinstall-cache-"));
    tempDirs.push(cache);
    await execa("npm", ["ci", "--prefix", runner, "--cache", cache, "--offline", "--ignore-scripts", "--no-audit", "--no-fund"], { stdio: "pipe" });
    expect(await fs.readFile(path.join(runner, "node_modules", "twinny-runner-fixture", "dist", "main.js"), "utf8")).toContain("fixture");
  }, 30_000);

  it("rejects a package missing its CLI entry before changing the runner", async () => {
    const home = await configuredHome();
    const fixture = path.join(home, "unbuilt-package");
    await fs.mkdir(fixture);
    await fs.writeFile(path.join(fixture, "package.json"), JSON.stringify({ name: "unbuilt-twinny", version: "1.0.0", bin: "dist/main.js" }));
    const runCommand = vi.fn(async (_command: string, args: string[]) => {
      if (args[0] !== "pack") throw new Error("runner must not be installed");
      return execa("npm", [...args.slice(0, -1), fixture], { stdio: "pipe" });
    });
    await expect(runUpdateCommand({
      home,
      runCommand: runCommand as unknown as UpdateCommandRunner,
      stdout: createOutput().writer
    })).rejects.toThrow("missing dist/main.js");
    expect(runCommand).toHaveBeenCalledTimes(1);
  });

  it("rejects an unsafe archive name without installing or restarting", async () => {
    const home = await configuredHome();
    const runCommand = vi.fn(async () => ({ stdout: '[{"filename":"../escape.tgz"}]', stderr: "", exitCode: 0 }));
    const restartLaunchAgent = vi.fn();
    await expect(runUpdateCommand({
      home,
      platform: "darwin",
      runCommand: runCommand as unknown as UpdateCommandRunner,
      restartLaunchAgent: restartLaunchAgent as unknown as RestartLaunchAgent,
      stdout: createOutput().writer
    })).rejects.toThrow("safe archive filename");
    expect(runCommand).toHaveBeenCalledTimes(1);
    expect(restartLaunchAgent).not.toHaveBeenCalled();
  });

  it("updates the home runner and restarts when LaunchAgent uses the runner", async () => {
    const home = await configuredHome();
    const plistPath = await writeLaunchAgentPlist(home, { entrypoint: twinnyRunnerBinaryPath(home, "darwin") });
    const runCommand = vi.fn(async () => ({ stdout: "", stderr: "", exitCode: 0 }));
    const restartLaunchAgent = vi.fn(async () => undefined);
    const output = createOutput();

    await expect(runUpdateCommand({
      home,
      platform: "darwin",
      packageSpec: "codex-twinny-bridge@latest",
      runCommand: runCommand as unknown as UpdateCommandRunner,
      restartLaunchAgent: restartLaunchAgent as unknown as RestartLaunchAgent,
      stdout: output.writer,
      launchAgentPlistPath: plistPath
    })).resolves.toMatchObject({
      home,
      runnerDir: twinnyRunnerDir(home),
      runnerBinary: twinnyRunnerBinaryPath(home, "darwin"),
      packageSpec: "codex-twinny-bridge@latest",
      launchAgentUsesRunner: true,
      restarted: true
    });

    expect(runCommand).toHaveBeenCalledWith(
      "npm",
      ["install", "--prefix", twinnyRunnerDir(home), "--omit=dev", "--no-audit", "--no-fund", "codex-twinny-bridge@latest"],
      expect.objectContaining({ stdio: "pipe" })
    );
    expect(restartLaunchAgent).toHaveBeenCalledWith({ home });
    expect(output.raw()).toContain("Updated Twinny runner");
    expect(output.raw()).toContain("Twinny restarted");
  });

  it("updates without restart when requested", async () => {
    const home = await configuredHome();
    const runCommand = vi.fn(async () => ({ stdout: "", stderr: "", exitCode: 0 }));
    const restartLaunchAgent = vi.fn(async () => undefined);
    const output = createOutput();

    await expect(runUpdateCommand({
      home,
      platform: "darwin",
      restart: false,
      packageSpec: "codex-twinny-bridge@next",
      runCommand: runCommand as unknown as UpdateCommandRunner,
      restartLaunchAgent: restartLaunchAgent as unknown as RestartLaunchAgent,
      stdout: output.writer,
      launchAgentPlistPath: path.join(home, "missing.plist")
    })).resolves.toMatchObject({
      packageSpec: "codex-twinny-bridge@next",
      launchAgentUsesRunner: false,
      restarted: false
    });

    expect(restartLaunchAgent).not.toHaveBeenCalled();
    expect(output.raw()).toContain("Skipped restart");
  });

  it("uses the configured npm registry when updating the runner", async () => {
    const home = await configuredHome({ registry: "https://registry.example.test" });
    const runCommand = vi.fn(async () => ({ stdout: "", stderr: "", exitCode: 0 }));

    await expect(runUpdateCommand({
      home,
      platform: "darwin",
      restart: false,
      packageSpec: "codex-twinny-bridge@latest",
      runCommand: runCommand as unknown as UpdateCommandRunner,
      stdout: createOutput().writer,
      launchAgentPlistPath: path.join(home, "missing.plist")
    })).resolves.toMatchObject({
      packageSpec: "codex-twinny-bridge@latest"
    });

    expect(runCommand).toHaveBeenCalledWith(
      "npm",
      [
        "install",
        "--prefix",
        twinnyRunnerDir(home),
        "--omit=dev",
        "--no-audit",
        "--no-fund",
        "codex-twinny-bridge@latest",
        "--registry",
        "https://registry.example.test"
      ],
      expect.objectContaining({ stdio: "pipe" })
    );
  });

  it("skips automatic restart when LaunchAgent does not use the runner", async () => {
    const home = await configuredHome();
    const plistPath = await writeLaunchAgentPlist(home, { entrypoint: "/usr/local/bin/twinny" });
    const runCommand = vi.fn(async () => ({ stdout: "", stderr: "", exitCode: 0 }));
    const restartLaunchAgent = vi.fn(async () => undefined);
    const output = createOutput();

    await expect(runUpdateCommand({
      home,
      platform: "darwin",
      packageSpec: "codex-twinny-bridge@latest",
      runCommand: runCommand as unknown as UpdateCommandRunner,
      restartLaunchAgent: restartLaunchAgent as unknown as RestartLaunchAgent,
      stdout: output.writer,
      launchAgentPlistPath: plistPath
    })).resolves.toMatchObject({
      launchAgentUsesRunner: false,
      restarted: false
    });

    expect(restartLaunchAgent).not.toHaveBeenCalled();
    expect(output.raw()).toContain("does not use the Twinny runner");
  });

  it("restarts Windows scheduled task installations that use the runner", async () => {
    const home = await configuredHome();
    const runnerBinary = twinnyRunnerBinaryPath(home, "win32");
    const launcherPath = windowsTaskLauncherPath(home);
    await fs.mkdir(path.dirname(launcherPath), { recursive: true });
    await fs.writeFile(launcherPath, createWindowsTaskLauncher({
      twinnyHome: home,
      entrypoint: runnerBinary
    }), "utf8");
    const runCommand = vi.fn(async () => ({ stdout: "", stderr: "", exitCode: 0 }));
    const restartManagedService = vi.fn(async () => undefined);

    await expect(runUpdateCommand({
      home,
      platform: "win32",
      packageSpec: "codex-twinny-bridge@latest",
      runCommand: runCommand as unknown as UpdateCommandRunner,
      restartManagedService: restartManagedService as unknown as RestartManagedService,
      stdout: createOutput().writer
    })).resolves.toMatchObject({
      runnerBinary,
      managedServiceUsesRunner: true,
      restarted: true
    });

    expect(restartManagedService).toHaveBeenCalledWith({ home, platform: "win32" });
  });
});

async function configuredHome(options: { registry?: string } = {}): Promise<string> {
  const home = await tempHome();
  const homeRandom = "0123456789abcdef0123456789abcdef";
  await bootstrapTwinnyHome(createTwinnyConfig({
    home,
    homeRandom,
    codex: { binary: "codex" },
    auth: {
      larkAppId: "cli_test",
      larkBrand: "feishu",
      ownerOpenId: "ou_owner",
      displayName: "Owner"
    },
    ...(options.registry ? { upgrade: { registry: options.registry } } : {}),
    profiles: {
      host: {},
      guest: {}
    }
  }));
  return home;
}

async function writeLaunchAgentPlist(home: string, input: { entrypoint: string }): Promise<string> {
  const homeRandom = "0123456789abcdef0123456789abcdef";
  const label = launchAgentLabelForHomeRandom(homeRandom);
  const plistPath = path.join(home, `${label}.plist`);
  await fs.writeFile(plistPath, createLaunchAgentPlist({
    label,
    twinnyHome: home,
    entrypoint: input.entrypoint
  }), "utf8");
  return plistPath;
}

async function tempHome(): Promise<string> {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-update-"));
  tempDirs.push(dir);
  return dir;
}

function createOutput(): {
  writer: UpdateOptions["stdout"];
  raw: () => string;
} {
  const chunks: string[] = [];
  return {
    writer: {
      write: (chunk: string) => {
        chunks.push(chunk);
        return true;
      }
    } as UpdateOptions["stdout"],
    raw: () => chunks.join("")
  };
}

async function readPackageIdentity(): Promise<{ name: string; version: string }> {
  const raw = JSON.parse(await fs.readFile(new URL("../../package.json", import.meta.url), "utf8")) as {
    name: string;
    version: string;
  };
  return { name: raw.name, version: raw.version };
}
