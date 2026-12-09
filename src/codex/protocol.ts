import { EventEmitter } from "node:events";
import type { Readable, Writable } from "node:stream";
import type { Logger } from "pino";
import { TwinnyError, toErrorMessage } from "../errors.js";
import { logger as defaultLogger } from "../observability/logs.js";
import { TWINNY_VERSION } from "../version.js";

const nativeBridgeFrameMaxBytes = 8 * 1024 * 1024;

export type CodexRequestId = string | number;

type BridgeWritable = Writable & {
  writeBridgeMessage?: (json: string, id: CodexRequestId | undefined, done: (error?: Error | null) => void) => void;
  enableResponseTickets?: () => string;
  releaseResponseTickets?: () => void;
  acceptResponseTicket?: (id: CodexRequestId, ticket: unknown) => boolean;
  cancelRequest?: (id: CodexRequestId) => void;
};

export interface CodexRequestMessage<TParams = unknown> {
  id: CodexRequestId;
  method: string;
  params?: TParams;
}

export interface CodexNotificationMessage<TParams = unknown> {
  method: string;
  params?: TParams;
}

export interface CodexResponseError {
  code?: number | string;
  message: string;
  data?: unknown;
}

export interface CodexResponseMessage<TResult = unknown> {
  id: CodexRequestId;
  result?: TResult;
  error?: CodexResponseError;
}

export type CodexIncomingMessage =
  | CodexResponseMessage
  | CodexRequestMessage
  | CodexNotificationMessage;

export interface InitializeParams {
  clientInfo: {
    name: string;
    title: string | null;
    version: string;
  };
  capabilities: {
    experimentalApi: boolean;
    optOutNotificationMethods?: string[] | null;
  } | null;
}

export interface InitializeResponse {
  userAgent: string;
  codexHome: string;
  platformFamily: string;
  platformOs: string;
}

export interface PendingRequest {
  method: string;
  resolve: (result: unknown) => void;
  reject: (error: Error) => void;
  timeout: NodeJS.Timeout | undefined;
  cleanupAbort?: () => void;
  controlResponse?: string;
}

type ControlRequest = {
  response: string;
  send: (id: string) => Promise<void>;
};

export function controlOutcomeUnknown(cause?: unknown): TwinnyError {
  return new TwinnyError("Native command outcome is unknown", "COMMAND_OUTCOME_UNKNOWN", cause);
}

export interface CodexProtocolClientOptions {
  requestTimeoutMs?: number;
  requestIdPrefix?: string;
  logger?: Pick<Logger, "warn">;
  bridgeControl?: { method: string; onEvent: (event: unknown) => void };
}

export interface CodexProtocolClientEvents {
  notification: [message: CodexNotificationMessage];
  serverRequest: [message: CodexRequestMessage];
  response: [message: CodexResponseMessage];
  message: [message: CodexIncomingMessage];
  error: [error: Error];
  close: [];
}

export declare interface CodexProtocolClient {
  on<K extends keyof CodexProtocolClientEvents>(
    event: K,
    listener: (...args: CodexProtocolClientEvents[K]) => void
  ): this;
  once<K extends keyof CodexProtocolClientEvents>(
    event: K,
    listener: (...args: CodexProtocolClientEvents[K]) => void
  ): this;
  off<K extends keyof CodexProtocolClientEvents>(
    event: K,
    listener: (...args: CodexProtocolClientEvents[K]) => void
  ): this;
  emit<K extends keyof CodexProtocolClientEvents>(
    event: K,
    ...args: CodexProtocolClientEvents[K]
  ): boolean;
}

