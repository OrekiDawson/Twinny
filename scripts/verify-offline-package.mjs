#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync, mkdirSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const artifact = process.argv[2];
const expectedVersion = process.env.RELEASE_VERSION;
if (!artifact || !expectedVersion) throw new Error("Usage: RELEASE_VERSION=<version> node scripts/verify-offline-package.mjs <package.tgz>");
const packagePath = path.resolve(artifact);
const root = mkdtempSync(path.join(os.tmpdir(), "twinny-offline-package-"));
const prefix = path.join(root, "prefix");
const cache = path.join(root, "empty-cache");
const 上一发行目录 = path.join(root, "previous-github-release");
const 上一版本缓存 = path.join(root, "previous-version-cache");
const data = path.join(root, "user-data");
const marker = path.join(data, "history-and-goal-marker");
const npm = process.platform === "win32" ? process.execPath : "npm";
const 上一版本安装环境 = { ...process.env, TWINNY_HOME: data, npm_config_registry: "https://registry.npmjs.org/" };
const npmArgs = process.platform === "win32"
  ? [path.join(path.dirname(process.execPath), "node_modules", "npm", "bin", "npm-cli.js")]
  : [];
const env = { ...process.env, TWINNY_HOME: data, npm_config_registry: "http://127.0.0.1:9" };
const 从GitHub稳定版升级 = ["--upgrade-from-github-stable", "--upgrade-from-latest"].includes(process.argv[3]);
if (process.argv[3] && !从GitHub稳定版升级) throw new Error("Unknown verification option");
if (process.argv.length > 4) throw new Error("Unexpected verification argument");
const 工具链 = "uv";
const 项目目录 = fileURLToPath(new URL("../", import.meta.url));
const 发行脚本 = fileURLToPath(new URL("./发行渠道.py", import.meta.url));
const 基线脚本 = fileURLToPath(new URL("./上一稳定版发行基线.py", import.meta.url));
if (从GitHub稳定版升级 && run(工具链, ["run", "--locked", "--project", 项目目录, "python", 发行脚本, "kind", expectedVersion]) !== "stable") throw new Error("GitHub stable-upgrade verification requires a stable candidate version");

function run(command, args, runEnv = env) {
  const result = spawnSync(command, args, { env: runEnv, encoding: "utf8", windowsHide: process.platform === "win32" });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(`${command} failed (${result.status}): ${result.stderr}`);
  return result.stdout.trim();
}

function installedCommandVersion() {
  if (process.platform !== "win32") return run(path.join(prefix, "bin/codex-twinny-bridge"), ["--version"]);
  const cmd = path.join(prefix, "codex-twinny-bridge.cmd");
  const ps1 = path.join(prefix, "codex-twinny-bridge.ps1");
  const cmdVersion = run("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", "& $env:TWINNY_TEST_BIN --version; exit $LASTEXITCODE"], { ...env, TWINNY_TEST_BIN: cmd });
  const psVersion = run("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", "& $env:TWINNY_TEST_BIN --version; exit $LASTEXITCODE"], { ...env, TWINNY_TEST_BIN: ps1 });
  if (cmdVersion !== psVersion) throw new Error("CMD and PowerShell entry points returned different versions");
  return cmdVersion;
}

try {
  mkdirSync(data);
  writeFileSync(marker, "preserve user data\n");
  const install = ["install", "--global", "--prefix", prefix, "--cache", cache, "--offline", "--no-audit", "--no-fund", packagePath];
  const packageDir = process.platform === "win32"
    ? path.join(prefix, "node_modules", "codex-twinny-bridge")
    : path.join(prefix, "lib", "node_modules", "codex-twinny-bridge");
  let 上一版本;
  if (从GitHub稳定版升级) {
    const 下载结果 = JSON.parse(run(工具链, ["run", "--locked", "--project", 项目目录, "python", 基线脚本, expectedVersion, 上一发行目录]));
    run(npm, [...npmArgs, "install", "--global", "--prefix", prefix, "--cache", 上一版本缓存, "--no-audit", "--no-fund", path.join(上一发行目录, 下载结果.filename)], 上一版本安装环境);
    if (installedCommandVersion() !== 下载结果.version) throw new Error("Previous GitHub stable release did not start");
    上一版本 = 下载结果.version;
  }
  run(npm, [...npmArgs, ...install]);
  const installedVersion = JSON.parse(readFileSync(path.join(packageDir, "package.json"), "utf8")).version;
  if (installedVersion !== expectedVersion) throw new Error(`Expected ${expectedVersion}, installed ${installedVersion}`);
  if (上一版本 && readFileSync(marker, "utf8") !== "preserve user data\n") throw new Error("User data marker changed during GitHub stable upgrade");
  const actualVersion = installedCommandVersion();
  if (actualVersion !== installedVersion) throw new Error(`Version mismatch: ${actualVersion} != ${installedVersion}`);
  run(process.execPath, ["--input-type=module", "-e",
    "import { pathToFileURL } from 'node:url'; await import(pathToFileURL(process.argv[1]).href)",
    path.join(packageDir, "dist", "app", "daemon.js")]);
  run(npm, [...npmArgs, ...install]);
  if (installedCommandVersion() !== installedVersion) throw new Error("Version mismatch after reinstall");
  run(npm, [...npmArgs, "uninstall", "--global", "--prefix", prefix, "--cache", cache, "--offline", "--no-audit", "--no-fund", "codex-twinny-bridge"]);
  if (readFileSync(marker, "utf8") !== "preserve user data\n") throw new Error("User data marker changed");
  process.stdout.write(`Offline package install, ${上一版本 ? `upgrade from GitHub stable ${上一版本}, ` : ""}reinstall and uninstall passed: ${installedVersion}\n`);
} finally {
  rmSync(root, { recursive: true, force: true });
}
