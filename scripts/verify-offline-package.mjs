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
  const 批处理入口 = path.join(prefix, "codex-twinny-bridge.cmd");
  const PowerShell入口 = path.join(prefix, "codex-twinny-bridge.ps1");
  const 批处理版本 = run("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", "& $env:TWINNY_TEST_BIN --version; exit $LASTEXITCODE"], { ...env, TWINNY_TEST_BIN: 批处理入口 });
  const PowerShell版本 = run("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", "& $env:TWINNY_TEST_BIN --version; exit $LASTEXITCODE"], { ...env, TWINNY_TEST_BIN: PowerShell入口 });
  if (批处理版本 !== PowerShell版本) throw new Error("CMD 与 PowerShell 入口返回的版本不一致");
  return 批处理版本;
}

function verifyInstalledRetry() {
  const firstHome = path.join(root, "retry home A");
  const secondHome = path.join(root, "retry home B");
  mkdirSync(firstHome);
  mkdirSync(secondHome);
  const retry = (args, shim = "cmd") => {
    if (process.platform !== "win32") return run(path.join(prefix, "bin", "twinny-retry"), args);
    return run("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command",
      "$arguments = @(ConvertFrom-Json $env:TWINNY_TEST_ARGS); & $env:TWINNY_TEST_BIN @arguments; exit $LASTEXITCODE"], {
      ...env,
      TWINNY_TEST_BIN: path.join(prefix, `twinny-retry.${shim}`),
      TWINNY_TEST_ARGS: JSON.stringify(args)
    });
  };
  if (!retry(["--help"]).includes("reset-defaults")) throw new Error("Installed retry help is unavailable");
  const configure = (home, ...args) => JSON.parse(retry([process.execPath, home, root, ...args]));
  configure(firstHome, "set-default", "request", "0");
  if (configure(firstHome, "show-default").requestMaxRetries !== 0 ||
      configure(secondHome, "show-default").requestMaxRetries !== null) {
    throw new Error("Installed retry command did not persist zero in the selected domain");
  }
  configure(firstHome, "set-default", "stream", "4");
  configure(firstHome, "set-default", "request", "inherit");
  const single = configure(firstHome, "show-default");
  if (single.requestMaxRetries !== null || single.streamMaxRetries !== 4) {
    throw new Error("Installed retry command did not restore inheritance");
  }
  configure(firstHome, "set-default", "request", "0");
  configure(secondHome, "set-default", "request", "7");
  configure(firstHome, "reset-defaults");
  const restored = configure(firstHome, "show-default");
  if (restored.requestMaxRetries !== null || restored.streamMaxRetries !== null ||
      configure(secondHome, "show-default").requestMaxRetries !== 7) {
    throw new Error("Installed retry command did not restore both defaults in the selected domain");
  }
  if (process.platform === "win32" && !retry(["--help"], "ps1").includes("reset-defaults")) {
    throw new Error("Installed PowerShell retry help is unavailable");
  }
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
  verifyInstalledRetry();
  const target = {
    "linux:x64": "x86_64-unknown-linux-gnu",
    "win32:x64": "x86_64-pc-windows-msvc",
    "darwin:x64": "x86_64-apple-darwin",
    "darwin:arm64": "aarch64-apple-darwin"
  }[`${process.platform}:${process.arch}`];
  if (!target) throw new Error(`Unsupported native bridge platform: ${process.platform}:${process.arch}`);
  const bridge = path.join(packageDir, "dist", "native", target, `twinny-app-server-bridge${process.platform === "win32" ? ".exe" : ""}`);
  const probe = spawnSync(bridge, [], { encoding: "utf8", timeout: 10000, windowsHide: process.platform === "win32" });
  if (probe.error || probe.status !== 1) throw new Error(`Native bridge failed to start: ${probe.error ?? probe.status}`);
  const response = JSON.parse(probe.stdout.trim());
  if (response.type !== "error" || response.message !== "missing --codex") throw new Error("Unexpected native bridge response");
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