export class CodexProtocolClient extends EventEmitter {
  private readonly pending = new Map<CodexRequestId, PendingRequest>();
  private readonly controlPending = new Map<string, number>();
  private readonly requestTimeoutMs: number;
  private readonly requestIdPrefix: string;
  private readonly log: Pick<Logger, "warn">;
  private readonly bridgeControl: CodexProtocolClientOptions["bridgeControl"];
  private readonly bridgeNotificationEvents = new WeakMap<object, unknown>();
  private readonly responseTicketKey: string | undefined;
  private nextRequestId = 1;
  private readLoopDone: Promise<void> | undefined;
  private readLoopError: TwinnyError | undefined;
  private closed = false;
  private resolveClosed!: () => void;
  private readonly closedSignal = new Promise<void>((resolve) => { this.resolveClosed = resolve; });

  constructor(
    private readonly readable: Readable,
    private readonly writable: BridgeWritable,
    options: CodexProtocolClientOptions = {}
  ) {
    super();
    this.requestTimeoutMs = options.requestTimeoutMs ?? 120_000;
    this.requestIdPrefix = options.requestIdPrefix ?? "twinny";
    this.log = options.logger ?? defaultLogger;
    this.bridgeControl = options.bridgeControl;
    this.responseTicketKey = this.writable.enableResponseTickets?.();
    this.writable.on("error", (error: Error) => this.failWritable(error));
    this.writable.on("close", () => this.failWritable(new Error("Codex stdin closed")));
  }

  start(): void {
    if (this.readLoopDone) {
      return;
    }
    this.readLoopDone = this.readLoop().catch((error: unknown) => {
      const parsedError = error instanceof TwinnyError && error.code === "CODEX_PROTOCOL_CALLBACK_ERROR"
        ? error
        : new TwinnyError("Codex protocol read failed", "CODEX_PROTOCOL_READ_ERROR", error);
      this.readLoopError = parsedError;
      if (this.closed) return;
      this.closed = true;
      this.resolveClosed();
      this.failAllPending(parsedError);
      if (this.listenerCount("error") > 0) this.emit("error", parsedError);
      this.emit("close");
    }).finally(() => {
      this.writable.releaseResponseTickets?.();
    });
  }

  async waitForClose(): Promise<void> {
    if (this.readLoopDone || this.closed) await this.closedSignal;
  }

  /** 等待读取循环排空；桥接清理状态可能晚于本地关闭请求。 */
  async waitForDrain(): Promise<void> {
    if (!this.readLoopDone) {
      throw new TwinnyError("Codex protocol read loop was not started", "CODEX_PROTOCOL_NOT_STARTED");
    }
    await this.readLoopDone;
    if (this.readLoopError) throw this.readLoopError;
  }

  async initialize(params: InitializeParams): Promise<InitializeResponse> {
    const response = await this.request<InitializeResponse>("initialize", params);
    this.notify("initialized");
    return response;
  }

