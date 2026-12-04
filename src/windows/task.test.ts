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

  it.skipIf(process.platform !== "win32")("preserves literal percent and exclamation characters in native task paths", async () => {
    const root = await tempHome();
    const home = path.join(root, "Twinny %TWINNY_TEST_LABEL% !TWINNY_TEST_LABEL!");
    const entrypoint = path.join(home, "runner.cmd");
    const logPath = path.join(home, "output.log");
    const launcherPath = path.join(root, "launcher.cmd");
    await fs.mkdir(home, { recursive: true });
    await fs.writeFile(entrypoint, "@echo off\r\nset TWINNY_TEST_VALUE\r\nexit /b 0\r\n");
    await fs.writeFile(launcherPath, createWindowsTaskLauncher({
      twinnyHome: home,
      entrypoint,
      logPath,
      environment: { TWINNY_TEST_VALUE: "%TWINNY_TEST_LABEL% !TWINNY_TEST_LABEL!" }
    }));
    const result = spawnSync(process.env.ComSpec || "cmd.exe", ["/d", "/v:on", "/c", "launcher.cmd"], {
      cwd: root,
      encoding: "utf8",
      env: { ...process.env, TWINNY_TEST_LABEL: "expanded" }
    });
    expect(result.status, result.stderr).toBe(0);
    expect(await fs.readFile(logPath, "utf8")).toContain("TWINNY_TEST_VALUE=%TWINNY_TEST_LABEL% !TWINNY_TEST_LABEL!");
    await expect(windowsTaskUsesEntrypoint({ home, entrypoint, launcherPath })).resolves.toBe(true);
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
});

async function tempHome(): Promise<string> {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-windows-task-"));
  tempDirs.push(dir);
  return dir;
}
