import fs from "node:fs/promises";
import path from "node:path";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import type { Logger } from "pino";

export interface LarkAssetImageKeys { logoImageKey?: string; bannerImageKey?: string }
export interface ProvisionLarkAssetImageKeysOptions {
  cacheFile: string;
  logoFilePath: string;
  bannerFilePath: string;
  tokenManager: { getTenantAccessToken(): Promise<string> };
  baseUrl: string;
  binary?: string;
  logger?: Pick<Logger, "warn">;
}

export function resolveAssetBridgeBinary(): string {
  const targets: Record<string, string> = { "linux:x64": "x86_64-unknown-linux-gnu", "win32:x64": "x86_64-pc-windows-msvc", "darwin:x64": "x86_64-apple-darwin", "darwin:arm64": "aarch64-apple-darwin" };
  const target = targets[`${process.platform}:${process.arch}`];
  if (!target) throw new Error("Unsupported native bridge platform");
  const name = `twinny-app-server-bridge${process.platform === "win32" ? ".exe" : ""}`;
  return fileURLToPath(new URL(`../../dist/native/${target}/${name}`, import.meta.url));
}

async function readAsset(filePath: string, signal: AbortSignal): Promise<Buffer> {
  const limit = 30 * 1024 * 1024;
  const file = await fs.open(filePath, "r");
  try {
    if (!(await file.stat()).isFile()) throw new Error("asset is not a regular file");
    const chunks: Buffer[] = [];
    let total = 0;
    while (total <= limit) {
      signal.throwIfAborted();
      const chunk = Buffer.allocUnsafe(Math.min(64 * 1024, limit + 1 - total));
      const { bytesRead } = await file.read(chunk, 0, chunk.length, null);
      if (bytesRead === 0) return Buffer.concat(chunks, total);
      total += bytesRead;
      if (total > limit) throw new Error("asset too large");
      chunks.push(chunk.subarray(0, bytesRead));
    }
    throw new Error("asset too large");
  } finally {
    await file.close();
  }
}

export async function provisionLarkAssetImageKeys(options: ProvisionLarkAssetImageKeysOptions): Promise<LarkAssetImageKeys> {
  const result: LarkAssetImageKeys = {};
  const runtime = path.dirname(options.cacheFile);
  if (path.basename(options.cacheFile) !== "lark-assets.json" || path.basename(runtime) !== "runtime" || !path.isAbsolute(runtime)) {
    options.logger?.warn?.("invalid lark asset cache location");
    return result;
  }
  for (const [asset, filePath, key] of [["logo", options.logoFilePath, "logoImageKey"], ["banner", options.bannerFilePath, "bannerImageKey"]] as const) {
    try {
      const timeoutMs = 20_000;
      const deadline = AbortSignal.timeout(timeoutMs);
      const timeout = new Promise<never>((_, reject) => deadline.addEventListener("abort", () => reject(new Error("asset upload timed out")), { once: true }));
      const body = await Promise.race([readAsset(filePath, deadline), timeout]);
      const token = await Promise.race([options.tokenManager.getTenantAccessToken(), timeout]);
      if (deadline.aborted) throw new Error("asset upload timed out");
      const header = Buffer.from(JSON.stringify({ home: path.dirname(runtime), asset, size: body.length, timeoutMs, baseUrl: options.baseUrl, token }) + "\n");
      if (header.length > 16 * 1024) throw new Error("invalid asset upload header");
      const value = await new Promise<string>((resolve, reject) => {
        const child = spawn(options.binary ?? resolveAssetBridgeBinary(), ["--upload-lark-asset"], { stdio: ["pipe", "pipe", "ignore"], windowsHide: true });
        let settled = false; let output = Buffer.alloc(0);
        const finish = (error?: Error, keyValue?: string) => {
          if (settled) return; settled = true;
          deadline.removeEventListener("abort", abort);
          if (error) { child.kill(); reject(error); } else resolve(keyValue!);
        };
        const abort = () => finish(new Error("asset upload result unknown"));
        deadline.addEventListener("abort", abort, { once: true });
        child.on("error", () => finish(new Error("asset bridge failed")));
        child.stdin.on("error", () => finish(new Error("asset upload result unknown")));
        child.stdout.on("error", () => finish(new Error("asset upload result unknown")));
        child.stdout.on("data", (chunk: Buffer) => { if (output.length + chunk.length > 16384) return finish(new Error("invalid asset response")); output = Buffer.concat([output, chunk]); });
        child.on("close", (code) => {
          try {
            const response = JSON.parse(output.toString("utf8")) as { status?: string; imageKey?: unknown };
            if (code === 0 && response.status === "ok" && typeof response.imageKey === "string" && response.imageKey.trim()) return finish(undefined, response.imageKey);
            finish(new Error(`asset upload ${["busy", "storage", "unknown", "invalid", "rejected", "migration_blocked"].includes(response.status ?? "") ? response.status : "unknown"}`));
          } catch { finish(new Error("asset upload result unknown")); }
        });
        if (deadline.aborted) return abort();
        child.stdin.write(header); child.stdin.end(body);
      });
      result[key] = value;
    } catch (error) {
      options.logger?.warn?.({ error, asset }, "failed to provision lark asset image");
    }
  }
  return result;
}