  request<TResult = unknown, TParams = unknown>(
    method: string,
    params?: TParams,
    options: { timeoutMs?: number; signal?: AbortSignal; control?: ControlRequest } = {}
  ): Promise<TResult> {
    const { control } = options;
    if (this.closed) {
      return Promise.reject(control
        ? new TwinnyError("Native command bridge is unavailable", "COMMAND_UNAVAILABLE")
        : new TwinnyError("Codex protocol connection is closed", "CODEX_PROTOCOL_CLOSED"));
    }
    const count = control ? this.controlPending.get(control.response) ?? 0 : 0;
    if (count >= 64) {
      return Promise.reject(new TwinnyError("Too many pending command requests", "COMMAND_BUSY"));
    }
    if (options.signal?.aborted) return Promise.reject(new TwinnyError("Codex request cancelled", "CODEX_REQUEST_CANCELLED"));

    const id = this.allocateRequestId();
    const message: CodexRequestMessage<TParams> =
      params === undefined ? { id, method } : { id, method, params };
    let sent = false;

    const promise = new Promise<unknown>((resolve, reject) => {
      const timeoutMs = options.timeoutMs ?? this.requestTimeoutMs;
      const cancel = (code: string, message: string) => {
        if (!this.takePending(id)) return;
        if (sent) {
          try { this.writable.cancelRequest?.(id); } catch (error) { this.failWritable(error); }
        }
        reject(control ? controlOutcomeUnknown() : new TwinnyError(message, code));
      };
      const timeout =
        timeoutMs > 0
          ? setTimeout(() => {
              cancel("CODEX_REQUEST_TIMEOUT", `Timed out waiting for Codex response to ${method}; outcome may be unknown`);
            }, timeoutMs)
          : undefined;
      const onAbort = () => cancel("CODEX_REQUEST_CANCELLED", "Codex request cancelled; outcome may be unknown");
      options.signal?.addEventListener("abort", onAbort, { once: true });
      if (control) this.controlPending.set(control.response, count + 1);
      this.pending.set(id, { method, resolve, reject, timeout, controlResponse: control?.response,
        cleanupAbort: () => options.signal?.removeEventListener("abort", onAbort) });
    });

    if (control) {
      try {
        void control.send(id).catch((error) => this.takePending(id)?.reject(error));
      } catch (error) {
        this.takePending(id)?.reject(controlOutcomeUnknown(error));
      }
      return promise as Promise<TResult>;
    }
    try {
      this.writeJson(message, () => {
        if (!this.pending.has(id)) return false;
        sent = true;
        return true;
      }, id);
    } catch (error) {
      if (error instanceof TwinnyError && error.code === "CODEX_PROTOCOL_SERIALIZATION_ERROR") {
        this.takePending(id)?.reject(error);
      } else {
        this.failWritable(error);
      }
    }

    return promise as Promise<TResult>;
  }

  notify<TParams = unknown>(method: string, params?: TParams): void {
    const message: CodexNotificationMessage<TParams> =
      params === undefined ? { method } : { method, params };
    this.writeJson(message);
  }

  respond<TResult = unknown>(id: CodexRequestId, result: TResult): void {
    this.writeJson({ id, result });
  }

  respondError(id: CodexRequestId, error: CodexResponseError): void {
    this.writeJson({ id, error });
  }

  close(): void {
    if (this.closed) {
      return;
    }
    this.closed = true;
    this.resolveClosed();
    this.writable.end();
    this.failAllPending(new TwinnyError("Codex protocol connection closed", "CODEX_PROTOCOL_CLOSED"));
  }

  closeControlRequests(): void {
    for (const [id, request] of this.pending) {
      if (request.controlResponse) this.takePending(id)?.reject(controlOutcomeUnknown());
    }
  }

  private takePending(id: CodexRequestId): PendingRequest | undefined {
    const request = this.pending.get(id);
    if (!request) return;
    this.pending.delete(id);
    if (request.controlResponse) {
      const count = this.controlPending.get(request.controlResponse) ?? 1;
      if (count === 1) this.controlPending.delete(request.controlResponse);
      else this.controlPending.set(request.controlResponse, count - 1);
    }
    if (request.timeout) clearTimeout(request.timeout);
    request.cleanupAbort?.();
    return request;
  }

  bridgeNotificationEvent(message: CodexNotificationMessage): unknown {
    return this.bridgeNotificationEvents.get(message);
  }

  private allocateRequestId(): string {
    return `${this.requestIdPrefix}-${this.nextRequestId++}`;
  }

  private async readLoop(): Promise<void> {
    let buffer = "";
    let bufferedBytes = 0;
    this.readable.setEncoding("utf8");
    for await (const chunk of this.readable) {
      buffer += chunk;
      if (this.responseTicketKey) bufferedBytes += Buffer.byteLength(chunk);
      let newlineIndex = buffer.indexOf("\n");
      while (newlineIndex !== -1) {
        const line = buffer.slice(0, newlineIndex);
        if (this.responseTicketKey) {
          const frameBytes = Buffer.byteLength(line) + 1;
          if (frameBytes > nativeBridgeFrameMaxBytes) {
            throw new TwinnyError("Invalid native bridge frame size", "CODEX_PROTOCOL_READ_ERROR");
          }
          bufferedBytes -= frameBytes;
        }
        buffer = buffer.slice(newlineIndex + 1);
        this.dispatchLine(line);
        newlineIndex = buffer.indexOf("\n");
      }
      if (bufferedBytes >= nativeBridgeFrameMaxBytes) {
        throw new TwinnyError("Invalid native bridge frame size", "CODEX_PROTOCOL_READ_ERROR");
      }
    }
    if (buffer.length > 0 && this.responseTicketKey) {
      throw new TwinnyError("Incomplete native bridge frame", "CODEX_PROTOCOL_READ_ERROR");
    }
    if (buffer.trim().length > 0) {
      this.dispatchLine(buffer);
    }
    if (!this.closed) {
      this.closed = true;
      this.resolveClosed();
      this.failAllPending(new TwinnyError("Codex protocol stream ended", "CODEX_PROTOCOL_CLOSED"));
      this.emit("close");
    }
  }

