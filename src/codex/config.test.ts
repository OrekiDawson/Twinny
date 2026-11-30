import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { describe, expect, it, vi } from "vitest";
import type { CodexProtocolClient } from "./protocol.js";
import { readCodexRuntimeConfig } from "./config.js";

describe("Codex runtime config", () => {
  it("reads the effective model, provider, and effort from Codex", async () => {
    const request = vi.fn(async () => ({
      config: {
        model: "third-party-model",
        model_provider: "custom-provider",
        model_reasoning_effort: "high"
      }
    }));

    await expect(readCodexRuntimeConfig(
      { request } as unknown as CodexProtocolClient,
      "/tmp/workspace"
    )).resolves.toEqual({
      model: "third-party-model",
      modelProvider: "custom-provider",
      modelReasoningEffort: "high"
    });
    expect(request).toHaveBeenCalledWith("config/read", {
      cwd: "/tmp/workspace",
      includeLayers: false
    });
  });

  it("does not impose an OpenAI model allowlist", async () => {
    const request = vi.fn(async () => ({
      config: {
        model: "vendor/model-with-punctuation.v2",
        model_provider: "vendor-proxy"
      }
    }));

    await expect(readCodexRuntimeConfig(
      { request } as unknown as CodexProtocolClient
    )).resolves.toMatchObject({
      model: "vendor/model-with-punctuation.v2",
      modelProvider: "vendor-proxy"
    });
  });

  it("treats a missing config.toml as an empty config", async () => {
    const codexHome = await fs.mkdtemp(path.join(os.tmpdir(), "twinny-empty-codex-home-"));
    try {
      await expect(readCodexRuntimeConfig(
        { request: vi.fn() } as unknown as CodexProtocolClient,
        undefined,
        codexHome
      )).resolves.toEqual({});
    } finally {
      await fs.rm(codexHome, { recursive: true, force: true });
    }
  });
});
