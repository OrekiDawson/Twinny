#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync, mkdirSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { assertStableUpgrade } from "./发行渠道.mjs";

const artifact = process.argv[2];
const expectedVersion = process.env.RELEASE_VERSION;
if (!artifact || !expectedVersion) throw new Error("Usage: RELEASE_VERSION=<version> node scripts/verify-offline-package.mjs <package.tgz>");
const packagePath = path.resolve(artifact);
const root = mkdtempSync(path.join(os.tmpdir(), "twinny-offline-package-"));
const prefix = path.join(root, "prefix");
const cache = path.join(root, "empty-cache");
const previousCache = path.join(root, "previous-cache");
const data = path.join(root, "user-data");
const marker = path.join(data, "history-and-goal-marker");
const npm = process.platform === "win32" ? process.execPath : "npm";
const npmArgs = process.platform === "win32"
  ? [path.join(path.dirname(process.execPath), "node_modules", "npm", "bin", "npm-cli.js")]
  : [];
const env = { ...process.env, TWINNY_HOME: data, npm_config_registry: "http://127.0.0.1:9" };
const onlineEnv = { ...env, npm_config_registry: "https://registry.npmjs.org" };
const upgradeFromLatest = process.argv[3] === "--upgrade-from-latest";
if (process.argv[3] && !upgradeFromLatest) throw new Error("Unknown verification option");

function run(command, args, runEnv = env) {
  const result = spawnSync(command, args, { env: runEnv, encoding: "utf8", windowsHide: process.platform === "win32" });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(`${command} failed (${result.status}): ${result.stderr}`);
  return result.stdout.trim();
}

function installedCommandVersion() {
  const bin = path.join(prefix, process.platform === "win32" ? "codex-twinny-bridge.cmd" : "bin/codex-twinny-bridge");
  return process.platform === "win32"
    ? run("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", "& $env:TWINNY_TEST_BIN --version; exit $LASTEXITCODE"], { ...env, TWINNY_TEST_BIN: bin })
    : run(bin, ["--version"]);
}

try {
  mkdirSync(data);
  writeFileSync(marker, "preserve user data\n");
  const install = ["install", "--global", "--prefix", prefix, "--cache", cache, "--offline", "--no-audit", "--no-fund", packagePath];
  const packageDir = process.platform === "win32"
    ? path.join(prefix, "node_modules", "codex-twinny-bridge")
    : path.join(prefix, "lib", "node_modules", "codex-twinny-bridge");
  let previousVersion;
  if (upgradeFromLatest) {
    previousVersion = JSON.parse(run(npm, [...npmArgs, "view", "codex-twinny-bridge@latest", "version", "--json"], onlineEnv));
    if (typeof previousVersion !== "string" || !/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(previousVersion)) throw new Error("Invalid previous stable version");
    run(npm, [...npmArgs, "install", "--global", "--prefix", prefix, "--cache", previousCache, "--no-audit", "--no-fund", `codex-twinny-bridge@${previousVersion}`], onlineEnv);
    if (installedCommandVersion() !== previousVersion) throw new Error("Previous version did not start");
  }
  run(npm, [...npmArgs, ...install]);
  const installedVersion = JSON.parse(readFileSync(path.join(packageDir, "package.json"), "utf8")).version;
  if (installedVersion !== expectedVersion) throw new Error(`Expected ${expectedVersion}, installed ${installedVersion}`);
  if (previousVersion) {
    assertStableUpgrade(previousVersion, installedVersion);
    if (readFileSync(marker, "utf8") !== "preserve user data\n") throw new Error("User data marker changed during upgrade");
  }
  const actualVersion = installedCommandVersion();
  if (actualVersion !== installedVersion) throw new Error(`Version mismatch: ${actualVersion} != ${installedVersion}`);
  run(process.execPath, ["--input-type=module", "-e",
    "import { pathToFileURL } from 'node:url'; await import(pathToFileURL(process.argv[1]).href)",
    path.join(packageDir, "dist", "app", "daemon.js")]);
  run(npm, [...npmArgs, ...install]);
  if (installedCommandVersion() !== installedVersion) throw new Error("Version mismatch after reinstall");
  run(npm, [...npmArgs, "uninstall", "--global", "--prefix", prefix, "--cache", cache, "--offline", "--no-audit", "--no-fund", "codex-twinny-bridge"]);
  if (readFileSync(marker, "utf8") !== "preserve user data\n") throw new Error("User data marker changed");
  process.stdout.write(`Offline package install, ${previousVersion ? `upgrade from ${previousVersion}, ` : ""}reinstall and uninstall passed: ${installedVersion}\n`);
} finally {
  rmSync(root, { recursive: true, force: true });
}
