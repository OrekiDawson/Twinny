import { describe, expect, it } from "vitest";
import { redactCredentials, redactCredentialText } from "./credentials.js";

describe("credential redaction", () => {
  it("masks structured credentials recursively without hiding ordinary fields", () => {
    expect(redactCredentials({ model: "example", nested: { api_key: "key-value", appSecret: "bot-value", Authorization: "Bearer bearer-value", token: "token-value" } })).toEqual({
      model: "example", nested: { api_key: "[REDACTED]", appSecret: "[REDACTED]", Authorization: "[REDACTED]", token: "[REDACTED]" }
    });
  });

  it("masks credentials embedded in configuration and error text", () => {
    const text = 'api_key = "key-value"\napp_secret = "bot-value"\nAuthorization: Bearer bearer-value\naccess_token=token-value';
    const redacted = redactCredentialText(text);
    for (const secret of ["key-value", "bot-value", "bearer-value", "token-value"]) expect(redacted).not.toContain(secret);
    expect(redacted).toContain("[REDACTED]");
  });

  it("masks basic authorization and credentials inside serialized JSON", () => {
    const text = 'Authorization: Basic fake-basic\n' + JSON.stringify({ payload: JSON.stringify({ api_key: "fake-nested-key" }) });
    const redacted = redactCredentialText(text);
    expect(redacted).not.toContain("fake-basic");
    expect(redacted).not.toContain("fake-nested-key");
  });

  it("masks escaped quotes in credentials across serialization layers", () => {
    const value = 'fake-head"fake-tail';
    const assignment = `api_key=${JSON.stringify(value)}`;
    const nested = JSON.stringify({ payload: JSON.stringify({ api_key: value }) });
    for (const text of [assignment, nested, JSON.stringify(nested)]) {
      const result = redactCredentialText(text);
      expect(result).not.toContain("fake-head");
      expect(result).not.toContain("fake-tail");
      expect(result).toContain("[REDACTED]");
    }
  });

  it("masks quoted bearer and basic credentials before processing authentication fragments", () => {
    for (const scheme of ["Bearer", "Basic"]) {
      const value = `${scheme} fake-head\\"fake-tail`;
      const result = redactCredentialText(`api_key="${value}"`);
      expect(result).not.toContain("fake-head");
      expect(result).not.toContain("fake-tail");
    }
  });

  it("masks unquoted bearer and basic credentials in sensitive assignments", () => {
    for (const scheme of ["Bearer", "Basic"]) {
      for (const key of ["api_key", "token", "authorization"]) {
        expect(redactCredentialText(`${key}=${scheme} fake-unquoted-secret`)).not.toContain("fake-unquoted-secret");
      }
    }
  });

  it("masks authentication values whose padding resembles a sensitive assignment", () => {
    for (const scheme of ["Bearer", "Basic"]) {
      for (const padding of ["=", "=="]) {
        const secretBody = "fake-access-token";
        const secret = `${secretBody}${padding}`;
        const result = redactCredentialText(`api_key=${scheme} ${secret}`);
        expect(result).not.toContain(secret);
        expect(result).not.toContain(secretBody);
      }
    }
  });

  it("redacts adjacent sensitive assignments after an authentication scheme", () => {
    for (const scheme of ["Bearer", "Basic"]) {
      for (const separator of [" ", "\n", "\r\n"]) {
        for (const key of ["api_key", "token", "password"]) {
          const result = redactCredentialText(`api_key=${scheme}${separator}${key}="fake-adjacent-secret"`);
          expect(result).not.toContain("fake-adjacent-secret");
        }
      }
    }
  });

  it("omits serialized sensitive values containing literal line breaks", () => {
    for (const text of ['api_key=\\"first-secret\nsecond-secret\\"', '{\\"api_key\\":\\"first-secret\nsecond-secret\\"}']) {
      const result = redactCredentialText(text);
      expect(result).not.toContain("first-secret");
      expect(result).not.toContain("second-secret");
    }
  });

  it("omits multiline diagnostics with an unclosed sensitive value", () => {
    for (const separator of ["\n", "\r\n"]) {
      for (const quote of ['"', "'"]) {
        const text = `api_key=${quote}fake-first${separator}fake-second`;
        expect(redactCredentialText(text)).toBe("[REDACTED] multiline diagnostic omitted");
        expect(JSON.stringify(redactCredentials({ message: text }))).not.toContain("fake-second");
      }
    }
  });

  it("omits unclosed triple-quoted multiline sensitive values", () => {
    const result = redactCredentialText('api_key="""fake-first\nfake-second');
    expect(result).not.toContain("fake-first");
    expect(result).not.toContain("fake-second");
  });

  it("preserves later diagnostic text after a closed JSON string value", () => {
    for (const input of ['api_key="fake-secret"\nconnection failed', 'api_key="fake-secret" connection failed\n']) {
      const result = redactCredentialText(input);
      expect(result).not.toContain("fake-secret");
      expect(result).toContain("connection failed");
    }
  });

  it("bounds deeply serialized and oversized sensitive diagnostics", () => {
    let nested = JSON.stringify({ api_key: "fake-deep-secret" });
    for (let i = 0; i < 10; i++) nested = JSON.stringify({ payload: nested });
    const deepResult = redactCredentialText(nested);
    expect(deepResult).not.toContain("fake-deep-secret");
    expect(deepResult).toContain("omitted");
    const largeResult = redactCredentialText('api_key=\\"fake-large-secret\\"' + "x".repeat(262_144));
    expect(largeResult).not.toContain("fake-large-secret");
    expect(largeResult).toContain("omitted");
  });

  it("masks numeric passwords and PINs in nested serialized JSON", () => {
    const input = JSON.stringify({ payload: JSON.stringify({ password: 12345678, pin: 987654 }) });
    const result = redactCredentialText(input);
    expect(result).not.toContain("12345678");
    expect(result).not.toContain("987654");
    expect(JSON.stringify(redactCredentials({ pin: 987654 }))).not.toContain("987654");
    expect(JSON.stringify(redactCredentials({ user_pin: 987654 }))).not.toContain("987654");
  });

  it("preserves ordinary fields in formatted JSON with serialized credentials", () => {
    const input = JSON.stringify({ message: "connection failed", payload: JSON.stringify({ user_pin: 987654 }) }, null, 2);
    const result = redactCredentialText(input);
    expect(result).toContain("connection failed");
    expect(result).not.toContain("987654");
    expect(result).not.toContain("diagnostic omitted");
  });

  it("does not mistake ordinary words ending in pin for PIN fields", () => {
    expect(redactCredentialText('spin=enabled user_pin=123456')).toContain('spin=enabled');
    const nested = JSON.stringify({ payload: JSON.stringify({ spin: "enabled", user_pin: 123456 }) });
    const result = redactCredentialText(nested);
    expect(result).toContain("enabled");
    expect(result).not.toContain("123456");
    expect(redactCredentials({ spin: "enabled", user_pin: 123456 })).toEqual({ spin: "enabled", user_pin: "[REDACTED]" });
  });

  it("masks complete Digest and proxy authorization headers", () => {
    const text = 'Authorization: Digest username="fake-user", response="fake-response"\nProxy-Authorization: Custom fake-proxy';
    const result = redactCredentialText(text);
    for (const secret of ["fake-user", "fake-response", "fake-proxy"]) expect(result).not.toContain(secret);
  });

  it("handles a long non-sensitive identifier without pathological backtracking", () => {
    expect(redactCredentialText("a".repeat(100_000))).toHaveLength(100_000);
  });

  it("masks errors and handles cyclic values", () => {
    const cyclic: Record<string, unknown> = { error: new Error("api_key=key-value") };
    cyclic.self = cyclic;
    const result = JSON.stringify(redactCredentials(cyclic));
    expect(result).not.toContain("key-value");
    expect(result).toContain("[Circular]");
  });
});
