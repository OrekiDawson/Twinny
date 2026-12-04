import { spawnSync } from "node:child_process";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  createWindowsTaskLauncher,
  windowsTaskLauncherPath,
  windowsTaskNameForHomeRandom,
  windowsTaskUsesEntrypoint
} from "./task.js";

const tempDirs: string[] = [];

afterEach(async () => {
  await Promise.all(tempDirs.splice(0).map((dir) => fs.rm(dir, { recursive: true, force: true })));
});

describe("Windows scheduled task support", () => {
  it("creates a stable per-home scheduled task name", () => {
    expect(windowsTaskNameForHomeRandom("A".repeat(32))).toMatch(/^\\CodexTwinnyBridge\\codex-twinny-bridge-[a-f0-9]{16}$/);
    expect(windowsTaskNameForHomeRandom("A".repeat(32))).toBe(windowsTaskNameForHomeRandom("a".repeat(32)));
  });

  it("writes a launcher that runs Twinny and redirects logs", () => {
    const launcher = createWindowsTaskLauncher({
      twinnyHome: "C:\\Users\\tester\\.twinny",
      entrypoint: "C:\\Users\\tester\\.twinny\\runner\\node_modules\\.bin\\codex-twinny-bridge.cmd",
      environment: {
        PATH: "C:\\Tools",
        TWINNY_HOME: "ignored",
        INVALID_KEY_NAME: "ignored"
      },
      logPath: "C:\\Users\\tester\\AppData\\Local\\Codex Twinny Bridge\\logs\\codex-twinny-bridge-task.log"
    });

    expect(launcher).toContain("set \"TWINNY_HOME=C:\\Users\\tester\\.twinny\"");
    expect(launcher).toContain("call \"C:\\Users\\tester\\.twinny\\runner\\node_modules\\.bin\\codex-twinny-bridge.cmd\" run");
    expect(launcher).toContain(">> \"C:\\Users\\tester\\AppData\\Local\\Codex Twinny Bridge\\logs\\codex-twinny-bridge-task.log\" 2>&1");
  });

  it.skipIf(process.platform !== "win32")("preserves literal percent and exclamation characters in a scheduled task path", async (context) => {
    const root = await tempHome();
    const home = path.join(root, "Twinny %TWINNY_TEST_LABEL% !TWINNY_TEST_LABEL!");
    const entrypoint = path.join(home, "runtime", "twinny-task.cmd");
    const logPath = path.join(home, "output.log");
    const taskName = `\\CodexTwinnyBridge\\codex-twinny-bridge-test-${process.pid}-${Date.now()}`;
    const launcherPath = entrypoint;
    await fs.mkdir(path.dirname(entrypoint), { recursive: true });
    await fs.writeFile(path.join(home, "runtime", "runner.cmd"), "@echo off\r\nset TWINNY_TEST_VALUE\r\nexit /b 0\r\n");
    await fs.writeFile(launcherPath, createWindowsTaskLauncher({
      twinnyHome: home,
      entrypoint: path.join(home, "runtime", "runner.cmd"),
      logPath,
      environment: { TWINNY_TEST_VALUE: "%TWINNY_TEST_LABEL% !TWINNY_TEST_LABEL!" }
    }));
    try {
      const create = runSchtasks([
        "/Create", "/TN", taskName, "/TR", `"${launcherPath}"`, "/SC", "ONLOGON", "/RL", "LIMITED", "/F"
      ], false);
      if (create.status !== 0 && isAccessDenied(create) && process.env.TWINNY_TEST_TASK_SCHEDULER_UNAVAILABLE === "1") {
        context.skip("Task Scheduler denied task creation in this managed Windows execution environment (0x80070005).");
      }
      expect(create.error).toBeUndefined();
      expect(create.status, decodeSchtasksOutput(create)).toBe(0);
      runSchtasks(["/Run", "/TN", taskName]);
      await expect.poll(async () => fs.readFile(logPath, "utf8").catch(() => ""), { timeout: 10_000 })
        .toContain("TWINNY_TEST_VALUE=%TWINNY_TEST_LABEL% !TWINNY_TEST_LABEL!");
      await expect(windowsTaskUsesEntrypoint({ home, entrypoint: path.join(home, "runtime", "runner.cmd"), launcherPath }))
        .resolves.toBe(true);
    } finally {
      runSchtasks(["/Delete", "/TN", taskName, "/F"], false);
    }
  });

  it("detects whether a task launcher uses the runner binary", async () => {
    const home = await tempHome();
    const runner = path.join(home, "runner", "node_modules", ".bin", "twinny.cmd");
    await fs.mkdir(path.dirname(windowsTaskLauncherPath(home)), { recursive: true });
    await fs.writeFile(windowsTaskLauncherPath(home), createWindowsTaskLauncher({
      twinnyHome: home,
      entrypoint: runner
    }), "utf8");

    await expect(windowsTaskUsesEntrypoint({ home, entrypoint: runner })).resolves.toBe(true);
    await expect(windowsTaskUsesEntrypoint({ home, entrypoint: path.join(home, "other.cmd") })).resolves.toBe(false);
  });

  it("recognizes the runner command when launcher whitespace changes", async () => {
    const home = await tempHome();
    const runner = path.join(home, "runner", "node_modules", ".bin", "twinny.cmd");
    const launcherPath = windowsTaskLauncherPath(home);
    const launcher = createWindowsTaskLauncher({ twinnyHome: home, entrypoint: runner });
    const lines = launcher.split(/\r?\n/);
    const commandLine = lines.findIndex((line) => line.includes(runner));
    lines[commandLine] = `  ${lines[commandLine].replace(" >> ", "\t2>&1   >> ")}`;
    await fs.mkdir(path.dirname(launcherPath), { recursive: true });
    await fs.writeFile(launcherPath, lines.join("\r\n"), "utf8");

    await expect(windowsTaskUsesEntrypoint({ home, entrypoint: runner })).resolves.toBe(true);
  });
});

async function tempHome(): Promise<string> {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-windows-task-"));
  tempDirs.push(dir);
  return dir;
}

function runSchtasks(args: string[], expectSuccess = true) {
  const result = spawnSync("schtasks.exe", args, { windowsHide: true });
  if (expectSuccess) {
    expect(result.error, decodeSchtasksOutput(result)).toBeUndefined();
    expect(result.status, decodeSchtasksOutput(result)).toBe(0);
  }
  return result;
}

function decodeSchtasksOutput(result: ReturnType<typeof spawnSync>): string {
  return [result.stdout, result.stderr]
    .map((output) => Buffer.isBuffer(output) ? new TextDecoder("gbk").decode(output) : output ?? "")
    .join("\n");
}

function isAccessDenied(result: ReturnType<typeof spawnSync>): boolean {
  return /access is denied|拒绝访问|0x80070005/i.test(decodeSchtasksOutput(result));
}
