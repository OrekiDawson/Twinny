import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it, vi } from "vitest";
import { toErrorMessage } from "../errors.js";
import { createLarkSdkLogger, createLogger } from "./logs.js";
import { createSafeStderrLogger } from "./credentials.js";

describe("credential-safe diagnostics", () => {
  it("redacts actual structured and textual log output", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "twinny-log-test-"));
    try {
      const logFile = path.join(dir, "test.log");
      const logger = createLogger({ logFile, level: "debug" });
      logger.error({ api_key: "fake-key", nested: { appSecret: "fake-bot" }, error: new Error("token=fake-token") }, "Authorization: Bearer fake-bearer");
      logger.child({ api_key: "fake-child-key" }).info("child logger");
      logger.info("Authorization: Bearer %s", "fake-formatted-key");
      logger.setBindings({ token: "fake-binding-token" });
      logger.info("after setBindings");
      await new Promise<void>((resolve, reject) => logger.flush((error) => error ? reject(error) : resolve()));
      await vi.waitFor(() => expect(fs.readFileSync(logFile, "utf8")).toContain("[REDACTED]"));
      const output = fs.readFileSync(logFile, "utf8");
      for (const secret of ["fake-key", "fake-bot", "fake-token", "fake-bearer", "fake-child-key", "fake-formatted-key", "fake-binding-token"]) expect(output).not.toContain(secret);
      expect(output).toContain("[REDACTED]");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("redacts Lark SDK diagnostics even with an injected logger", () => {
    const logger = { trace: vi.fn(), debug: vi.fn(), info: vi.fn(), warn: vi.fn(), error: vi.fn() };
    createLarkSdkLogger(logger).error({ Authorization: "Bearer fake-bearer", nested: { token: "fake-token" } });
    expect(JSON.stringify(logger.error.mock.calls)).not.toContain("fake-bearer");
    expect(JSON.stringify(logger.error.mock.calls)).not.toContain("fake-token");
  });

  it("redacts error messages sent to CLI and Lark error paths", () => {
    expect(toErrorMessage(new Error("api_key=fake-key"))).not.toContain("fake-key");
  });

  it("redacts stderr when credentials are split between stream chunks", () => {
    const log = vi.fn();
    const stream = createSafeStderrLogger(log);
    stream.write('api_');
    stream.write('key="fake-key"\nnormal message\n');
    stream.write('Authorization: Basic fake-');
    stream.write('basic\n');
    expect(JSON.stringify(log.mock.calls)).not.toContain("fake-key");
    expect(JSON.stringify(log.mock.calls)).not.toContain("fake-basic");
    expect(JSON.stringify(log.mock.calls)).toContain("normal message");
  });

  it("does not emit an oversized incomplete stderr line", () => {
    const log = vi.fn();
    const stream = createSafeStderrLogger(log, 32);
    stream.write("x".repeat(40));
    stream.write("api_key=fake-key\nnormal\n");
    expect(JSON.stringify(log.mock.calls)).not.toContain("fake-key");
    expect(JSON.stringify(log.mock.calls)).toContain("normal");
  });
});
