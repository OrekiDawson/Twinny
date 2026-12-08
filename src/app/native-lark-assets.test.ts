import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { execFileSync } from "node:child_process";
import { createServer } from "node:http";
import { beforeAll, expect, it, vi } from "vitest";
import { provisionNativeLarkAssets, provisionRuntimeLarkAssets } from "./native-lark-assets.js";
import { provisionLarkAssetImageKeys } from "./lark-assets.js";

beforeAll(() => {
  execFileSync("cargo", ["build", "-p", "twinny-core", "--bin", "twinny-app-server-bridge"], { windowsHide: true, timeout: 120_000 });
  execFileSync("cargo", ["build", "-p", "twinny-core", "--example", "lark_asset_fixture"], { windowsHide: true, timeout: 120_000 });
}, 130_000);

it("uses the production IPC to block migration and unknown results and reuse legacy keys", async () => {
  const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-native-assets-"));
  const runtime = path.join(home, "runtime");
  const image = path.join(home, "image.png");
  const marker = path.join(runtime, "lark-assets-migration-v1");
  const cache = path.join(runtime, "lark-assets.json");
  await fs.mkdir(runtime);
  await fs.writeFile(image, "fixture");
  const options = {
    home, logoFilePath: image, bannerFilePath: image,
    binary: path.resolve("target/debug", `twinny-app-server-bridge${process.platform === "win32" ? ".exe" : ""}`),
    baseUrl: "https://open.feishu.cn/open-apis",
    tokenManager: { getTenantAccessToken: async () => "fixture-token" }
  };
  try {
    await expect(provisionNativeLarkAssets(options)).rejects.toThrow("migration_blocked");
    await expect(fs.stat(cache)).rejects.toMatchObject({ code: "ENOENT" });
    await fs.writeFile(marker, "old-instances-stopped-v1\n");
    const unknown = JSON.stringify({ version: 1, assets: { logo: { outcomeUnknown: true } } });
    await fs.writeFile(cache, unknown);
    await expect(provisionNativeLarkAssets(options)).rejects.toThrow("unknown");
    await expect(provisionNativeLarkAssets(options)).rejects.toThrow("unknown");
    expect(await fs.readFile(cache, "utf8")).toBe(unknown);
    await fs.writeFile(cache, JSON.stringify({ version: 1, assets: { logo: { imageKey: "old-logo" }, banner: { imageKey: "old-banner" } } }));
    await expect(provisionNativeLarkAssets(options)).resolves.toEqual({ logoImageKey: "old-logo", bannerImageKey: "old-banner" });
    await fs.mkdir(path.join(runtime, "lark-assets.json.lock"));
    await expect(provisionNativeLarkAssets(options)).rejects.toThrow("busy");
    await fs.rmdir(path.join(runtime, "lark-assets.json.lock"));
  } finally {
    for (const file of [cache, marker, path.join(runtime, "lark-assets.json.owner"), image]) {
      await fs.unlink(file).catch((error: NodeJS.ErrnoException) => { if (error.code !== "ENOENT") throw error; });
    }
    await fs.rmdir(runtime);
    await fs.rmdir(home);
  }
});

