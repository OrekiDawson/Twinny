import { execFileSync } from "node:child_process";
import { createServer } from "node:http";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { beforeAll, expect, it, vi } from "vitest";
import { createTwinnyConfig } from "../config/index.js";
import { LarkOpenApiClient, TenantAccessTokenManager } from "../lark/index.js";

vi.mock("../app/wiring.js", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../app/wiring.js")>();
  return { ...actual, uploadNativeMultipart: (native: Parameters<typeof actual.uploadNativeMultipart>[0], ...args: Parameters<typeof actual.uploadNativeMultipart> extends [unknown, ...infer Rest] ? Rest : never) =>
    actual.uploadNativeMultipart({ ...native, binary: path.resolve("target/debug/examples", `lark_upload_fixture${process.platform === "win32" ? ".exe" : ""}`) }, ...args),
    resolveNativeBridgeBinary: () => path.resolve("target/debug", `twinny-app-server-bridge${process.platform === "win32" ? ".exe" : ""}`) };
});

import { uploadBundledAssets } from "./install-wizard.js";

beforeAll(() => {
  execFileSync("cargo", ["build", "-p", "twinny-core", "--example", "lark_upload_fixture"], { stdio: "pipe", timeout: 120_000, windowsHide: true });
  execFileSync("cargo", ["build", "-p", "twinny-core", "--bin", "twinny-app-server-bridge"], { stdio: "pipe", timeout: 120_000, windowsHide: true });
}, 130_000);

it("uses the asset IPC from the install entry and preserves the multipart entry", async () => {
  const requests: { authorization?: string; body: Buffer }[] = [];
  const server = createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on("data", (chunk: Buffer) => chunks.push(chunk));
    req.on("end", () => {
      requests.push({ authorization: req.headers.authorization, body: Buffer.concat(chunks) });
      res.end(JSON.stringify({ code: 0, data: { image_key: `image-${requests.length}` } }));
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("missing fixture address");
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "twinny-install-native-"));
  const runtime = path.join(home, "runtime");
  fs.mkdirSync(runtime);
  const oldUrl = process.env.TWINNY_TEST_LARK_URL;
  process.env.TWINNY_TEST_LARK_URL = `http://127.0.0.1:${address.port}`;
  const tokenFetch = vi.fn(async (url: string | URL | Request, init?: RequestInit) => {
    expect(String(url)).toBe("https://open.feishu.cn/open-apis/auth/v3/tenant_access_token/internal");
    expect(JSON.parse(String(init?.body))).toEqual({ app_id: "cli_test", app_secret: "app-secret" });
    return new Response(JSON.stringify({ code: 0, tenant_access_token: "fixture-token", expire: 3600 }), { status: 200 });
  });
  vi.stubGlobal("fetch", tokenFetch);
  try {
    const config = createTwinnyConfig({ home, homeRandom: "1234567890abcdef1234567890abcdef", auth: { larkAppId: "cli_test", larkBrand: "feishu", ownerOpenId: "ou_test", displayName: "Test" } });
    const warn = vi.fn();
    await expect(uploadBundledAssets(config, "app-secret", { logger: { warn } })).rejects.toThrow("migration_blocked");
    fs.writeFileSync(path.join(runtime, "lark-assets-migration-v1"), "old-instances-stopped-v1\n");
    fs.writeFileSync(path.join(runtime, "lark-assets.json"), JSON.stringify({ version: 1, assets: { logo: { outcomeUnknown: true } } }));
    await expect(uploadBundledAssets(config, "app-secret", { logger: { warn } })).rejects.toThrow("unknown");
    fs.writeFileSync(path.join(runtime, "lark-assets.json"), JSON.stringify({ version: 1, assets: { logo: { imageKey: "logo" }, banner: { imageKey: "banner" } } }));
    await uploadBundledAssets(config, "app-secret", { logger: { warn } });
    await uploadBundledAssets(config, "app-secret", { logger: { warn } });
    expect(warn).not.toHaveBeenCalled();
    expect(requests).toHaveLength(0);
    const tokenManager = new TenantAccessTokenManager({ appId: "cli_test", appSecret: "app-secret" });
    const publicClient = new LarkOpenApiClient({ tokenManager });
    const response = await publicClient.uploadMultipart("/drive/v1/upload", { enabled: true }, [
      { fieldName: "file", fileName: "a.txt", body: Buffer.from("public entry"), contentType: "text/plain" }
    ], { query: { mode: "test" } });
    expect(response).toMatchObject({ code: 0 });
    expect(requests).toHaveLength(1);
    expect(requests[0]!.authorization).toBe("Bearer fixture-token");
    expect(requests[0]!.body.toString()).toContain("public entry");
  } finally {
    vi.unstubAllGlobals();
    if (oldUrl === undefined) delete process.env.TWINNY_TEST_LARK_URL; else process.env.TWINNY_TEST_LARK_URL = oldUrl;
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    for (const name of ["lark-assets.json", "lark-assets.json.owner", "lark-assets-migration-v1"]) {
      try { fs.unlinkSync(path.join(runtime, name)); } catch (error) { if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error; }
    }
    fs.rmdirSync(runtime);
    fs.rmdirSync(home);
  }
}, 30_000);

