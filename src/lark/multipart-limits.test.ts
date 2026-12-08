import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { expect, it, vi } from "vitest";
import { NativeUploadClient } from "../app/wiring.js";
import type { TenantAccessTokenManager } from "./auth.js";
import { LarkFileDownloader } from "./files.js";
import { LARK_MULTIPART_BODY_LIMIT, type LarkOpenApiClient } from "./openapi.js";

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
  const downloader = new LarkFileDownloader({ openApiClient: { uploadMultipart } as unknown as LarkOpenApiClient });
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