  private dispatchLine(line: string): void {
    try {
      this.handleLine(line);
    } catch (error) {
      if (error instanceof TwinnyError && error.code === "CODEX_PROTOCOL_READ_ERROR") throw error;
      throw new TwinnyError("Codex protocol message handler failed", "CODEX_PROTOCOL_CALLBACK_ERROR", error);
    }
  }

  private handleLine(line: string): void {
    if (this.closed && !this.bridgeControl) {
      return;
    }

    const trimmed = line.trim();
    if (trimmed.length === 0) {
      return;
    }

    let parsed: unknown;
    try {
      parsed = JSON.parse(trimmed);
    } catch (error) {
      if (this.closed) return;
      if (this.responseTicketKey) throw new TwinnyError("Invalid native bridge JSON", "CODEX_PROTOCOL_READ_ERROR");
      this.emit(
        "error",
        new TwinnyError(`Invalid Codex protocol JSON line: ${toErrorMessage(error)}`, "CODEX_PROTOCOL_PARSE_ERROR")
      );
      return;
    }

    if (!isRecord(parsed)) {
      if (this.closed) return;
      this.emit("error", new TwinnyError("Codex protocol message is not an object", "CODEX_PROTOCOL_PARSE_ERROR"));
      return;
    }

    if (this.closed) {
      if (this.bridgeControl && parsed.method === this.bridgeControl.method &&
          isRecord(parsed.params) && parsed.params.type === "cleanup") {
        this.bridgeControl.onEvent(parsed.params);
      }
      return;
    }

    if (this.responseTicketKey && Object.hasOwn(parsed, this.responseTicketKey)) {
      const ticket = parsed[this.responseTicketKey];
      delete parsed[this.responseTicketKey];
      if ((typeof parsed.id !== "string" && typeof parsed.id !== "number") || !this.writable.acceptResponseTicket?.(parsed.id, ticket)) return;
    }

    if (this.bridgeControl && parsed.method === this.bridgeControl.method && isRecord(parsed.params)
        && parsed.params.type === "upstream/notification" && isRecord(parsed.params.message)) {
      const original = parsed.params.message;
      this.bridgeNotificationEvents.set(original, parsed.params.event);
      parsed = original;
    }
    const message = parsed as unknown as CodexIncomingMessage;
    if (this.bridgeControl && isNotificationMessage(message) && message.method === this.bridgeControl.method) {
      const frame = message.params;
      if (isRecord(frame) && typeof frame.type === "string" && typeof frame.requestId === "string"
          && this.pending.get(frame.requestId)?.controlResponse === frame.type) {
        this.takePending(frame.requestId)?.resolve(frame);
      } else this.bridgeControl.onEvent(frame);
      return;
    }
    if (isResponseMessage(message)) {
      this.handleResponse(message);
      return;
    }

    this.emit("message", message);

    if (isRequestMessage(message)) {
      this.emit("serverRequest", message);
      return;
    }

    if (isNotificationMessage(message)) {
      this.emit("notification", message);
      return;
    }

    this.emit("error", new TwinnyError("Unknown Codex protocol message shape", "CODEX_PROTOCOL_PARSE_ERROR"));
  }

