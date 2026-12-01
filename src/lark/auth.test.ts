import { describe, expect, it, vi } from "vitest";
import { TenantAccessTokenManager } from "./auth.js";
import type { FetchLike } from "./types.js";

describe("TenantAccessTokenManager", () => {
  it("fetches and caches tenant access tokens", async () => {
    let now = 1_000;
    const fetch = vi.fn(async () => jsonResponse({ code: 0, tenant_access_token: "token-1", expire: 7200 })) satisfies FetchLike;
    const manager = new TenantAccessTokenManager({
      appId: "cli_1234567890abcdef",
      appSecret: "secret",
      fetch,
      now: () => now
    });

    await expect(manager.getTenantAccessToken()).resolves.toBe("token-1");
    await expect(manager.getTenantAccessToken()).resolves.toBe("token-1");

    expect(fetch).toHaveBeenCalledTimes(1);
    expect(fetch).toHaveBeenCalledWith("https://open.feishu.cn/open-apis/auth/v3/tenant_access_token/internal", {
      method: "POST",
      headers: {
        "content-type": "application/json"
      },
      signal: expect.any(AbortSignal),
      body: JSON.stringify({
        app_id: "cli_1234567890abcdef",
        app_secret: "secret"
      })
    });

    now += 7_200_000;
    await expect(manager.getTenantAccessToken()).resolves.toBe("token-1");
    expect(fetch).toHaveBeenCalledTimes(2);
  });

  it("shares concurrent refreshes", async () => {
    let resolveFetch!: (value: ReturnType<typeof jsonResponse>) => void;
    const fetch = vi.fn(
      () =>
        new Promise<ReturnType<typeof jsonResponse>>((resolve) => {
          resolveFetch = resolve;
        })
    ) satisfies FetchLike;
    const manager = new TenantAccessTokenManager({
      appId: "cli_1234567890abcdef",
      appSecret: "secret",
      fetch
    });

    const first = manager.getTenantAccessToken();
    const second = manager.getTenantAccessToken();
    resolveFetch(jsonResponse({ code: 0, tenant_access_token: "token-1", expire: 7200 }));

    await expect(Promise.all([first, second])).resolves.toEqual(["token-1", "token-1"]);
    expect(fetch).toHaveBeenCalledTimes(1);
  });

  it("shares concurrent forced refreshes", async () => {
    let release!: (value: ReturnType<typeof jsonResponse>) => void;
    const fetch = vi.fn(() => new Promise<ReturnType<typeof jsonResponse>>((resolve) => { release = resolve; })) satisfies FetchLike;
    const manager = new TenantAccessTokenManager({ appId: "app", appSecret: "secret", fetch });
    const first = manager.getTenantAccessToken({ forceRefresh: true });
    const second = manager.getTenantAccessToken({ forceRefresh: true });
    release(jsonResponse({ code: 0, tenant_access_token: "new", expire: 7200 }));
    await expect(Promise.all([first, second])).resolves.toEqual(["new", "new"]);
    expect(fetch).toHaveBeenCalledTimes(1);
  });

  it("uses a valid cached token while a forced refresh fails", async () => {
    let rejectRefresh!: (error: Error) => void;
    const fetch = vi.fn()
      .mockResolvedValueOnce(jsonResponse({ code: 0, tenant_access_token: "cached", expire: 7200 }))
      .mockImplementationOnce(() => new Promise((_resolve, reject) => { rejectRefresh = reject; })) satisfies FetchLike;
    const manager = new TenantAccessTokenManager({ appId: "app", appSecret: "secret", fetch });
    await expect(manager.getTenantAccessToken()).resolves.toBe("cached");
    const refresh = manager.getTenantAccessToken({ forceRefresh: true });
    const failure = expect(refresh).rejects.toThrow("refresh failed");
    await expect(manager.getTenantAccessToken()).resolves.toBe("cached");
    rejectRefresh(new Error("refresh failed"));
    await failure;
    await expect(manager.getTenantAccessToken()).resolves.toBe("cached");
    expect(fetch).toHaveBeenCalledTimes(2);
  });

  it("does not cache an old response after the token was cleared", async () => {
    const releases: Array<(value: ReturnType<typeof jsonResponse>) => void> = [];
    const fetch = vi.fn(() => new Promise<ReturnType<typeof jsonResponse>>((resolve) => { releases.push(resolve); })) satisfies FetchLike;
    const manager = new TenantAccessTokenManager({ appId: "app", appSecret: "secret", fetch });
    const old = manager.getTenantAccessToken();
    manager.clear();
    const current = manager.getTenantAccessToken();
    releases[1]!(jsonResponse({ code: 0, tenant_access_token: "new", expire: 7200 }));
    await expect(current).resolves.toBe("new");
    releases[0]!(jsonResponse({ code: 0, tenant_access_token: "old", expire: 7200 }));
    await expect(old).resolves.toBe("old");
    expect(manager.snapshot?.token).toBe("new");
  });
});

function jsonResponse(body: unknown) {
  return {
    ok: true,
    status: 200,
    statusText: "OK",
    json: async () => body
  };
}
