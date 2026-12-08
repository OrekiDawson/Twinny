import { TwinnyError, toErrorMessage } from "../errors.js";
import { DEFAULT_LARK_OPENAPI_BASE_URL, normalizeBaseUrl, TenantAccessTokenManager } from "./auth.js";
import type { FetchLike } from "./types.js";

export const LARK_MULTIPART_BODY_LIMIT = 30 * 1024 * 1024;

export interface LarkOpenApiClientOptions {
  tokenManager: TenantAccessTokenManager;
  baseUrl?: string;
  fetch?: FetchLike;
  maxRetries?: number;
  retryBaseDelayMs?: number;
  requestTimeoutMs?: number;
  now?: () => number;
}

export interface LarkOpenApiRequestOptions {
  method?: "GET" | "POST" | "DELETE" | "PATCH" | "PUT";
  query?: Record<string, string | number | boolean | undefined>;
  body?: unknown;
  signal?: AbortSignal;
  retry?: boolean;
}

export interface LarkOpenApiBinaryResponse {
  body: Buffer;
  contentType?: string;
  contentDisposition?: string;
}

export interface LarkOpenApiMultipartFile {
  fieldName: string;
  fileName: string;
  body: Buffer;
  contentType?: string;
}

export class LarkOpenApiError extends TwinnyError {
  constructor(
    message: string,
    readonly detail: { status?: number; code?: number; responseBody?: unknown; retryable?: boolean; retryAfterMs?: number; dispatched?: boolean },
    cause?: unknown
  ) {
    super(message, "LARK_OPENAPI_ERROR", cause);
    this.name = "LarkOpenApiError";
  }
}

export class LarkOpenApiClient {
  private readonly tokenManager: TenantAccessTokenManager;
  private readonly baseUrl: string;
  private readonly fetch: FetchLike;
  private readonly hasCustomFetch: boolean;
  private readonly maxRetries: number;
  private readonly retryBaseDelayMs: number;
  private readonly requestTimeoutMs: number;
  private readonly now: () => number;

  constructor(options: LarkOpenApiClientOptions) {
    this.tokenManager = options.tokenManager;
    this.baseUrl = normalizeBaseUrl(options.baseUrl ?? DEFAULT_LARK_OPENAPI_BASE_URL);
    this.fetch = options.fetch ?? globalFetch;
    this.hasCustomFetch = options.fetch !== undefined;
    this.maxRetries = options.maxRetries ?? 2;
    this.retryBaseDelayMs = options.retryBaseDelayMs ?? 100;
    this.requestTimeoutMs = options.requestTimeoutMs ?? 20_000;
    this.now = options.now ?? Date.now;
  }

  get multipartBodyLimit(): number | undefined {
    return this.hasCustomFetch ? undefined : LARK_MULTIPART_BODY_LIMIT;
  }

  async request(pathname: string, options: LarkOpenApiRequestOptions = {}): Promise<unknown> {
    const retry = options.retry ?? (options.method === undefined || options.method === "GET");
    const attempts = retry ? this.maxRetries + 1 : 1;
    let lastError: unknown;

    for (let attempt = 0; attempt < attempts; attempt += 1) {
      let dispatched = false;
      try {
        return await this.withTimeout(options.signal, (signal) => this.requestOnce(pathname, { ...options, signal }, () => { dispatched = true; }), () => dispatched);
      } catch (error) {
        lastError = error;
        if (attempt >= attempts - 1 || !isRetryableError(error)) {
          break;
        }
        const delay = this.retryDelay(error, attempt);
        if (delay === undefined) break;
        await sleep(delay, options.signal);
      }
    }

    throw lastError;
  }

  async download(pathname: string, options: LarkOpenApiRequestOptions = {}): Promise<LarkOpenApiBinaryResponse> {
    const retry = options.retry ?? true;
    const attempts = retry ? this.maxRetries + 1 : 1;
    let lastError: unknown;

    for (let attempt = 0; attempt < attempts; attempt += 1) {
      try {
        return await this.withTimeout(options.signal, (signal) => this.downloadOnce(pathname, { ...options, signal }));
      } catch (error) {
        lastError = error;
        if (attempt >= attempts - 1 || !isRetryableError(error)) {
          break;
        }
        const delay = this.retryDelay(error, attempt);
        if (delay === undefined) break;
        await sleep(delay, options.signal);
      }
    }

    throw lastError;
  }

