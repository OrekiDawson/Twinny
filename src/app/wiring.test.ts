import { EventEmitter } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import type { Logger } from "pino";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createTwinnyConfig } from "../config/index.js";
import type { CodexAppServer, ProfileCodexAppServerPool } from "../codex/index.js";
import type { TelemetryClient } from "../telemetry/index.js";
import type { ProfileName } from "../types.js";
import { LarkFileDownloader, LarkMessageSender, type LarkOpenApiClient } from "../lark/index.js";
import { adaptConversationRepository, adaptLarkSender, startupLarkFeatureSetDefinitions, TwinnyRuntime, 接入附件上传 } from "./wiring.js";
import type { ConversationRepository } from "../store/repositories.js";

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

it("uploads authorized attachment bytes without reading the original path again", async () => {
  const 请求 = vi.fn().mockResolvedValue({ data: { file_key: "uploaded" } });
  const 客户端 = { uploadMultipart: 请求 } as unknown as LarkOpenApiClient;
  const 下载器 = new LarkFileDownloader({ openApiClient: 客户端 });
  const 旧读取 = vi.spyOn(下载器, "uploadFile");
  const 上传 = 接入附件上传(下载器, 客户端).uploadFile!;
  const 内容 = Buffer.from("Rust authorized bytes");

  await expect(上传({ filePath: "missing.pdf", body: 内容, fileType: "pdf" })).resolves.toEqual({ fileKey: "uploaded" });
  expect(旧读取).not.toHaveBeenCalled();
  expect(请求).toHaveBeenCalledWith("/im/v1/files", { file_type: "pdf", file_name: "missing.pdf", duration: undefined }, [
    { fieldName: "file", fileName: "missing.pdf", body: 内容, contentType: undefined }
  ]);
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