  private handleResponse(message: CodexResponseMessage): void {
    const candidate = this.pending.get(message.id);
    if (candidate?.controlResponse) return;
    const pending = this.takePending(message.id);
    if (!pending) {
      this.emit("message", message);
      if (this.wasIssuedRequestId(message.id)) {
        this.log.warn(
          { requestId: message.id, responseHasError: message.error !== undefined },
          "discarded late Codex response for a request that is no longer pending"
        );
        return;
      }
      this.emit(
        "error",
        new TwinnyError(`Received response for unknown Codex request id ${String(message.id)}`, "CODEX_UNKNOWN_RESPONSE")
      );
      return;
    }

    if (message.error) {
      pending.reject(new TwinnyError(message.error.message, "CODEX_REQUEST_FAILED", message.error));
    } else {
      pending.resolve(message.result);
    }
    this.emit("message", message);
    this.emit("response", message);
  }

  private wasIssuedRequestId(id: CodexRequestId): boolean {
    if (typeof id !== "string") {
      return false;
    }
    const prefix = `${this.requestIdPrefix}-`;
    if (!id.startsWith(prefix)) {
      return false;
    }
    const ordinalText = id.slice(prefix.length);
    if (!/^[1-9]\d*$/.test(ordinalText)) {
      return false;
    }
    const ordinal = Number(ordinalText);
    return Number.isSafeInteger(ordinal) && ordinal < this.nextRequestId;
  }

  private writeJson(message: unknown, shouldWrite?: () => boolean, requestId?: CodexRequestId): void {
    if (this.closed) {
      throw new TwinnyError("Codex protocol connection is closed", "CODEX_PROTOCOL_CLOSED");
    }
    let json: string;
    try {
      json = JSON.stringify(message);
    } catch (error) {
      throw new TwinnyError("Codex protocol message serialization failed", "CODEX_PROTOCOL_SERIALIZATION_ERROR", error);
    }
    if (shouldWrite && !shouldWrite()) return;
    const done = (error?: Error | null) => { if (error) this.failWritable(error); };
    if (this.writable.writeBridgeMessage) this.writable.writeBridgeMessage(json, requestId, done);
    else this.writable.write(`${json}\n`, "utf8", done);
  }

  private failWritable(cause: unknown): void {
    if (this.closed) return;
    this.closed = true;
    this.resolveClosed();
    const error = new TwinnyError("Codex app-server stdin write failed", "CODEX_PIPE_WRITE_ERROR", cause);
    this.failAllPending(error);
    if (this.listenerCount("error") > 0) this.emit("error", error);
    this.emit("close");
  }

  private failAllPending(error: Error): void {
    for (const pending of this.pending.values()) {
      if (pending.timeout) {
        clearTimeout(pending.timeout);
      }
      pending.cleanupAbort?.();
      pending.reject(pending.controlResponse ? controlOutcomeUnknown(error) : error);
    }
    this.pending.clear();
    this.controlPending.clear();
  }
}

export function createInitializeParams(
  versionOrClientInfo: string | InitializeParams["clientInfo"] = TWINNY_VERSION
): InitializeParams {
  const clientInfo =
    typeof versionOrClientInfo === "string"
      ? {
          name: "twinny",
          title: "Twinny",
          version: versionOrClientInfo
        }
      : versionOrClientInfo;
  return {
    clientInfo,
    capabilities: {
      experimentalApi: true,
      optOutNotificationMethods: null
    }
  };
}

export function isResponseMessage(message: CodexIncomingMessage): message is CodexResponseMessage {
  return "id" in message && ("result" in message || "error" in message) && !("method" in message);
}

export function isRequestMessage(message: CodexIncomingMessage): message is CodexRequestMessage {
  return "id" in message && "method" in message && typeof message.method === "string";
}

export function isNotificationMessage(message: CodexIncomingMessage): message is CodexNotificationMessage {
  return !("id" in message) && "method" in message && typeof message.method === "string";
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}
