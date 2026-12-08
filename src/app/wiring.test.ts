import { EventEmitter } from "node:events";
import { execFileSync, spawn } from "node:child_process";
import { createServer } from "node:http";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import type { Logger } from "pino";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { createTwinnyConfig } from "../config/index.js";
import type { CodexAppServer, ProfileCodexAppServerPool } from "../codex/index.js";
import type { TelemetryClient } from "../telemetry/index.js";
import type { ProfileName } from "../types.js";
import { LarkFileDownloader, LarkMessageSender, TenantAccessTokenManager, type LarkOpenApiClient } from "../lark/index.js";
import { adaptConversationRepository, adaptLarkSender, NativeUploadClient, startupLarkFeatureSetDefinitions, TwinnyRuntime } from "./wiring.js";
import type { ConversationRepository } from "../store/repositories.js";
import { readWorkspaceFile } from "../codex/workspace-file.js";
import { provisionLarkAssetImageKeys } from "./lark-assets.js";

beforeAll(() => {
  execFileSync("cargo", ["build", "-p", "twinny-core", "--example", "lark_upload_fixture", "--bin", "twinny-app-server-bridge"], { stdio: "pipe", timeout: 120_000, windowsHide: true });
}, 130_000);

it("does not follow redirects in the native multipart bridge", async () => {
  const requests: string[] = [];
  const server = createServer((req, res) => {
    req.resume();
    req.on("end", () => {
      requests.push(req.url ?? "");
      if (req.url === "/target") res.end('{"code":0}');
      else { res.writeHead(307, { location: "/target" }); res.end('{"code":0}'); }
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("missing fixture address");
  const oldUrl = process.env.TWINNY_TEST_LARK_URL;
  process.env.TWINNY_TEST_LARK_URL = `http://127.0.0.1:${address.port}`;
  try {
    const client = new NativeUploadClient({ tokenManager: { getTenantAccessToken: async () => "fixture-token" } as TenantAccessTokenManager,
      baseUrl: "https://open.feishu.cn/open-apis", binary: path.resolve("target/debug/examples", `lark_upload_fixture${process.platform === "win32" ? ".exe" : ""}`) });
    await expect(client.uploadMultipart("/im/v1/files", {}, [{ fieldName: "file", fileName: "x", body: Buffer.from("private content") }], { retry: true }))
      .rejects.toMatchObject({ detail: { dispatched: true, retryable: false } });
    expect(requests).toEqual(["/im/v1/files"]);
  } finally {
    if (oldUrl === undefined) delete process.env.TWINNY_TEST_LARK_URL; else process.env.TWINNY_TEST_LARK_URL = oldUrl;
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
}, 30_000);

it.skipIf(process.platform !== "win32")("holds the migration marker during the asset bridge request", async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "twinny-asset-marker-"));
  const runtime = path.join(home, "runtime");
  fs.mkdirSync(runtime);
  const marker = path.join(runtime, "lark-assets-migration-v1");
  fs.writeFileSync(marker, "old-instances-stopped-v1\n");
  const binary = path.resolve("target/debug", "twinny-app-server-bridge.exe");
  const child = spawn(binary, ["--upload-lark-asset"], { stdio: "pipe", windowsHide: true });
  let output = "";
  child.stdout.setEncoding("utf8").on("data", (chunk: string) => { output += chunk; });
  const closed = new Promise<number | null>((resolve, reject) => { child.once("error", reject); child.once("close", resolve); });
  try {
    child.stdin.write(JSON.stringify({ home, asset: "logo", size: 1, timeoutMs: 2000, baseUrl: "https://invalid.example", token: "fixture" }) + "\n");
    let locked = false;
    for (let attempt = 0; attempt < 200 && !locked; attempt++) {
      try { const fd = fs.openSync(marker, "r+"); fs.closeSync(fd); }
      catch { locked = true; }
      if (!locked) await new Promise((resolve) => setTimeout(resolve, 10));
    }
    expect(locked).toBe(true);
    expect(() => fs.renameSync(marker, marker + ".old")).toThrow();
    child.stdin.end(Buffer.from("x"));
    expect(await closed).toBe(0);
    expect(JSON.parse(output).status).toBe("invalid");
  } finally {
    if (child.exitCode === null) child.kill();
    await closed;
    fs.rmSync(home, { recursive: true, force: true });
  }
}, 30_000);

it("uploads images and files through the Node entry and test-only Rust bridge", async () => {
  const requests: { url?: string; authorization?: string; body: Buffer }[] = [];
  let cancelDispatched: (() => void) | undefined;
  const server = createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on("data", (chunk: Buffer) => chunks.push(chunk));
    req.on("end", () => {
      requests.push({ url: req.url, authorization: req.headers.authorization, body: Buffer.concat(chunks) });
      const sequence = requests.length;
      const response = sequence === 3 ? { code: 42, msg: "denied" } : sequence === 2
        ? { code: 0, data: { file_key: "file-key" }, extra: "kept" }
        : { code: 0, data: { image_key: "image-key" }, extra: "kept" };
      const send = () => { if (!res.destroyed) res.end(JSON.stringify(response)); };
      if (sequence === 7) cancelDispatched?.();
      if (sequence === 4 || sequence === 7 || sequence === 9) setTimeout(send, 350); else if (sequence === 8) { res.statusCode = 429; res.setHeader("Retry-After", "2"); res.end(JSON.stringify({ code: 123, msg: "fixture-secret-2" })); } else if (sequence === 10) { res.statusCode = 400; res.end("bad request"); } else if (sequence === 11) { res.end(JSON.stringify({ code: 0, data: { nested: "fixture-secret-2" } })); } else if (sequence === 12) { res.statusCode = 429; res.setHeader("Retry-After", "Wed, 21 Oct 2099 07:28:00 GMT"); res.end('{"code":123}'); } else send();
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("missing fixture address");
  const oldUrl = process.env.TWINNY_TEST_LARK_URL;
  const oldShort = process.env.TWINNY_TEST_SHORT_TIMEOUT;
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), "twinny-upload-"));
  process.env.TWINNY_TEST_LARK_URL = `http://127.0.0.1:${address.port}`;
  const ext = process.platform === "win32" ? ".exe" : "";
  const binary = path.resolve("target/debug/examples", `lark_upload_fixture${ext}`);
  const reader = path.resolve("target/debug", `twinny-app-server-bridge${ext}`);
  let now = 0;
  let tokenCount = 0;
  const fetchToken = vi.fn(async () => ({ ok: true, status: 200, statusText: "OK", json: async () => ({ code: 0, tenant_access_token: `fixture-secret-${++tokenCount}`, expire: 3600 }) }));
  const tokenManager = new TenantAccessTokenManager({ appId: "fixture", appSecret: "fixture-app-secret", fetch: fetchToken, now: () => now });
  const client = new NativeUploadClient({ tokenManager,
    baseUrl: "https://open.feishu.cn/open-apis", binary });
  const files = new LarkFileDownloader({ openApiClient: client });
  try {
    const imagePath = path.join(temp, "image.png");
    fs.writeFileSync(imagePath, "verified-image");
    const body = await readWorkspaceFile(reader, temp, "image.png");
    fs.writeFileSync(imagePath, "replacement");
    const image = await files.uploadImage({ filePath: imagePath, body });
    expect(image).toEqual({ imageKey: "image-key", raw: { code: 0, data: { image_key: "image-key" }, extra: "kept" } });
    const filePath = path.join(temp, "report.pdf");
    fs.writeFileSync(filePath, "path-file");
    const file = await files.uploadFile({ filePath, durationMs: 123 });
    expect(file.fileKey).toBe("file-key");
    expect(file.raw).toMatchObject({ extra: "kept" });
    now = 3_600_000;
    await expect(files.uploadImage({ filePath: imagePath })).rejects.toMatchObject({ message: "Native Lark upload rejected", detail: { status: 200, code: 42, responseBody: { code: 42, msg: "denied" }, retryable: false, dispatched: true } });
    process.env.TWINNY_TEST_SHORT_TIMEOUT = "1";
    await expect(files.uploadImage({ filePath: imagePath })).rejects.toMatchObject({ message: "Native Lark upload result unknown", detail: { retryable: false, dispatched: true } });
    await new Promise((resolve) => setTimeout(resolve, 400));
    expect(fetchToken).toHaveBeenCalledTimes(2);
    expect(requests).toHaveLength(4);
    expect(requests.map((r) => r.url)).toEqual(["/im/v1/images", "/im/v1/files", "/im/v1/images", "/im/v1/images"]);
    expect(requests.map((r) => r.authorization)).toEqual(["Bearer fixture-secret-1", "Bearer fixture-secret-1", "Bearer fixture-secret-2", "Bearer fixture-secret-2"]);
    const imageRequest = requests[0]!.body.toString();
    expect(imageRequest).toContain("verified-image");
    expect(imageRequest).not.toContain("replacement");
    expect(imageRequest).toContain("image/png");
    const fileRequest = requests[1]!.body.toString();
    for (const value of ["file_type", "pdf", "file_name", "report.pdf", "duration", "123", "application/pdf", "path-file"]) expect(fileRequest).toContain(value);
    delete process.env.TWINNY_TEST_SHORT_TIMEOUT;
    const assets = await provisionLarkAssetImageKeys({ cacheFile: path.join(temp, "assets.json"), logoFilePath: imagePath, bannerFilePath: imagePath, uploader: files });
    expect(assets).toEqual({ logoImageKey: "image-key", bannerImageKey: "image-key" });
    expect(requests).toHaveLength(6);
    expect(requests[4]!.body.toString()).toContain('filename="logo.png"');
    expect(requests[5]!.body.toString()).toContain('filename="banner.png"');
    const controller = new AbortController();
    cancelDispatched = () => controller.abort();
    await expect(client.uploadMultipart("/im/v1/images", { image_type: "message" },
      [{ fieldName: "image", fileName: "x.png", body: Buffer.from("cancelled"), contentType: "image/png" }], { signal: controller.signal, retry: true }))
      .rejects.toMatchObject({ message: "Native Lark upload result unknown", detail: { dispatched: true, retryable: false } });
    await new Promise((resolve) => setTimeout(resolve, 400));
    expect(requests).toHaveLength(7);
    const rejected = await client.uploadMultipart("/im/v1/images", {}, [], { retry: true }).catch((error: unknown) => error);
    expect(rejected).toMatchObject({ detail: { status: 429, code: 123, retryAfterMs: 2000, dispatched: true, retryable: false } });
    expect(JSON.stringify(rejected)).not.toContain("fixture-secret-2");
    process.env.TWINNY_TEST_SHORT_TIMEOUT = "1";
    await expect(client.uploadMultipart("/im/v1/images", {}, [], { retry: true })).rejects.toMatchObject({ detail: { dispatched: true, retryable: false } });
    await new Promise((resolve) => setTimeout(resolve, 400));
    expect(requests).toHaveLength(9);
    await expect(client.uploadMultipart("/im/v1/images", {}, [], { retry: true })).rejects.toMatchObject({ detail: { status: 400, responseBody: "bad request", dispatched: true, retryable: false } });
    expect(requests).toHaveLength(10);
    const reflected = await client.uploadMultipart("/im/v1/images", {}, [], { retry: true }).catch((error: unknown) => error);
    expect(reflected).toMatchObject({ detail: { dispatched: true, retryable: false } });
    expect(JSON.stringify(reflected)).not.toContain("fixture-secret-2");
    expect(requests).toHaveLength(11);
    const dated = await client.uploadMultipart("/im/v1/images", {}, []).catch((error: unknown) => error) as { detail: { retryAfterMs?: number } };
    expect(dated.detail.retryAfterMs).toBeGreaterThan(0);
    expect(requests).toHaveLength(12);
  } finally {
    if (oldUrl === undefined) delete process.env.TWINNY_TEST_LARK_URL; else process.env.TWINNY_TEST_LARK_URL = oldUrl;
    if (oldShort === undefined) delete process.env.TWINNY_TEST_SHORT_TIMEOUT; else process.env.TWINNY_TEST_SHORT_TIMEOUT = oldShort;
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    fs.rmSync(temp, { recursive: true, force: true });
  }
}, 30_000);

it("delegates resource downloads to the configured runtime client", async () => {
  const download = vi.fn().mockResolvedValue({ body: Buffer.from("downloaded"), contentType: "image/png" });
  const client = new NativeUploadClient({ tokenManager: {} as TenantAccessTokenManager, baseUrl: "https://open.feishu.cn/open-apis", binary: "unused", downloadClient: { download } as unknown as LarkOpenApiClient });
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), "twinny-download-"));
  try {
    const result = await new LarkFileDownloader({ openApiClient: client }).downloadMessageResource({ messageId: "message", fileKey: "file", resourceType: "image", outputDir: temp });
    expect(download).toHaveBeenCalledWith("/im/v1/messages/message/resources/file", { method: "GET", query: { type: "image" } });
    expect(fs.readFileSync(result.path, "utf8")).toBe("downloaded");
  } finally { fs.rmSync(temp, { recursive: true, force: true }); }
});

