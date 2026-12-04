import os from "node:os";
import path from "node:path";
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import type { RuntimePaths } from "../types.js";

export const DEFAULT_TWINNY_HOME = "~/.codex-twinny-bridge";
export const DEFAULT_CODEX_HOME = "~/.codex-3rdparty";

export interface ResolveHomeOptions {
  env?: NodeJS.ProcessEnv;
  homeDir?: string;
  platform?: NodeJS.Platform;
  exists?: (filePath: string) => boolean;
}

export class TwinnyHomeConflictError extends Error {
  constructor(defaultHome: string, legacyHome: string) {
    super(
      `Twinny data exists in both "${defaultHome}" and "${legacyHome}". Set TWINNY_HOME to the directory to use; Twinny will not merge or overwrite either directory automatically.`
    );
    this.name = "TwinnyHomeConflictError";
  }
}

export function expandHomePath(input: string, homeDir = os.homedir()): string {
  if (input === "~") {
    return homeDir;
  }
  if (input.startsWith("~/")) {
    return path.join(homeDir, input.slice(2));
  }
  if (input.startsWith("~\\")) {
    return path.join(homeDir, input.slice(2));
  }
  return input;
}

export function resolveTwinnyHome(options: ResolveHomeOptions = {}): string {
  const env = options.env ?? process.env;
  const platform = options.platform ?? process.platform;
  const pathApi = platform === "win32" ? path.win32 : path.posix;
  const homeDir = options.homeDir ?? (platform === "win32" ? env.USERPROFILE?.trim() || os.homedir() : os.homedir());
  const configuredHome = env.TWINNY_HOME?.trim();
  if (configuredHome) {
    if (configuredHome === "~") {
      return pathApi.resolve(homeDir);
    }
    if (configuredHome.startsWith("~/") || configuredHome.startsWith("~\\")) {
      return pathApi.resolve(homeDir, configuredHome.slice(2));
    }
    return pathApi.resolve(configuredHome);
  }

  if (platform === "win32") {
    const defaultHome = pathApi.join(homeDir, "Twinny");
    const legacyHome = pathApi.join(homeDir, ".codex-twinny-bridge");
    const hasFile = options.exists ?? existsSync;
    const hasPersistentData = (home: string) => [
      "config.toml",
      "auth.json",
      "runtime/home-random",
      "runtime/secrets.json",
      "runtime/status.json",
      "sqlite/twinny.db"
    ].some((relativePath) => hasFile(pathApi.join(home, relativePath)));
    const defaultHasData = hasPersistentData(defaultHome);
    const legacyHasData = hasPersistentData(legacyHome);
    if (defaultHasData && legacyHasData) {
      throw new TwinnyHomeConflictError(defaultHome, legacyHome);
    }
    return pathApi.resolve(legacyHasData ? legacyHome : defaultHome);
  }

  return pathApi.resolve(homeDir, DEFAULT_TWINNY_HOME.slice(2));
}

export function createRuntimePaths(home = resolveTwinnyHome()): RuntimePaths {
  const resolvedHome = path.resolve(expandHomePath(home));
  const sqliteDir = path.join(resolvedHome, "sqlite");
  const runtimeDir = path.join(resolvedHome, "runtime");

  return {
    home: resolvedHome,
    configFile: path.join(resolvedHome, "config.toml"),
    authFile: path.join(resolvedHome, "auth.json"),
    homeRandomFile: path.join(runtimeDir, "home-random"),
    secretsFile: path.join(runtimeDir, "secrets.json"),
    sqliteDir,
    sqliteFile: path.join(sqliteDir, "twinny.db"),
    workspacesDir: path.join(resolvedHome, "workspaces"),
    runtimeDir,
    larkAssetsFile: path.join(runtimeDir, "lark-assets.json"),
    larkCliProfileFile: path.join(resolvedHome, "lark-cli-profile.json"),
    lockFile: path.join(runtimeDir, "twinny.lock"),
    statusFile: path.join(runtimeDir, "status.json"),
    logsDir: resolveLogsDir()
  };
}

function resolveLogsDir(): string {
  if (process.platform === "darwin") {
    return path.join(os.homedir(), "Library", "Logs", "codex-twinny-bridge");
  }
  if (process.platform === "win32") {
    return path.join(process.env.LOCALAPPDATA?.trim() || path.join(os.homedir(), "AppData", "Local"), "Twinny", "logs");
  }
  return path.join(process.env.XDG_STATE_HOME?.trim() || path.join(os.homedir(), ".local", "state"), "codex-twinny-bridge", "logs");
}

export function resolveBundledLogoPath(): string {
  return fileURLToPath(new URL("../../configs/logo.png", import.meta.url));
}

export function resolveBundledBannerPath(): string {
  return fileURLToPath(new URL("../../configs/banner.png", import.meta.url));
}