it("persists an unknown result after a dispatched request disconnects and blocks a new process", async () => {
  const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-asset-disconnect-"));
  const runtime = path.join(home, "runtime");
  const image = path.join(home, "image.png");
  await fs.mkdir(runtime);
  await fs.writeFile(image, "fixture-image-body");
  await fs.writeFile(path.join(runtime, "lark-assets-migration-v1"), "old-instances-stopped-v1\n");
  const requests: Buffer[] = [];
  const server = createServer((request) => {
    const chunks: Buffer[] = [];
    request.on("data", (chunk: Buffer) => chunks.push(chunk));
    request.on("end", () => {
      requests.push(Buffer.concat(chunks));
      request.socket.destroy();
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("missing fixture address");
  const oldUrl = process.env.TWINNY_TEST_LARK_URL;
  process.env.TWINNY_TEST_LARK_URL = `http://127.0.0.1:${address.port}`;
  const options = {
    home, logoFilePath: image, bannerFilePath: image,
    binary: path.resolve("target/debug/examples", `lark_asset_fixture${process.platform === "win32" ? ".exe" : ""}`),
    baseUrl: "https://open.feishu.cn/open-apis",
    tokenManager: { getTenantAccessToken: async () => "fixture-token" }
  };
  try {
    await expect(provisionNativeLarkAssets(options)).rejects.toThrow("unknown");
    expect(requests).toHaveLength(1);
    expect(requests[0]!.toString()).toContain("fixture-image-body");
    const cache = JSON.parse(await fs.readFile(path.join(runtime, "lark-assets.json"), "utf8"));
    expect(cache.assets.logo).toEqual({ outcomeUnknown: true });
    await expect(provisionNativeLarkAssets(options)).rejects.toThrow("unknown");
    expect(requests).toHaveLength(1);
    expect(JSON.parse(await fs.readFile(path.join(runtime, "lark-assets.json"), "utf8"))).toEqual(cache);
  } finally {
    if (oldUrl === undefined) delete process.env.TWINNY_TEST_LARK_URL; else process.env.TWINNY_TEST_LARK_URL = oldUrl;
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    for (const file of ["lark-assets.json", "lark-assets.json.owner", "lark-assets-migration-v1"]) {
      await fs.unlink(path.join(runtime, file)).catch((error: NodeJS.ErrnoException) => { if (error.code !== "ENOENT") throw error; });
    }
    await fs.unlink(image);
    await fs.rmdir(runtime);
    await fs.rmdir(home);
  }
}, 30_000);

it("reuses legacy keys without a migration marker while an old instance is active", async () => {
  const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-legacy-active-"));
  const runtime = path.join(home, "runtime");
  const image = path.join(home, "image.png");
  const cache = path.join(runtime, "lark-assets.json");
  await fs.mkdir(runtime);
  await fs.writeFile(image, "fixture");
  let nativeRequests = 0;
  const server = createServer((request, response) => {
    nativeRequests++;
    request.resume();
    response.end(JSON.stringify({ code: 0, data: { image_key: "unexpected" } }));
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("missing fixture address");
  const oldUrl = process.env.TWINNY_TEST_LARK_URL;
  process.env.TWINNY_TEST_LARK_URL = `http://127.0.0.1:${address.port}`;
  let started!: () => void;
  let release!: () => void;
  const inFlight = new Promise<void>((resolve) => { started = resolve; });
  const continueUpload = new Promise<void>((resolve) => { release = resolve; });
  const uploads: string[] = [];
  const legacy = provisionLarkAssetImageKeys({
    cacheFile: cache, logoFilePath: image, bannerFilePath: image,
    uploader: { uploadImage: async ({ fileName }) => {
      uploads.push(fileName!);
      if (fileName === "logo.png") { started(); await continueUpload; }
      return { imageKey: `legacy-${fileName}` };
    } }
  });
  const options = {
    home, logoFilePath: image, bannerFilePath: image,
    binary: path.resolve("target/debug/examples", `lark_asset_fixture${process.platform === "win32" ? ".exe" : ""}`),
    baseUrl: "https://open.feishu.cn/open-apis",
    tokenManager: { getTenantAccessToken: async () => "fixture-token" }
  };
  try {
    await inFlight;
    await expect(provisionNativeLarkAssets(options)).rejects.toThrow("migration_blocked");
    await expect(fs.stat(cache)).rejects.toMatchObject({ code: "ENOENT" });
    expect(uploads).toEqual(["logo.png"]);
    release();
    await expect(legacy).resolves.toEqual({ logoImageKey: "legacy-logo.png", bannerImageKey: "legacy-banner.png" });
    const before = await fs.readFile(cache, "utf8");
    await expect(provisionNativeLarkAssets(options)).resolves.toEqual({ logoImageKey: "legacy-logo.png", bannerImageKey: "legacy-banner.png" });
    expect(await fs.readFile(cache, "utf8")).toBe(before);
    await expect(fs.stat(path.join(runtime, "lark-assets-migration-v1"))).rejects.toMatchObject({ code: "ENOENT" });
    expect(uploads).toEqual(["logo.png", "banner.png"]);
    await fs.writeFile(path.join(runtime, "lark-assets-migration-v1"), "invalid\n");
    await expect(provisionNativeLarkAssets(options)).rejects.toThrow("migration_blocked");
    await fs.unlink(path.join(runtime, "lark-assets-migration-v1"));
    await fs.writeFile(cache, JSON.stringify({ version: 1, assets: { logo: { imageKey: "legacy-logo.png" } } }));
    await expect(provisionNativeLarkAssets(options)).rejects.toMatchObject({ partialKeys: { logoImageKey: "legacy-logo.png" }, message: expect.stringContaining("migration_blocked") });
    await fs.writeFile(cache, JSON.stringify({ version: 1, assets: { logo: { outcomeUnknown: true }, banner: { imageKey: "legacy-banner.png" } } }));
    await expect(provisionNativeLarkAssets(options)).rejects.toThrow("unknown");
    expect(nativeRequests).toBe(0);
  } finally {
    release();
    await legacy;
    if (oldUrl === undefined) delete process.env.TWINNY_TEST_LARK_URL; else process.env.TWINNY_TEST_LARK_URL = oldUrl;
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    await fs.rm(home, { recursive: true, force: true });
  }
}, 30_000);

it("keeps a confirmed logo in runtime when the banner result is unknown", async () => {
  const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-asset-partial-"));
  const runtime = path.join(home, "runtime");
  const logo = path.join(home, "logo.png");
  const banner = path.join(home, "banner.png");
  await fs.mkdir(runtime);
  await fs.writeFile(logo, "logo bytes");
  await fs.writeFile(banner, "banner bytes");
  await fs.writeFile(path.join(runtime, "lark-assets-migration-v1"), "old-instances-stopped-v1\n");
  const requests: string[] = [];
  const server = createServer((request, response) => {
    const chunks: Buffer[] = [];
    request.on("data", (chunk: Buffer) => chunks.push(chunk));
    request.on("end", () => {
      requests.push(Buffer.concat(chunks).toString());
      if (requests.length === 1) response.end(JSON.stringify({ code: 0, data: { image_key: "confirmed-logo" } }));
      else request.socket.destroy();
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("missing fixture address");
  const oldUrl = process.env.TWINNY_TEST_LARK_URL;
  process.env.TWINNY_TEST_LARK_URL = `http://127.0.0.1:${address.port}`;
  const options = {
    home, logoFilePath: logo, bannerFilePath: banner,
    binary: path.resolve("target/debug/examples", `lark_asset_fixture${process.platform === "win32" ? ".exe" : ""}`),
    baseUrl: "https://open.feishu.cn/open-apis",
    tokenManager: { getTenantAccessToken: async () => "fixture-token" }
  };
  const logger = { warn: vi.fn() };
  try {
    await expect(provisionRuntimeLarkAssets(options, logger)).resolves.toEqual({ logoImageKey: "confirmed-logo" });
    expect(requests).toHaveLength(2);
    expect(requests[0]).toContain("logo bytes");
    expect(requests[1]).toContain("banner bytes");
    expect(logger.warn).toHaveBeenCalledTimes(1);
    const cache = JSON.parse(await fs.readFile(path.join(runtime, "lark-assets.json"), "utf8"));
    expect(cache.assets.logo.imageKey).toBe("confirmed-logo");
    expect(cache.assets.banner).toEqual({ outcomeUnknown: true });
    await expect(provisionNativeLarkAssets(options)).rejects.toMatchObject({ partialKeys: { logoImageKey: "confirmed-logo" }, message: expect.stringContaining("unknown") });
    await expect(provisionRuntimeLarkAssets(options, logger)).resolves.toEqual({ logoImageKey: "confirmed-logo" });
    expect(requests).toHaveLength(2);
  } finally {
    if (oldUrl === undefined) delete process.env.TWINNY_TEST_LARK_URL; else process.env.TWINNY_TEST_LARK_URL = oldUrl;
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    await fs.rm(home, { recursive: true, force: true });
  }
}, 30_000);

it("does not persist or return an echoed credential and never resends the unknown upload", async () => {
  const home = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-asset-secret-"));
  const runtime = path.join(home, "runtime");
  const image = path.join(home, "image.png");
  await fs.mkdir(runtime);
  await fs.writeFile(image, "image bytes");
  await fs.writeFile(path.join(runtime, "lark-assets-migration-v1"), "old-instances-stopped-v1\n");
  const token = 'fixture"secret';
  let requests = 0;
  const server = createServer((request, response) => {
    request.resume();
    request.on("end", () => {
      requests++;
      response.end(JSON.stringify({ code: 0, data: { image_key: `echo-${token}` } }));
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("missing fixture address");
  const oldUrl = process.env.TWINNY_TEST_LARK_URL;
  process.env.TWINNY_TEST_LARK_URL = `http://127.0.0.1:${address.port}`;
  const options = {
    home, logoFilePath: image, bannerFilePath: image,
    binary: path.resolve("target/debug/examples", `lark_asset_fixture${process.platform === "win32" ? ".exe" : ""}`),
    baseUrl: "https://open.feishu.cn/open-apis",
    tokenManager: { getTenantAccessToken: async () => token }
  };
  try {
    for (let attempt = 0; attempt < 2; attempt++) {
      const error = await provisionNativeLarkAssets(options).catch((e: unknown) => e);
      expect(error).toBeInstanceOf(Error);
      expect(String(error)).toContain("unknown");
      expect(String(error)).not.toContain(token);
    }
    expect(requests).toBe(1);
    const cache = await fs.readFile(path.join(runtime, "lark-assets.json"), "utf8");
    expect(cache).not.toContain(token);
    expect(JSON.parse(cache).assets.logo).toEqual({ outcomeUnknown: true });
  } finally {
    if (oldUrl === undefined) delete process.env.TWINNY_TEST_LARK_URL; else process.env.TWINNY_TEST_LARK_URL = oldUrl;
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    await fs.rm(home, { recursive: true, force: true });
  }
}, 30_000);
