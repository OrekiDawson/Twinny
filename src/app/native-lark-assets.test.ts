import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { execFileSync } from "node:child_process";
import { beforeAll, expect, it } from "vitest";
import { provisionNativeLarkAssets } from "./native-lark-assets.js";

beforeAll(() => {
  execFileSync("cargo", ["build", "-p", "twinny-core", "--bin", "twinny-app-server-bridge"], { windowsHide: true, timeout: 120_000 });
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