it("uses a custom fetch for multipart uploads", async () => {
  const fetch = vi.fn().mockResolvedValue(new Response('{"code":0,"data":{"image_key":"injected"}}', { status: 200 }));
  const getTenantAccessToken = vi.fn().mockResolvedValue("fixture-token");
  const client = new LarkOpenApiClient({ tokenManager: { getTenantAccessToken } as unknown as TenantAccessTokenManager, fetch });
  await expect(client.uploadMultipart("/im/v1/images", {}, [])).resolves.toMatchObject({ data: { image_key: "injected" } });
  expect(fetch).toHaveBeenCalledTimes(1);
  expect(getTenantAccessToken).toHaveBeenCalledTimes(1);
});

it.each(["network", "timeout", "abort", "undefined"]) ("does not expose a retryable %s failure after dispatch", async (failure) => {
  const controller = new AbortController();
  const fetch = vi.fn(async () => {
    if (failure === "network") throw new TypeError("fetch failed");
    if (failure === "undefined") throw undefined;
    if (failure === "abort") controller.abort();
    return await new Promise<Response>(() => {});
  });
  const client = new LarkOpenApiClient({ tokenManager: { getTenantAccessToken: async () => "fixture-token" } as unknown as TenantAccessTokenManager, fetch, requestTimeoutMs: 30, maxRetries: 2, retryBaseDelayMs: 1 });
  const error = await client.uploadMultipart("/im/v1/images", {}, [], { retry: true, signal: controller.signal }).catch((e: unknown) => e);
  expect(error).toMatchObject({ message: "Native Lark upload result unknown", detail: { dispatched: true, retryable: false } });
  expect(String(error)).not.toContain("fetch failed");
  expect(fetch).toHaveBeenCalledTimes(1);
});

it("retains explicit server rejection details from an injected fetch", async () => {
  const fetch = vi.fn().mockResolvedValue(new Response('{"code":42,"msg":"denied"}', { status: 429, headers: { "retry-after": "2" } }));
  const client = new LarkOpenApiClient({ tokenManager: { getTenantAccessToken: async () => "fixture-token" } as unknown as TenantAccessTokenManager, fetch });
  await expect(client.uploadMultipart("/im/v1/images", {}, [], { retry: true })).rejects.toMatchObject({
    detail: { status: 429, code: 42, responseBody: { code: 42, msg: "denied" }, retryAfterMs: 2000, dispatched: true, retryable: false }
  });
  expect(fetch).toHaveBeenCalledTimes(1);
});

it("treats an injected server failure as unknown without retrying", async () => {
  const fetch = vi.fn().mockResolvedValue(new Response('{"code":42}', { status: 500 }));
  const client = new LarkOpenApiClient({ tokenManager: { getTenantAccessToken: async () => "fixture-token" } as unknown as TenantAccessTokenManager, fetch });
  await expect(client.uploadMultipart("/im/v1/images", {}, [], { retry: true })).rejects.toMatchObject({
    message: "Native Lark upload result unknown", detail: { dispatched: true, retryable: false }
  });
  expect(fetch).toHaveBeenCalledTimes(1);
});

it("does not return an escaped credential echoed in an injected response", async () => {
  const token = 'fixture"token';
  const fetch = vi.fn().mockResolvedValue(new Response(JSON.stringify({ code: 0, data: { nested: token } }), { status: 200 }));
  const client = new LarkOpenApiClient({ tokenManager: { getTenantAccessToken: async () => token } as unknown as TenantAccessTokenManager, fetch });
  const error = await client.uploadMultipart("/im/v1/images", {}, []).catch((e: unknown) => e);
  expect(error).toMatchObject({ message: "Native Lark upload result unknown", detail: { dispatched: true, retryable: false } });
  expect(JSON.stringify(error)).not.toContain(token);
});
