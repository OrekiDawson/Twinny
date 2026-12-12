#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const targets = {
  "linux:x64": "x86_64-unknown-linux-gnu",
  "win32:x64": "x86_64-pc-windows-msvc",
  "darwin:x64": "x86_64-apple-darwin",
  "darwin:arm64": "aarch64-apple-darwin"
};
const platform = `${process.platform}:${process.arch}`;
const target = targets[platform];
if (!target) {
  console.error(`当前平台没有可用的 Twinny 重试设置程序（${platform}）`);
  process.exit(1);
}
const name = process.platform === "win32" ? "twinny-retry.exe" : "twinny-retry";
const executable = fileURLToPath(new URL(`./native/${target}/${name}`, import.meta.url));
const result = spawnSync(executable, process.argv.slice(2), { stdio: "inherit", windowsHide: true });
if (result.error) console.error(`无法启动 Twinny 重试设置程序（${result.error.code}）`);
process.exitCode = result.status ?? (result.signal === "SIGINT" ? 130 : 1);
