import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it, vi } from "vitest";
import { toErrorMessage } from "../errors.js";
import { createLarkSdkLogger, createLogger } from "./logs.js";
import { createSafeStderrLogger } from "./credentials.js";

describe("credential-safe diagnostics", () => {
  it("omits oversized log records before parsing without exposing their contents", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "twinny-log-test-"));
    try {
      const logFile = path.join(dir, "test.log");
      const logger = createLogger({ logFile });
      logger.info({ payload: "x".repeat(300_000), api_key: "fake-secret" }, "oversized");
      logger.info("normal entry");
      await new Promise<void>((resolve, reject) => logger.flush((error) => error ? reject(error) : resolve()));
      await vi.waitFor(() => expect(fs.readFileSync(logFile, "utf8")).toContain("normal entry"));
      const output = fs.readFileSync(logFile, "utf8");
      expect(output).toContain("Log entry omitted: size limit exceeded");
      expect(output).not.toContain("fake-secret");
      expect(output).not.toContain("x".repeat(100));
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("redacts actual structured and textual log output", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "twinny-log-test-"));
    try {
      const logFile = path.join(dir, "test.log");
      const logger = createLogger({ logFile, level: "debug" });
      logger.error({ marker: "credential-test-record", api_key: "fake-key", nested: { appSecret: "fake-bot", id_token: "fake-id-token", idToken: "fake-id-token-camel", session_token: "fake-session-token", webhook_secret: "fake-webhook-secret" }, error: new Error("token=fake-token") }, "Authorization: Bearer fake-bearer");
      logger.child({ api_key: "fake-child-key" }).info("child logger");
      logger.info("Authorization: Bearer %s", "fake-formatted-key");
      logger.setBindings({ token: "fake-binding-token" });
      logger.info("after setBindings");
      await new Promise<void>((resolve, reject) => logger.flush((error) => error ? reject(error) : resolve()));
      await vi.waitFor(() => expect(fs.readFileSync(logFile, "utf8")).toContain("credential-test-record"));
      const output = fs.readFileSync(logFile, "utf8");
      const record = output.trim().split(/\r?\n/).map((line) => JSON.parse(line)).find((entry) => entry.marker === "credential-test-record");
      expect(record?.nested?.session_token).toBe("[REDACTED]");
      expect(record?.nested?.webhook_secret).toBe("[REDACTED]");
      for (const secret of ["fake-key", "fake-bot", "fake-token", "fake-bearer", "fake-child-key", "fake-formatted-key", "fake-binding-token", "fake-id-token", "fake-id-token-camel", "fake-session-token", "fake-webhook-secret"]) expect(output).not.toContain(secret);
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

  it("redacts sensitive quoted values spanning stderr lines and chunks", () => {
    const log = vi.fn();
    const stream = createSafeStderrLogger(log);
    stream.write('api_key="""first-secret\n');
    stream.write('second-secret\nthird-secret"""\nnormal\n');
    const output = JSON.stringify(log.mock.calls);
    for (const secret of ["first-secret", "second-secret", "third-secret"]) expect(output).not.toContain(secret);
    expect(output).toContain("normal");
  });

  it("redacts multiline authorization values before processing the header", () => {
    const log = vi.fn();
    const stream = createSafeStderrLogger(log);
    stream.write('Authorization: "Digest first-secret\n');
    stream.write('second-secret"\nnormal\n');
    const output = JSON.stringify(log.mock.calls);
    expect(output).not.toContain("first-secret");
    expect(output).not.toContain("second-secret");
    expect(output).toContain("normal");
  });

  it("resumes stderr after an oversized multiline sensitive value closes", () => {
    const log = vi.fn();
    const stream = createSafeStderrLogger(log, 32);
    stream.write('api_key="first-secret\n');
    stream.write('second-secret-is-too-long\n');
    stream.write('third-secret"\nnormal after secret\n');
    stream.end();
    const output = JSON.stringify(log.mock.calls);
    expect(output).not.toContain("first-secret");
    expect(output).not.toContain("second-secret");
    expect(output).not.toContain("third-secret");
    expect(output).toContain("normal after secret");
  });

  it("tracks sensitive values after an oversized line and across chunk boundaries", () => {
    const log = vi.fn();
    const stream = createSafeStderrLogger(log, 32);
    stream.write("x".repeat(40) + ' api_');
    stream.write('key="""first-secret\nsecond-secret"');
    stream.write('""\nnormal\n');
    const output = JSON.stringify(log.mock.calls);
    expect(output).not.toContain("first-secret");
    expect(output).not.toContain("second-secret");
    expect(output).toContain("normal");
  });

  it("protects a sensitive assignment split over lines at every chunk boundary", () => {
    const input = 'api_key\n = "first-secret\nsecond-secret"\nnormal\n';
    for (let i = 0; i <= input.length; i++) {
      const log = vi.fn();
      const stream = createSafeStderrLogger(log);
      stream.write(input.slice(0, i));
      stream.write(input.slice(i));
      stream.end();
      const output = JSON.stringify(log.mock.calls);
      expect(output).not.toContain("first-secret");
      expect(output).not.toContain("second-secret");
      expect(output).toContain("normal");
    }
  });

  it("protects escaped serialized quotes in multiline diagnostics", () => {
    const inputs = [
      'api_key=\\"first-secret\nsecond-secret\\"\nnormal\n',
      '{\\"api_key\\":\\"first-secret\nsecond-secret\\"}\nnormal\n',
      'api_key=\\"\\"\\"first-secret\nsecond-secret\\"\\"\\"\nnormal\n'
    ];
    for (const input of inputs) {
      for (let i = 0; i <= input.length; i++) {
        const log = vi.fn();
        const stream = createSafeStderrLogger(log);
        stream.write(input.slice(0, i));
        stream.write(input.slice(i));
        stream.end();
        const output = JSON.stringify(log.mock.calls);
        expect(output).not.toContain("first-secret");
        expect(output).not.toContain("second-secret");
        expect(output).toContain("normal");
      }
    }
  });

  it("handles many lines within a sensitive value and recovers afterward", () => {
    const log = vi.fn();
    const stream = createSafeStderrLogger(log, 65_536);
    stream.write('api_key="' + 'secret\n'.repeat(12_000) + 'end"\nnormal\n');
    const output = JSON.stringify(log.mock.calls);
    expect(output).not.toContain("secret");
    expect(output).toContain("normal");
  });

  it("never emits an unterminated multiline sensitive value", () => {
    const log = vi.fn();
    const stream = createSafeStderrLogger(log, 64);
    stream.write('api_key="first-secret\nsecond-secret');
    stream.end();
    expect(JSON.stringify(log.mock.calls)).not.toContain("secret");
  });
});
