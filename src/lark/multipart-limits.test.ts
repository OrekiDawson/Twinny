import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { createServer } from "node:http";
import { expect, it, vi } from "vitest";
import { NativeUploadClient } from "../app/wiring.js";
import type { TenantAccessTokenManager } from "./auth.js";
import { LarkFileDownloader } from "./files.js";
import { LARK_MULTIPART_BODY_LIMIT, LarkOpenApiClient } from "./openapi.js";
import type { FetchRequestInitLike } from "./types.js";

it.each([307, 308])("does not replay injected uploads on HTTP %i redirects", async (status) => {
  const requests: string[] = [];
  const server = createServer((req, res) => {
    req.resume();
    req.on("end", () => {
      requests.push(req.url ?? "");
      if (req.url === "/target") {
        res.end('{"code":0}');
      } else {
        res.writeHead(status, { location: "/target", "content-type": "application/json" });
        res.end('{"code":0}');
      }
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("missing fixture address");
  const fixtureFetch = async (_url: string, init?: FetchRequestInitLike) => fetch(`http://127.0.0.1:${address.port}/upload`, init);
  const client = new LarkOpenApiClient({ tokenManager: { getTenantAccessToken: async () => "fixture-token" } as TenantAccessTokenManager, fetch: fixtureFetch });
  try {
    await expect(client.uploadMultipart("/im/v1/files", {}, [{ fieldName: "file", fileName: "x", body: Buffer.from("private content") }], { retry: true }))
      .rejects.toMatchObject({ detail: { dispatched: true, retryable: false } });
    expect(requests).toEqual(["/upload"]);
  } finally {
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
});

it("treats an already redirected injected response as unknown without retry", async () => {
  const cancel = vi.fn().mockResolvedValue(undefined);
  const fetch = vi.fn().mockResolvedValue({ ok: true, status: 200, statusText: "OK", redirected: true, body: { cancel }, json: async () => ({ code: 0 }) });
  const client = new LarkOpenApiClient({ tokenManager: { getTenantAccessToken: async () => "fixture-token" } as TenantAccessTokenManager, fetch });
  await expect(client.uploadMultipart("/im/v1/files", {}, [], { retry: true }))
    .rejects.toMatchObject({ detail: { dispatched: true, retryable: false } });
  expect(fetch).toHaveBeenCalledTimes(1);
  expect(cancel).toHaveBeenCalledTimes(1);
});

it("rejects oversized multipart buffers before copying or acquiring credentials", async () => {
  const body = Buffer.alloc(LARK_MULTIPART_BODY_LIMIT + 1);
  const getTenantAccessToken = vi.fn();
  const client = new NativeUploadClient({ tokenManager: { getTenantAccessToken } as unknown as TenantAccessTokenManager,
    baseUrl: "https://open.feishu.cn/open-apis", binary: "unused" });
  const original = Buffer.from;
  const copy = vi.spyOn(Buffer, "from");
  try {
    await expect(client.uploadMultipart("/im/v1/files", {}, [{ fieldName: "file", fileName: "x", body }]))
      .rejects.toMatchObject({ detail: { dispatched: false, retryable: false } });
    expect(copy.mock.calls.some(([value]) => value === body)).toBe(false);
    expect(getTenantAccessToken).not.toHaveBeenCalled();
  } finally {
    copy.mockRestore();
    expect(Buffer.from).toBe(original);
  }
});

it("rejects oversized path and supplied body before invoking upload", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-multipart-limit-"));
  const filePath = path.join(dir, "large.bin");
  const handle = await fs.open(filePath, "w");
  await handle.truncate(LARK_MULTIPART_BODY_LIMIT + 1);
  await handle.close();
  const uploadMultipart = vi.fn();
  const downloader = new LarkFileDownloader({ openApiClient: { uploadMultipart, multipartBodyLimit: LARK_MULTIPART_BODY_LIMIT } as unknown as LarkOpenApiClient });
  try {
    for (const operation of [downloader.uploadFile.bind(downloader), downloader.uploadImage.bind(downloader)]) {
      await expect(operation({ filePath })).rejects.toMatchObject({ detail: { dispatched: false, retryable: false } });
      await expect(operation({ filePath, body: Buffer.alloc(LARK_MULTIPART_BODY_LIMIT + 1) }))
        .rejects.toMatchObject({ detail: { dispatched: false, retryable: false } });
    }
    expect(uploadMultipart).not.toHaveBeenCalled();
  } finally {
    await fs.unlink(filePath);
    await fs.rmdir(dir);
  }
});

it("preserves large file and supplied buffer uploads with injected fetch", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-injected-upload-"));
  const filePath = path.join(dir, "large.bin");
  const handle = await fs.open(filePath, "w");
  await handle.truncate(LARK_MULTIPART_BODY_LIMIT + 1);
  await handle.close();
  const sizes: number[] = [];
  const fetch = vi.fn(async (_url: string, options?: FetchRequestInitLike) => {
    const part = (options?.body as FormData).get("file") as File;
    sizes.push(part.size);
    return new Response(JSON.stringify({ code: 0, data: { file_key: "key" } }), { status: 200 });
  });
  const client = new LarkOpenApiClient({ tokenManager: { getTenantAccessToken: async () => "test-token" } as TenantAccessTokenManager, fetch });
  const downloader = new LarkFileDownloader({ openApiClient: client });
  try {
    await expect(downloader.uploadFile({ filePath })).resolves.toMatchObject({ fileKey: "key" });
    await expect(downloader.uploadFile({ filePath, body: Buffer.alloc(LARK_MULTIPART_BODY_LIMIT + 1) })).resolves.toMatchObject({ fileKey: "key" });
    expect(sizes).toEqual([LARK_MULTIPART_BODY_LIMIT + 1, LARK_MULTIPART_BODY_LIMIT + 1]);
  } finally {
    await fs.unlink(filePath);
    await fs.rmdir(dir);
  }
});

it("reads non-regular handles on the bounded native path", async () => {
  const uploadMultipart = vi.fn().mockResolvedValue({ data: { file_key: "key" } });
  const read = vi.fn().mockImplementationOnce(async (buffer: Buffer) => { buffer.write("data"); return { bytesRead: 4, buffer }; })
    .mockImplementation(async (buffer: Buffer) => ({ bytesRead: 0, buffer }));
  const close = vi.fn().mockResolvedValue(undefined);
  const open = vi.spyOn(fs, "open").mockResolvedValue({ stat: async () => ({ isFile: () => false, size: 0 }), read, close } as never);
  const downloader = new LarkFileDownloader({ openApiClient: { uploadMultipart, multipartBodyLimit: LARK_MULTIPART_BODY_LIMIT } as unknown as LarkOpenApiClient });
  try {
    await expect(downloader.uploadFile({ filePath: "stream" })).resolves.toMatchObject({ fileKey: "key" });
    expect(uploadMultipart.mock.calls[0]?.[2][0].body.toString()).toBe("data");
    expect(open).toHaveBeenCalledTimes(1);
    expect(close).toHaveBeenCalledTimes(1);
  } finally { open.mockRestore(); }
});

it.each(["abcd", "abcde"])("bounds a growing handle containing %s", async (content) => {
  let offset = 0;
  const read = vi.fn(async (buffer: Buffer) => {
    const count = buffer.write(content.slice(offset));
    offset += count;
    return { bytesRead: count, buffer };
  });
  const close = vi.fn().mockResolvedValue(undefined);
  const open = vi.spyOn(fs, "open").mockResolvedValue({ stat: async () => ({ isFile: () => true, size: 0 }), read, close } as never);
  const uploadMultipart = vi.fn().mockResolvedValue({ data: { file_key: "key" } });
  const downloader = new LarkFileDownloader({ openApiClient: { uploadMultipart, multipartBodyLimit: 4 } as unknown as LarkOpenApiClient });
  try {
    const result = downloader.uploadFile({ filePath: "growing" });
    if (content.length === 4) {
      await expect(result).resolves.toMatchObject({ fileKey: "key" });
      expect(uploadMultipart.mock.calls[0]?.[2][0].body.toString()).toBe(content);
    } else {
      await expect(result).rejects.toMatchObject({ detail: { dispatched: false, retryable: false } });
      expect(uploadMultipart).not.toHaveBeenCalled();
    }
    expect(offset).toBe(content.length);
    expect(open).toHaveBeenCalledTimes(1);
    expect(close).toHaveBeenCalledTimes(1);
  } finally { open.mockRestore(); }
});

it("reads normal files from the opened handle", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-multipart-normal-"));
  const filePath = path.join(dir, "small.txt");
  await fs.writeFile(filePath, "content");
  const uploadMultipart = vi.fn().mockResolvedValue({ data: { file_key: "key" } });
  const downloader = new LarkFileDownloader({ openApiClient: { uploadMultipart } as unknown as LarkOpenApiClient });
  try {
    await expect(downloader.uploadFile({ filePath })).resolves.toMatchObject({ fileKey: "key" });
    expect(uploadMultipart.mock.calls[0]?.[2][0].body.toString()).toBe("content");
  } finally {
    await fs.unlink(filePath);
    await fs.rmdir(dir);
  }
});
