import { execFileSync } from "node:child_process";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { beforeAll, describe, expect, it, vi } from "vitest";
import { provisionLarkAssetImageKeys } from "./lark-assets.js";

const binary = path.resolve("target/debug", `twinny-app-server-bridge${process.platform === "win32" ? ".exe" : ""}`);
beforeAll(() => {
  execFileSync("cargo", ["build", "--locked", "-p", "twinny-core", "--bin", "twinny-app-server-bridge"], { timeout: 120_000, windowsHide: true });
}, 130_000);

describe("provisionLarkAssetImageKeys", () => {
  it("rejects an oversized resource before requesting a token", async () => {
    const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-lark-assets-"));
    const resource = path.join(home, "oversized.png");
    const file = await fs.open(resource, "w");
    try { await file.truncate(30 * 1024 * 1024 + 1); } finally { await file.close(); }
    const tokenManager = { getTenantAccessToken: vi.fn(async () => "token") };
    const logger = { warn: vi.fn() };
    await expect(provisionLarkAssetImageKeys({
      cacheFile: path.join(home, "runtime", "lark-assets.json"),
      logoFilePath: resource, bannerFilePath: resource, tokenManager,
      baseUrl: "https://open.feishu.cn/open-apis", binary, logger
    })).resolves.toEqual({});
    expect(tokenManager.getTenantAccessToken).not.toHaveBeenCalled();
    expect(logger.warn).toHaveBeenCalledTimes(2);
  });

  it("reports the production bridge migration block without changing cache", async () => {
    const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-lark-assets-"));
    const runtime = path.join(home, "runtime");
    await fs.mkdir(runtime);
    const cacheFile = path.join(runtime, "lark-assets.json");
    const cache = JSON.stringify({ version: 1, assets: { logo: { outcomeUnknown: true } } });
    await fs.writeFile(cacheFile, cache);
    const resource = path.join(home, "asset.png");
    await fs.writeFile(resource, "fixture");
    const logger = { warn: vi.fn() };
    await expect(provisionLarkAssetImageKeys({
      cacheFile, logoFilePath: resource, bannerFilePath: resource,
      tokenManager: { getTenantAccessToken: async () => "fixture-token" },
      baseUrl: "https://open.feishu.cn/open-apis", binary, logger
    })).resolves.toEqual({});
    expect(logger.warn).toHaveBeenCalledTimes(2);
    for (const [metadata] of logger.warn.mock.calls) {
      expect(metadata.error.message).toContain("migration_blocked");
    }
    expect(await fs.readFile(cacheFile, "utf8")).toBe(cache);
  });

  it("uses the migrated cache and blocks unknown and legacy-locked assets", async () => {
    const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-lark-assets-"));
    const runtime = path.join(home, "runtime");
    await fs.mkdir(runtime);
    await fs.writeFile(path.join(runtime, "lark-assets-migration-v1"), "old-instances-stopped-v1\n");
    const cacheFile = path.join(runtime, "lark-assets.json");
    const cache = JSON.stringify({ version: 1, assets: {
      logo: { imageKey: "cached-key" }, banner: { outcomeUnknown: true }
    } });
    await fs.writeFile(cacheFile, cache);
    const resource = path.join(home, "asset.png");
    await fs.writeFile(resource, "fixture");
    const logger = { warn: vi.fn() };
    const options = { cacheFile, logoFilePath: resource, bannerFilePath: resource,
      tokenManager: { getTenantAccessToken: async () => "fixture-token" },
      baseUrl: "https://open.feishu.cn/open-apis", binary, logger };
    await expect(provisionLarkAssetImageKeys(options)).resolves.toEqual({ logoImageKey: "cached-key" });
    expect(logger.warn.mock.calls[0]?.[0].error.message).toContain("unknown");
    expect(await fs.readFile(cacheFile, "utf8")).toBe(cache);
    await fs.mkdir(cacheFile + ".lock");
    logger.warn.mockClear();
    await expect(provisionLarkAssetImageKeys(options)).resolves.toEqual({});
    expect(logger.warn).toHaveBeenCalledTimes(2);
    for (const [metadata] of logger.warn.mock.calls) expect(metadata.error.message).toContain("busy");
  });

  it("refuses a runtime directory link without accessing the target cache", async () => {
    const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-lark-assets-"));
    const outside = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-lark-outside-"));
    await fs.writeFile(path.join(outside, "lark-assets-migration-v1"), "old-instances-stopped-v1\n");
    const outsideCache = path.join(outside, "lark-assets.json");
    const cache = JSON.stringify({ version: 1, assets: { logo: { imageKey: "outside-key" } } });
    await fs.writeFile(outsideCache, cache);
    await fs.symlink(outside, path.join(home, "runtime"), process.platform === "win32" ? "junction" : "dir");
    const resource = path.join(home, "asset.png");
    await fs.writeFile(resource, "fixture");
    const logger = { warn: vi.fn() };
    await expect(provisionLarkAssetImageKeys({
      cacheFile: path.join(home, "runtime", "lark-assets.json"),
      logoFilePath: resource, bannerFilePath: resource,
      tokenManager: { getTenantAccessToken: async () => "fixture-token" },
      baseUrl: "https://open.feishu.cn/open-apis", binary, logger
    })).resolves.toEqual({});
    for (const [metadata] of logger.warn.mock.calls) expect(metadata.error.message).toContain("storage");
    expect(await fs.readFile(outsideCache, "utf8")).toBe(cache);
  });

  it("clears the unknown marker after a proven pre-dispatch rejection", async () => {
    const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-lark-assets-"));
    const runtime = path.join(home, "runtime");
    await fs.mkdir(runtime);
    await fs.writeFile(path.join(runtime, "lark-assets-migration-v1"), "old-instances-stopped-v1\n");
    const resource = path.join(home, "asset.png");
    await fs.writeFile(resource, "fixture");
    const cacheFile = path.join(runtime, "lark-assets.json");
    const logger = { warn: vi.fn() };
    await expect(provisionLarkAssetImageKeys({
      cacheFile, logoFilePath: resource, bannerFilePath: resource,
      tokenManager: { getTenantAccessToken: async () => "fixture-token" },
      baseUrl: "https://invalid.example", binary, logger
    })).resolves.toEqual({});
    for (const [metadata] of logger.warn.mock.calls) expect(metadata.error.message).toContain("invalid");
    expect(JSON.parse(await fs.readFile(cacheFile, "utf8")).assets).toEqual({});
  });
});
