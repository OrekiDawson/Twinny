import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseSemVer, releaseKind } from "./发行渠道.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const expected = process.argv[2];
const manifest = JSON.parse(readFileSync(path.join(root, "package.json"), "utf8"));

if (manifest.name !== "codex-twinny-bridge" || typeof manifest.version !== "string") {
  throw new Error("package.json must declare the Twinny application name and authoritative SemVer version");
}
parseSemVer(manifest.version);
if (expected) releaseKind(expected);

const versionJsonPath = path.join(root, "dist", "version.json");
const versionJsPath = path.join(root, "dist", "version.js");
const builtVersion = JSON.parse(readFileSync(versionJsonPath, "utf8")).version;
if (typeof builtVersion !== "string") throw new Error("dist/version.json is missing its version string");
parseSemVer(builtVersion);
if (expected && builtVersion !== expected) {
  throw new Error(`Built app version ${builtVersion} does not match release version ${expected}`);
}
const builtModule = readFileSync(versionJsPath, "utf8");
if (builtModule !== `export const TWINNY_VERSION = ${JSON.stringify(builtVersion)};\n`) {
  throw new Error("CLI/runtime version differs from dist/version.json");
}

const tauriConfig = path.join(root, "src-tauri", "tauri.conf.json");
if (existsSync(tauriConfig)) {
  const tauriVersion = JSON.parse(readFileSync(tauriConfig, "utf8")).version;
  if (tauriVersion !== builtVersion) {
    throw new Error(`Tauri app version ${tauriVersion} does not match ${builtVersion}`);
  }
}

console.log(`Twinny application version is consistent: ${builtVersion} (source authority ${manifest.version})`);
