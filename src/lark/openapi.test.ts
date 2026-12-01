import { describe, expect, it, vi } from "vitest";
import { TenantAccessTokenManager } from "./auth.js";
import { LarkOpenApiClient, type LarkOpenApiError } from "./openapi.js";
import type { FetchLike } from "./types.js";

describe("LarkOpenApiClient", () => {
  it("does not treat a malformed successful response as confirmed delivery", async () => {
    const fetch = sequenceFetch([
      { code: 0, tenant_access_token: "tenant-token", expire: 7200 },
      textResponse(200, "OK", "invalid response")
    ]);
    await expect(createOpenApiClient(fetch).request("/im/v1/messages/om_1/reply", { method: "POST" }))
      .rejects.toMatchObject({ message: "Lark OpenAPI returned invalid JSON", detail: { retryable: false } });
    expect(fetch).toHaveBeenCalledTimes(2);
  });

  it("preserves non-JSON failure bodies instead of leaking JSON parser errors", async () => {
    const fetch = sequenceFetch([
      { code: 0, tenant_access_token: "tenant-token", expire: 7200 },
      textResponse(404, "Not Found", "404 page not found")
    ]);
    const client = createOpenApiClient(fetch);

    await expect(client.request("/im/v1/chats/oc_project/link", { method: "GET" })).rejects.toMatchObject({
      name: "LarkOpenApiError",
      message: "Lark OpenAPI request failed: status=404 code=unknown msg=Not Found",
      detail: {
        status: 404,
        responseBody: { raw: "404 page not found" },
        retryable: false
      }
    } satisfies Partial<LarkOpenApiError>);
  });

  it("does not repeat a POST when its response is lost", async () => {
    const fetch = vi.fn()
      .mockResolvedValueOnce({ ok: true, status: 200, statusText: "OK", json: async () => ({ code: 0, tenant_access_token: "token", expire: 7200 }) })
      .mockRejectedValue(new TypeError("fetch failed"));
    const client = createOpenApiClient(fetch);
    await expect(client.request("/im/v1/messages/om_1/reply", { method: "POST", body: { content: "hello" } })).rejects.toThrow("fetch failed");
    expect(fetch).toHaveBeenCalledTimes(2);
  });

  it("does not retry an aborted request", async () => {
    const controller = new AbortController();
    const fetch = vi.fn()
      .mockResolvedValueOnce({ ok: true, status: 200, statusText: "OK", json: async () => ({ code: 0, tenant_access_token: "token", expire: 7200 }) })
      .mockImplementationOnce(async () => { controller.abort(); throw new DOMException("aborted", "AbortError"); });
    const client = createOpenApiClient(fetch);
    await expect(client.request("/im/v1/messages", { signal: controller.signal })).rejects.toMatchObject({
      message: "Lark OpenAPI request aborted", detail: { retryable: false }
    });
    expect(fetch).toHaveBeenCalledTimes(2);
  });

  it("retries rate-limited and server-error reads", async () => {
    const fetch = sequenceFetch([
      { code: 0, tenant_access_token: "token", expire: 7200 },
      textResponse(429, "Too Many Requests", ""),
      textResponse(503, "Unavailable", ""),
      { code: 0, data: { ok: true } }
    ]);
    await expect(createOpenApiClient(fetch).request("/im/v1/messages")).resolves.toEqual({ code: 0, data: { ok: true } });
    expect(fetch).toHaveBeenCalledTimes(4);
  });

  it("honors Retry-After before retrying a rate-limited read", async () => {
    const limited = { ...textResponse(429, "Too Many Requests", ""), headers: { get: (key: string) => key === "retry-after" ? "1" : null } };
    const fetch = sequenceFetch([
      { code: 0, tenant_access_token: "token", expire: 7200 }, limited, { code: 0 }
    ]);
    const start = Date.now();
    await expect(createOpenApiClient(fetch).request("/im/v1/messages")).resolves.toEqual({ code: 0 });
    expect(Date.now() - start).toBeGreaterThanOrEqual(900);
    expect(fetch).toHaveBeenCalledTimes(3);
  });

  it("does not retry early when Retry-After exceeds the wait limit", async () => {
    const limited = { ...textResponse(429, "Too Many Requests", ""), headers: { get: (key: string) => key === "retry-after" ? "60" : null } };
    const fetch = sequenceFetch([{ code: 0, tenant_access_token: "token", expire: 7200 }, limited]);
    await expect(createOpenApiClient(fetch).request("/im/v1/messages")).rejects.toMatchObject({
      detail: { status: 429, retryAfterMs: 60_000 }
    });
    expect(fetch).toHaveBeenCalledTimes(2);
  });

  it("preserves a download rate limit without waiting for a stalled error body", async () => {
    const cancel = vi.fn().mockRejectedValue(new Error("stream cancellation failed"));
    const limited = {
      ...textResponse(429, "Too Many Requests", ""),
      headers: { get: (key: string) => key === "retry-after" ? "60" : null },
      body: { cancel },
      text: () => new Promise<string>(() => {})
    };
    const fetch = sequenceFetch([{ code: 0, tenant_access_token: "token", expire: 7200 }, limited]);
    await expect(createOpenApiClient(fetch).download("/im/v1/files/file")).rejects.toMatchObject({
      detail: { status: 429, retryAfterMs: 60_000 }
    });
    expect(fetch).toHaveBeenCalledTimes(2);
    expect(cancel).toHaveBeenCalledOnce();
  });

  it("marks a failed token request as not dispatched", async () => {
    const fetch = vi.fn().mockRejectedValue(new TypeError("fetch failed"));
    const client = createOpenApiClient(fetch);
    await expect(client.request("/im/v1/messages", { method: "POST" })).rejects.toMatchObject({
      message: "Lark OpenAPI token acquisition failed",
      detail: { dispatched: false }
    });
    expect(fetch).toHaveBeenCalledTimes(1);
  });

  it("times out while waiting for a token and does not send later", async () => {
    let release!: (value: unknown) => void;
    const fetch = vi.fn().mockImplementationOnce(() => new Promise((resolve) => { release = resolve; }));
    const tokenManager = new TenantAccessTokenManager({ appId: "app", appSecret: "secret", fetch });
    const client = new LarkOpenApiClient({ tokenManager, fetch, requestTimeoutMs: 20, maxRetries: 0 });
    const keepAlive = setTimeout(() => undefined, 500);
    try {
      await expect(client.request("/im/v1/messages", { method: "POST" })).rejects.toMatchObject({
        message: "Lark OpenAPI request timed out", detail: { dispatched: false }
      });
      release({ ok: true, status: 200, statusText: "OK", json: async () => ({ code: 0, tenant_access_token: "token", expire: 7200 }) });
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(fetch).toHaveBeenCalledTimes(1);
    } finally {
      clearTimeout(keepAlive);
    }
  });
});

function createOpenApiClient(fetch: FetchLike) {
  const tokenManager = new TenantAccessTokenManager({
    appId: "cli_1234567890abcdef",
    appSecret: "secret",
    fetch
  });
  return new LarkOpenApiClient({
    tokenManager,
    fetch,
    retryBaseDelayMs: 0
  });
}

function sequenceFetch(responses: unknown[]): FetchLike {
  const fetch = vi.fn(async () => {
    const response = responses.shift();
    if (response === undefined) {
      throw new Error("unexpected fetch call");
    }
    if (isFetchResponse(response)) {
      return response;
    }
    return {
      ok: true,
      status: 200,
      statusText: "OK",
      json: async () => response
    };
  });
  return fetch;
}

function textResponse(status: number, statusText: string, body: string) {
  return {
    ok: status >= 200 && status < 300,
    status,
    statusText,
    json: async () => {
      throw new SyntaxError("Unexpected non-whitespace character after JSON at position 4");
    },
    text: async () => body
  };
}

function isFetchResponse(value: unknown): value is Awaited<ReturnType<FetchLike>> {
  return Boolean(value && typeof value === "object" && "ok" in value && "status" in value && "json" in value);
}