  async uploadMultipart(
    pathname: string,
    fields: Record<string, string | number | boolean | undefined>,
    files: LarkOpenApiMultipartFile[],
    options: Pick<LarkOpenApiRequestOptions, "query" | "signal" | "retry"> = {}
  ): Promise<unknown> {
    if (this.hasCustomFetch) return this.uploadWithInjectedFetch(pathname, fields, files, options);
    const { uploadNativeMultipart } = await import("../app/wiring.js");
    return uploadNativeMultipart({ tokenManager: this.tokenManager, baseUrl: this.baseUrl, timeoutMs: this.requestTimeoutMs, maxRetries: this.maxRetries, retryBaseDelayMs: this.retryBaseDelayMs }, pathname, fields, files, options);
  }

  private async uploadWithInjectedFetch(pathname: string, fields: Record<string, string | number | boolean | undefined>, files: LarkOpenApiMultipartFile[], options: Pick<LarkOpenApiRequestOptions, "query" | "signal" | "retry">): Promise<unknown> {
    if (!["https://open.feishu.cn/open-apis", "https://open.larksuite.com/open-apis"].includes(this.baseUrl) || !pathname || /[?#\\\x00-\x1f\x7f]/.test(pathname)) throw new LarkOpenApiError("Native Lark upload parameters invalid", { dispatched: false, retryable: false });
    const url = this.buildUrl(pathname, options.query);
    if (!new URL(url).pathname.startsWith("/open-apis/")) throw new LarkOpenApiError("Native Lark upload parameters invalid", { dispatched: false, retryable: false });
    for (let attempt = 0; ; attempt++) {
      let dispatched = false;
      let rejection: LarkOpenApiError | undefined;
      try {
        return await this.withTimeout(options.signal, async (signal) => {
          signal.throwIfAborted();
          const token = await this.tokenManager.getTenantAccessToken();
          signal.throwIfAborted();
          const form = new FormData();
          for (const [key, value] of Object.entries(fields)) if (value !== undefined) form.append(key, String(value));
          for (const file of files) form.append(file.fieldName, new Blob([file.body], { type: file.contentType ?? "application/octet-stream" }), file.fileName);
          dispatched = true;
          const response = await this.fetch(url, { method: "POST", headers: { authorization: `Bearer ${token}` }, body: form, signal, redirect: "manual" });
          if (response.redirected || (response.status >= 300 && response.status < 400)) {
            void response.body?.cancel().catch(() => undefined);
            throw new LarkOpenApiError("Native Lark upload result unknown", { dispatched: true, retryable: false });
          }
          const body = await readJsonBody(response, response.ok);
          if (containsCredential(body, token)) throw new LarkOpenApiError("Native Lark upload result unknown", { dispatched: true, retryable: false });
          const record = toRecord(body);
          const code = typeof record.code === "number" ? record.code : undefined;
          if (response.status >= 500) throw new LarkOpenApiError("Native Lark upload result unknown", { dispatched: true, retryable: false });
          if (!response.ok || (code !== undefined && code !== 0)) {
            rejection = new LarkOpenApiError("Native Lark upload rejected", { status: response.status, code, responseBody: body, retryAfterMs: parseRetryAfter(response.headers?.get("retry-after"), this.now()), dispatched: true, retryable: false });
            throw rejection;
          }
          return body;
        }, () => dispatched);
      } catch (error) {
        if (dispatched) {
          if (rejection && error === rejection) throw error;
          throw new LarkOpenApiError("Native Lark upload result unknown", { dispatched: true, retryable: false });
        }
        if (!options.retry || attempt >= this.maxRetries || !isRetryableError(error)) throw error;
        const delay = this.retryDelay(error, attempt);
        if (delay === undefined) throw error;
        await sleep(delay, options.signal);
      }
    }
  }

  private retryDelay(error: unknown, attempt: number): number | undefined {
    const requested = error instanceof LarkOpenApiError ? error.detail.retryAfterMs : undefined;
    if (requested !== undefined && requested > 30_000) return undefined;
    return Math.max(this.retryBaseDelayMs * 2 ** attempt, requested ?? 0);
  }

  private async withTimeout<T>(signal: AbortSignal | undefined, operation: (signal: AbortSignal) => Promise<T>, wasDispatched?: () => boolean): Promise<T> {
    const timeout = AbortSignal.timeout(this.requestTimeoutMs);
    const combined = signal ? AbortSignal.any([signal, timeout]) : timeout;
    try {
      return await abortable(operation(combined), combined);
    } catch (error) {
      if (signal?.aborted) {
        throw new LarkOpenApiError("Lark OpenAPI request aborted", { retryable: false, dispatched: wasDispatched?.() }, error);
      }
      if (timeout.aborted) {
        throw new LarkOpenApiError("Lark OpenAPI request timed out", { retryable: true, dispatched: wasDispatched?.() }, error);
      }
      throw error;
    }
  }

  private async requestOnce(pathname: string, options: LarkOpenApiRequestOptions, markDispatched: () => void): Promise<unknown> {
    options.signal?.throwIfAborted();
    let token: string;
    try {
      token = await this.tokenManager.getTenantAccessToken();
    } catch (error) {
      const detail = error instanceof LarkOpenApiError ? error.detail : { retryable: isRetryableError(error) };
      throw new LarkOpenApiError("Lark OpenAPI token acquisition failed", { ...detail, dispatched: false }, error);
    }
    options.signal?.throwIfAborted();
    markDispatched();
    const response = await this.fetch(this.buildUrl(pathname, options.query), {
      method: options.method ?? "GET",
      headers: {
        authorization: `Bearer ${token}`,
        "content-type": "application/json"
      },
      body: options.body === undefined ? undefined : JSON.stringify(options.body),
      signal: options.signal
    });

    const body = await readJsonBody(response, response.ok);
    const record = toRecord(body);
    const code = typeof record.code === "number" ? record.code : undefined;

    if (!response.ok || (code !== undefined && code !== 0)) {
      const retryable = response.status === 429 || response.status >= 500;
      throw new LarkOpenApiError(
        `Lark OpenAPI request failed: ${formatOpenApiFailure(response, record)}`,
        { status: response.status, code, responseBody: body, retryable, retryAfterMs: parseRetryAfter(response.headers?.get("retry-after"), this.now()) }
      );
    }

    return body;
  }

  private async downloadOnce(pathname: string, options: LarkOpenApiRequestOptions): Promise<LarkOpenApiBinaryResponse> {
    options.signal?.throwIfAborted();
    const token = await this.tokenManager.getTenantAccessToken();
    options.signal?.throwIfAborted();
    const response = await this.fetch(this.buildUrl(pathname, options.query), {
      method: options.method ?? "GET",
      headers: {
        authorization: `Bearer ${token}`,
        "content-type": "application/json"
      },
      body: options.body === undefined ? undefined : JSON.stringify(options.body),
      signal: options.signal
    });

    if (!response.ok) {
      const retryAfterMs = parseRetryAfter(response.headers?.get("retry-after"), this.now());
      if (retryAfterMs !== undefined && (response.status === 429 || response.status >= 500)) {
        try {
          void response.body?.cancel().catch(() => undefined);
        } catch {
          // Preserve the HTTP failure even if the response stream cannot be cancelled.
        }
        throw new LarkOpenApiError(
          `Lark OpenAPI download failed: status=${response.status}`,
          { status: response.status, retryable: true, retryAfterMs }
        );
      }
      const failure = await readDownloadFailure(response);
      throw new LarkOpenApiError(
        `Lark OpenAPI download failed: ${failure.message}`,
        {
          status: response.status,
          code: failure.code,
          responseBody: failure.body,
          retryable: response.status === 429 || response.status >= 500,
          retryAfterMs
        }
      );
    }
    if (!response.arrayBuffer) {
      throw new LarkOpenApiError("Lark OpenAPI binary response cannot be read in this runtime", {
        status: response.status
      });
    }

    return {
      body: Buffer.from(await response.arrayBuffer()),
      contentType: response.headers?.get("content-type") ?? undefined,
      contentDisposition: response.headers?.get("content-disposition") ?? undefined
    };
  }

  private buildUrl(pathname: string, query?: Record<string, string | number | boolean | undefined>): string {
    const path = pathname.startsWith("/") ? pathname : `/${pathname}`;
    const url = new URL(`${this.baseUrl}${path}`);
    for (const [key, value] of Object.entries(query ?? {})) {
      if (value !== undefined) {
        url.searchParams.set(key, String(value));
      }
    }
    return url.toString();
  }
}

function containsCredential(value: unknown, token: string): boolean {
  if (typeof value === "string") return value.includes(token);
  if (Array.isArray(value)) return value.some((entry) => containsCredential(entry, token));
  if (value && typeof value === "object") return Object.entries(value).some(([key, entry]) => key.includes(token) || containsCredential(entry, token));
  return false;
}

function parseRetryAfter(value: string | null | undefined, now: number): number | undefined {
  if (!value) return undefined;
  const trimmed = value.trim();
  if (/^\d+$/.test(trimmed)) return Number(trimmed) * 1000;
  const date = Date.parse(trimmed);
  return Number.isFinite(date) ? Math.max(0, date - now) : undefined;
}

function isRetryableError(error: unknown): boolean {
  if (error instanceof LarkOpenApiError) {
    return error.detail.retryable === true;
  }
  return error instanceof TypeError && error.message === "fetch failed";
}

function abortable<T>(operation: Promise<T>, signal: AbortSignal): Promise<T> {
  return new Promise((resolve, reject) => {
    if (signal.aborted) {
      void operation.catch(() => undefined);
      reject(signal.reason);
      return;
    }
    const onAbort = () => {
      signal.removeEventListener("abort", onAbort);
      reject(signal.reason);
    };
    signal.addEventListener("abort", onAbort, { once: true });
    operation.then(resolve, reject).finally(() => signal.removeEventListener("abort", onAbort));
  });
}

function formatOpenApiFailure(response: { status: number; statusText: string }, body: Record<string, unknown>): string {
  const msg = typeof body.msg === "string" && body.msg.length > 0 ? body.msg : response.statusText;
  return `status=${response.status} code=${String(body.code ?? "unknown")} msg=${msg}`;
}

async function readDownloadFailure(response: { status: number; statusText: string; text?: () => Promise<string> }): Promise<{
  message: string;
  code?: number;
  body?: unknown;
}> {
  const text = response.text ? await response.text().catch(() => "") : "";
  const body = parseJsonBodyText(text);
  const record = toRecord(body);
  const code = typeof record.code === "number" ? record.code : undefined;
  const msg = typeof record.msg === "string" && record.msg.length > 0 ? record.msg : text || response.statusText;
  return {
    message: `status=${response.status} code=${String(code ?? "unknown")} msg=${msg}`,
    code,
    body
  };
}

function parseJsonBodyText(text: string): unknown {
  if (!text) {
    return undefined;
  }
  try {
    return JSON.parse(text) as unknown;
  } catch {
    return { raw: text };
  }
}

async function readJsonBody(response: { json(): Promise<unknown>; text?: () => Promise<string> }, requireJson: boolean): Promise<unknown> {
  if (response.text) {
    const text = await response.text();
    if (requireJson) {
      try {
        return JSON.parse(text) as unknown;
      } catch (error) {
        throw new LarkOpenApiError("Lark OpenAPI returned invalid JSON", { retryable: false }, error);
      }
    }
    return parseJsonBodyText(text);
  }
  try {
    return await response.json();
  } catch (error) {
    throw new LarkOpenApiError(`Lark OpenAPI returned invalid JSON: ${toErrorMessage(error)}`, {}, error);
  }
}

function toRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : {};
}

function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) {
      reject(new LarkOpenApiError("Lark OpenAPI request aborted", { retryable: false }, signal.reason));
      return;
    }
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(timer);
      reject(new LarkOpenApiError("Lark OpenAPI request aborted", { retryable: false }, signal?.reason));
    };
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

const globalFetch: FetchLike = async (input, init) => {
  if (typeof fetch !== "function") {
    throw new TwinnyError("global fetch is not available in this Node.js runtime", "LARK_FETCH_UNAVAILABLE");
  }
  return fetch(input, init);
};