it("sends generic multipart fields, multiple files and query through the Rust bridge", async () => {
  const requests: { url?: string; authorization?: string; body: Buffer }[] = [];
  const server = createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on("data", (chunk: Buffer) => chunks.push(chunk));
    req.on("end", () => {
      requests.push({ url: req.url, authorization: req.headers.authorization, body: Buffer.concat(chunks) });
      res.end(JSON.stringify({ code: 0, data: { ok: true }, extra: "preserved" }));
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("missing fixture address");
  const oldUrl = process.env.TWINNY_TEST_LARK_URL;
  process.env.TWINNY_TEST_LARK_URL = `http://127.0.0.1:${address.port}`;
  try {
    const client = new NativeUploadClient({ tokenManager: { getTenantAccessToken: async () => "fixture-token" } as TenantAccessTokenManager,
      baseUrl: "https://open.feishu.cn/open-apis", binary: path.resolve("target/debug/examples", `lark_upload_fixture${process.platform === "win32" ? ".exe" : ""}`) });
    const result = await client.uploadMultipart("/drive/v1/custom", { text: "hello", count: 12, flag: false, omitted: undefined }, [
      { fieldName: "first", fileName: "one.txt", body: Buffer.from("first bytes"), contentType: "text/plain" },
      { fieldName: "second", fileName: "two.bin", body: Buffer.from("second bytes") }
    ], { query: { page: 2, name: "a b", skip: undefined } });
    expect(result).toEqual({ code: 0, data: { ok: true }, extra: "preserved" });
    expect(requests).toHaveLength(1);
    expect(requests[0]!.url).toBe("/drive/v1/custom?page=2&name=a+b");
    expect(requests[0]!.authorization).toBe("Bearer fixture-token");
    const body = requests[0]!.body.toString();
    for (const value of ['name="text"', "hello", 'name="count"', "12", 'name="flag"', "false", 'name="first"; filename="one.txt"', "first bytes", 'name="second"; filename="two.bin"', "second bytes", "application/octet-stream"]) expect(body).toContain(value);
    expect(body).not.toContain('name="omitted"');
  } finally {
    if (oldUrl === undefined) delete process.env.TWINNY_TEST_LARK_URL; else process.env.TWINNY_TEST_LARK_URL = oldUrl;
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
}, 30_000);

it("rejects an untrusted upload endpoint before obtaining credentials", async () => {
  const getTenantAccessToken = vi.fn().mockResolvedValue("test-secret");
  const client = new NativeUploadClient({ tokenManager: { getTenantAccessToken } as unknown as TenantAccessTokenManager,
    baseUrl: "https://example.invalid/open-apis", binary: "unused" });
  const files = new LarkFileDownloader({ openApiClient: client });
  await expect(files.uploadImage({ filePath: "image.png", body: Buffer.from("image") })).rejects.toMatchObject({
    detail: { dispatched: false, retryable: false }
  });
  expect(getTenantAccessToken).not.toHaveBeenCalled();
});

it("aborts while obtaining a token without launching an upload when the token arrives late", async () => {
  let release!: (token: string) => void;
  const getTenantAccessToken = vi.fn(() => new Promise<string>((resolve) => { release = resolve; }));
  const client = new NativeUploadClient({ tokenManager: { getTenantAccessToken } as unknown as TenantAccessTokenManager,
    baseUrl: "https://open.feishu.cn/open-apis", binary: "unused" });
  const controller = new AbortController();
  const upload = client.uploadMultipart("/im/v1/images", { image_type: "message" },
    [{ fieldName: "image", fileName: "a.png", body: Buffer.from("x") }], { signal: controller.signal });
  controller.abort();
  await expect(upload)
    .rejects.toMatchObject({ detail: { dispatched: false, retryable: false } });
  release("test-secret");
  expect(getTenantAccessToken).toHaveBeenCalledTimes(1);
});

it("times out token acquisition without dispatching after a late token", async () => {
  let release!: (token: string) => void;
  const getTenantAccessToken = vi.fn(() => new Promise<string>((resolve) => { release = resolve; }));
  const client = new NativeUploadClient({ tokenManager: { getTenantAccessToken } as unknown as TenantAccessTokenManager,
    baseUrl: "https://open.feishu.cn/open-apis", binary: "unused", timeoutMs: 40 });
  const upload = client.uploadMultipart("/im/v1/images", { image_type: "message" },
    [{ fieldName: "image", fileName: "a.png", body: Buffer.from("x") }]);
  await expect(upload).rejects.toMatchObject({ message: "Lark OpenAPI request timed out", detail: { dispatched: false, retryable: true } });
  release("test-secret");
  expect(getTenantAccessToken).toHaveBeenCalledTimes(1);
});

it("retries explicit uploads only when token acquisition failed before dispatch", async () => {
  const getTenantAccessToken = vi.fn().mockRejectedValue(new TypeError("fetch failed"));
  const client = new NativeUploadClient({ tokenManager: { getTenantAccessToken } as unknown as TenantAccessTokenManager,
    baseUrl: "https://open.feishu.cn/open-apis", binary: "unused", maxRetries: 2, retryBaseDelayMs: 1 });
  await expect(client.uploadMultipart("/im/v1/images", {}, [], { retry: true })).rejects.toMatchObject({
    detail: { dispatched: false, retryable: true }
  });
  expect(getTenantAccessToken).toHaveBeenCalledTimes(3);
});

it("retries a pre-dispatch token failure and performs one real upload", async () => {
  let requests = 0;
  const server = createServer((req, res) => { req.resume(); req.on("end", () => { requests++; res.end('{"code":0}'); }); });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("missing fixture address");
  const oldUrl = process.env.TWINNY_TEST_LARK_URL;
  process.env.TWINNY_TEST_LARK_URL = `http://127.0.0.1:${address.port}`;
  try {
    const getTenantAccessToken = vi.fn().mockRejectedValueOnce(new TypeError("fetch failed")).mockResolvedValue("fixture-token");
    const client = new NativeUploadClient({ tokenManager: { getTenantAccessToken } as unknown as TenantAccessTokenManager,
      baseUrl: "https://open.feishu.cn/open-apis", binary: path.resolve("target/debug/examples", `lark_upload_fixture${process.platform === "win32" ? ".exe" : ""}`), retryBaseDelayMs: 1 });
    await expect(client.uploadMultipart("/im/v1/images", {}, [], { retry: true })).resolves.toEqual({ code: 0 });
    expect(getTenantAccessToken).toHaveBeenCalledTimes(2);
    expect(requests).toBe(1);
  } finally {
    if (oldUrl === undefined) delete process.env.TWINNY_TEST_LARK_URL; else process.env.TWINNY_TEST_LARK_URL = oldUrl;
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
}, 30_000);

it("uses the independent native process and does not expose credentials on invalid upload", async () => {
  const token = "test-only-sensitive-token";
  const binary = path.resolve("target/debug", `twinny-app-server-bridge${process.platform === "win32" ? ".exe" : ""}`);
  const client = new NativeUploadClient({ tokenManager: { getTenantAccessToken: async () => token } as TenantAccessTokenManager,
    baseUrl: "https://open.feishu.cn/open-apis", binary });
  const files = new LarkFileDownloader({ openApiClient: client });
  const error = await files.uploadImage({ filePath: "image.png", body: Buffer.from("image"), contentType: "not a mime" }).catch((e: unknown) => e);
  expect(error).toMatchObject({ detail: { dispatched: false, retryable: false } });
  expect(String(error)).not.toContain(token);
});

it("exposes transactional completion and conditional checkpoint writes", () => {
  const complete = vi.fn();
  const compare = vi.fn();
  const repository = new Proxy({ completeLarkMessagesWithCardCheckpoint: complete, compareAndSaveAgentCardCheckpoint: compare }, {
    get: (target, key) => key in target ? target[key as keyof typeof target] : vi.fn()
  }) as unknown as ConversationRepository;
  const adapter = adaptConversationRepository(repository);
  adapter.completeLarkMessagesWithCardCheckpoint(["m1"], "m1", "state", "thread", "{}");
  adapter.compareAndSaveAgentCardCheckpoint("m1", "state", "thread", "old", "new");
  expect(complete).toHaveBeenCalledWith(["m1"], "m1", "state", "thread", "{}");
  expect(compare).toHaveBeenCalledWith("m1", "state", "thread", "old", "new");
});

it("preserves the attachment UUID through the sender adapter on retry", async () => {
  const request = vi.fn().mockRejectedValueOnce(new Error("response lost")).mockResolvedValueOnce({ data: { message_id: "sent" } });
  const sender = new LarkMessageSender({ openApiClient: { request } as unknown as LarkOpenApiClient });
  const adapter = adaptLarkSender(sender, "working", "completed", "queued");
  const options = { uuid: "stable-attachment-id" };

  await expect(adapter.replyFile("message", "file", options)).rejects.toThrow("response lost");
  await expect(adapter.replyFile("message", "file", options)).resolves.toMatchObject({ messageId: "sent" });
  expect(request).toHaveBeenCalledTimes(2);
  for (const [endpoint, requestOptions] of request.mock.calls) {
    expect(endpoint).toBe("/im/v1/messages/message/reply");
    expect(requestOptions.body).toMatchObject({ msg_type: "file", uuid: options.uuid });
  }
});

it("preserves the final reply UUID for markdown and post requests", async () => {
  const request = vi.fn().mockResolvedValue({ data: { message_id: "sent" } });
  const sender = new LarkMessageSender({ openApiClient: { request } as unknown as LarkOpenApiClient });
  const adapter = adaptLarkSender(sender, "working", "completed", "queued");
  await adapter.replyMarkdown("message", "answer", { uuid: "stable-markdown-id" });
  await adapter.replyPost("message", [[{ tag: "text", text: "answer" }]], { uuid: "stable-post-id" });

  expect(request.mock.calls.map(([, options]) => options.body.uuid)).toEqual(["stable-markdown-id", "stable-post-id"]);
});

interface RuntimeInternals {
  codexPool?: ProfileCodexAppServerPool;
  attachCodexAppServerListeners(profile: ProfileName, server: CodexAppServer): void;
  stopCodexPool(signal: NodeJS.Signals): Promise<void>;
}

describe("TwinnyRuntime Codex app-server exit telemetry", () => {
  const tempDirs: string[] = [];

  afterEach(() => {
    for (const tempDir of tempDirs.splice(0)) {
      fs.rmSync(tempDir, { recursive: true, force: true });
    }
  });

  it("records native Goal diagnostic evidence in the runtime log", () => {
    const logger = createLogger();
    const { server } = createRuntimeWithServer({ telemetry: createTelemetry(), logger });
    const report = { confirmedModel: "model", turns: [{ durationMs: 1000, status: "completed" }] };

    server.emit("goalDiagnostic", { threadId: "thread", report });

    expect(logger.warn).toHaveBeenCalledWith(
      { profile: "guest", threadId: "thread", report },
      "codex goal short-turn diagnostic"
    );
  });

  it("reports unexpected Codex app-server exits", () => {
    const telemetry = createTelemetry();
    const logger = createLogger();
    const { runtime, server } = createRuntimeWithServer({ telemetry, logger });

    server.emit("exit", 127, null);

    expect(logger.error).toHaveBeenCalledWith(
      { profile: "guest", code: 127, signal: null },
      "codex app-server exited"
    );
    expect(telemetry.captureError).toHaveBeenCalledWith(expect.any(Error), {
      errorType: "codex_app_server",
      errorSite: "runtime.codexAppServer.exit",
      operation: "codex_app_server_exit",
      fatal: false,
      properties: { profile: "guest", code: 127, signal: null }
    });
    expect((runtime as unknown as RuntimeInternals).codexPool).toBeUndefined();
  });

  it("does not report Codex app-server exits caused by runtime stop", async () => {
    const telemetry = createTelemetry();
    const logger = createLogger();
    const { runtime, server } = createRuntimeWithServer({ telemetry, logger });
    const stopAll = vi.fn(async (signal: NodeJS.Signals) => {
      server.emit("exit", null, signal);
    });
    (runtime as unknown as RuntimeInternals).codexPool = createCodexPool(["guest"], stopAll);

    await runtime.stop("SIGTERM");

    expect(stopAll).toHaveBeenCalledWith("SIGTERM");
    expect(telemetry.captureError).not.toHaveBeenCalled();
    expect(logger.info).toHaveBeenCalledWith(
      { profile: "guest", code: null, signal: "SIGTERM" },
      "codex app-server stopped intentionally"
    );
  });

  it("does not report Codex app-server exits caused by intentional pool stop", async () => {
    const telemetry = createTelemetry();
    const logger = createLogger();
    const { runtime, server } = createRuntimeWithServer({ telemetry, logger });
    const stopAll = vi.fn(async (signal: NodeJS.Signals) => {
      server.emit("exit", null, signal);
    });
    const internals = runtime as unknown as RuntimeInternals;
    internals.codexPool = createCodexPool(["guest"], stopAll);

    await internals.stopCodexPool("SIGTERM");

    expect(stopAll).toHaveBeenCalledWith("SIGTERM");
    expect(telemetry.captureError).not.toHaveBeenCalled();
    expect(logger.info).toHaveBeenCalledWith(
      { profile: "guest", code: null, signal: "SIGTERM" },
      "codex app-server stopped intentionally"
    );
  });

  it("reports and recovers unhealthy Codex app-servers", async () => {
    const telemetry = createTelemetry();
    const logger = createLogger();
    const { runtime, server } = createRuntimeWithServer({ telemetry, logger });
    const restart = vi.fn(async () => ({}));
    (runtime as unknown as RuntimeInternals).codexPool = {
      restart
    } as unknown as ProfileCodexAppServerPool;
    const error = new Error("protocol stream closed");

    server.emit("unhealthy", error);
    await new Promise<void>((resolve) => setImmediate(resolve));

    expect(logger.error).toHaveBeenCalledWith(
      { profile: "guest", error },
      "codex app-server became unhealthy"
    );
    expect(telemetry.captureError).toHaveBeenCalledWith(error, {
      errorType: "codex_app_server",
      errorSite: "runtime.codexAppServer.unhealthy",
      operation: "codex_app_server_unhealthy",
      fatal: false,
      properties: { profile: "guest" }
    });
    expect(restart).toHaveBeenCalledWith("guest");
  });

  it("only checks auto activation event subscriptions for enabled greeting targets", () => {
    expect(autoActivationEvents(createConfig({
      permissions: { p2pDefaultProfile: "guest" },
      greeting: { p2p: { mode: "none" } }
    }))).toEqual([]);
    expect(autoActivationEvents(createConfig({
      permissions: { p2pDefaultProfile: "guest" },
      greeting: { p2p: { mode: "text", message: "Welcome" } }
    }))).toEqual(["p2p_chat_create"]);
    expect(autoActivationEvents(createConfig({
      permissions: { groupDefaultProfile: "guest", groupDefaultMode: "all_at" },
      greeting: { group: { mode: "codex_turn", message: "Introduce Twinny" } }
    }))).toEqual(["im.chat.member.bot.added_v1"]);
    expect(autoActivationEvents(createConfig({
      permissions: {
        p2pDefaultProfile: "guest",
        groupDefaultProfile: "guest",
        groupDefaultMode: "owner_at"
      },
      greeting: {
        p2p: { mode: "text", message: "Welcome" },
        group: { mode: "text", message: "Welcome" }
      }
    }))).toEqual(["p2p_chat_create", "im.chat.member.bot.added_v1"]);
    expect(autoActivationEvents(createConfig({
      permissions: { groupDefaultProfile: "guest", groupDefaultMode: "none" },
      greeting: { group: { mode: "text", message: "Welcome" } }
    }))).toEqual([]);
  });

  function createRuntimeWithServer(options: { telemetry: ReturnType<typeof createTelemetry>; logger: Logger }): {
    runtime: TwinnyRuntime;
    server: CodexAppServer;
  } {
    const runtime = new TwinnyRuntime(createConfig(), {
      logger: options.logger,
      telemetry: options.telemetry,
      disableHeartbeat: true
    });
    const server = new EventEmitter() as CodexAppServer;
    (runtime as unknown as RuntimeInternals).attachCodexAppServerListeners("guest", server);
    return { runtime, server };
  }

  function createConfig(overrides: Partial<Pick<Parameters<typeof createTwinnyConfig>[0], "permissions" | "greeting">> = {}) {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "twinny-runtime-"));
    tempDirs.push(home);
    return createTwinnyConfig({
      home,
      homeRandom: "0123456789abcdef0123456789abcdef",
      auth: { larkAppId: "cli_app", larkBrand: "feishu", ownerOpenId: "ou_owner", displayName: "Owner User" },
      telemetry: { enabled: false },
      ...overrides
    });
  }
});

function autoActivationEvents(config: ReturnType<typeof createTwinnyConfig>): readonly string[] {
  return startupLarkFeatureSetDefinitions(config).find((definition) => definition.key === "auto_activation")?.events ?? [];
}

function createTelemetry() {
  return {
    runtimeId: "runtime_1",
    capture: vi.fn(),
    captureError: vi.fn(),
    shutdown: vi.fn(),
    hashId: vi.fn((kind: string, raw: string | null | undefined) => (raw ? `hashed:${kind}:${raw}` : null))
  } satisfies TelemetryClient;
}

function createLogger() {
  return {
    debug: vi.fn(),
    info: vi.fn(),
    warn: vi.fn(),
    error: vi.fn()
  } as unknown as Logger;
}

function createCodexPool(
  profiles: ProfileName[],
  stopAll: (signal: NodeJS.Signals) => Promise<void>
): ProfileCodexAppServerPool {
  return {
    listProfiles: () => profiles,
    stopAll
  } as unknown as ProfileCodexAppServerPool;
}
