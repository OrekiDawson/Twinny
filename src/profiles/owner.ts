import os from "node:os";
import path from "node:path";
import { DEFAULT_CODEX_HOME, expandHomePath } from "../config/paths.js";

export function defaultOwnerCodexTarget(homeDir = os.homedir(), env: NodeJS.ProcessEnv = process.env): string {
  return path.resolve(expandHomePath(env.CODEX_HOME?.trim() || DEFAULT_CODEX_HOME, homeDir));
}

