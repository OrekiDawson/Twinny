import { spawn } from "node:child_process";
import fs from "node:fs/promises";
import type { TenantAccessTokenManager } from "../lark/index.js";
import type { LarkAssetImageKeys } from "./lark-assets.js";

const limit = 30 * 1024 * 1024;

export class LarkAssetProvisionError extends Error {
  constructor(readonly partialKeys: LarkAssetImageKeys, cause: unknown) {
    super(cause instanceof Error ? cause.message : "Lark asset initialization failed", { cause });
    this.name = "LarkAssetProvisionError";
  }
}

interface NativeLarkAssetOptions {
  home: string; logoFilePath: string; bannerFilePath: string; binary: string;
  baseUrl: string; tokenManager: Pick<TenantAccessTokenManager, "getTenantAccessToken">;
}

export async function provisionNativeLarkAssets(options: NativeLarkAssetOptions): Promise<LarkAssetImageKeys> {
  const result: LarkAssetImageKeys = {};
  try {
    await provisionAssets(options, result);
    return result;
  } catch (error) {
    throw new LarkAssetProvisionError({ ...result }, error);
  }
}

async function provisionAssets(options: NativeLarkAssetOptions, result: LarkAssetImageKeys): Promise<void> {
  for (const [asset, filePath, key] of [
    ["logo", options.logoFilePath, "logoImageKey"],
    ["banner", options.bannerFilePath, "bannerImageKey"]
  ] as const) {
    const file = await fs.open(filePath, "r");
    let body: Buffer;
    try {
      const chunks: Buffer[] = [];
      let length = 0;
      while (length <= limit) {
        const chunk = Buffer.allocUnsafe(Math.min(65536, limit + 1 - length));
        const { bytesRead } = await file.read(chunk, 0, chunk.length, null);
        if (!bytesRead) break;
        length += bytesRead;
        chunks.push(chunk.subarray(0, bytesRead));
      }
      if (length > limit) throw new Error(`Lark asset ${asset} exceeds size limit`);
      body = Buffer.concat(chunks, length);
    } finally { await file.close(); }
    const token = await Promise.race([
      options.tokenManager.getTenantAccessToken().catch(() => { throw new Error("Lark asset token acquisition failed"); }),
      new Promise<never>((_, reject) => { const timer = setTimeout(() => reject(new Error("Lark asset token acquisition timed out")), 20_000); timer.unref(); })
    ]);
    const header = Buffer.from(JSON.stringify({ home: options.home, asset, size: body.length, timeoutMs: 20_000, baseUrl: options.baseUrl, token }) + "\n");
    if (header.length > 16 * 1024) throw new Error("Lark asset request invalid");
    result[key] = await new Promise<string>((resolve, reject) => {
      const child = spawn(options.binary, ["--upload-lark-asset"], { stdio: ["pipe", "pipe", "ignore"], windowsHide: true });
      let output = Buffer.alloc(0);
      let settled = false;
      const timer = setTimeout(() => finish(new Error(`Lark asset ${asset} result unknown`)), 25_000);
      const finish = (error?: Error, value?: string) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        if (error) { child.kill(); reject(error); } else resolve(value!);
      };
      child.on("error", () => finish(new Error(`Lark asset ${asset} result unknown`)));
      child.stdin.on("error", () => {
        // The child can reject the header before consuming the body; its reply
        // or the deadline determines the result, not the broken pipe.
      });
      child.stdout.on("error", () => finish(new Error(`Lark asset ${asset} result unknown`)));
      child.stdout.on("data", (chunk: Buffer) => {
        if (output.length + chunk.length > 16384) return finish(new Error(`Lark asset ${asset} result unknown`));
        output = Buffer.concat([output, chunk]);
      });
      child.on("close", (code) => {
        if (code !== 0) return finish(new Error(`Lark asset ${asset} result unknown`));
        try {
          const response = JSON.parse(output.toString("utf8")) as { status?: unknown; imageKey?: unknown };
          if (response.status === "ok" && typeof response.imageKey === "string" && response.imageKey.trim()) return finish(undefined, response.imageKey.trim());
          const status = ["busy", "storage", "unknown", "invalid", "rejected", "migration_blocked"].includes(String(response.status)) ? response.status : "unknown";
          return finish(new Error(`Lark asset ${asset} failed: ${status}`));
        } catch { return finish(new Error(`Lark asset ${asset} result unknown`)); }
      });
      child.stdin.write(header);
      child.stdin.end(body);
    });
  }
}

export async function provisionRuntimeLarkAssets(
  options: Parameters<typeof provisionNativeLarkAssets>[0],
  logger: { warn: (context: { error: unknown }, message: string) => void }
): Promise<LarkAssetImageKeys> {
  try {
    return await provisionNativeLarkAssets(options);
  } catch (error) {
    logger.warn({ error }, "Lark asset initialization failed; some resources may be unavailable");
    return error instanceof LarkAssetProvisionError ? error.partialKeys : {};
  }
}
