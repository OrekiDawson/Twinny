import { PassThrough, Writable, type Readable } from "node:stream";
import { randomUUID } from "node:crypto";

const 消息上限 = 8 * 1024 * 1024;

/** 将桥接信封还原为现有协议流；生命周期状态由 Rust 控制器处理。 */
export class 原生桥接传输 {
  readonly 协议输入 = new PassThrough();
  readonly 协议输出: Writable;
  readonly 控制方法 = `$/twinny-bridge/${randomUUID()}`;
  private 缓冲 = Buffer.alloc(0);
  private 结束 = false;
  private 上游已结束 = false;
  private 等待排空 = false;
  private readonly 取消方法 = `$/twinny-cancel/${randomUUID()}`;
  private readonly 响应票据键 = `__twinny_ticket_${randomUUID()}`;
  private 检查分发票据 = false;
  private readonly 票据 = new Map<string | number, number>();
  private 下个票据 = 1;
  private readonly 排队请求 = new Map<string | number, Array<{ 已取消: boolean }>>();

  constructor(
    private readonly 上游输出: Readable,
    private readonly 上游输入: Writable
  ) {
    this.协议输出 = new Writable({
      write: (块: Buffer, _编码, 完成) => {
        try {
          const 消息: unknown = JSON.parse(块.toString("utf8"));
          if (!是对象(消息)) throw new Error("invalid protocol message");
          if (消息.method === this.取消方法 && 是对象(消息.params)) {
            return this.写入({ type: "cancelRequest", ticket: 消息.params.ticket }, 完成);
          }
          if (typeof 消息.method === "string" && (typeof 消息.id === "string" || typeof 消息.id === "number")) {
            const 队列 = this.排队请求.get(消息.id);
            const 记录 = 队列?.shift();
            if (队列?.length === 0) this.排队请求.delete(消息.id);
            if (记录?.已取消) return 完成();
            if (this.票据.has(消息.id)) return 完成(new Error("duplicate client request id"));
            if (!Number.isSafeInteger(this.下个票据)) return 完成(new Error("request ticket exhausted"));
            const ticket = this.下个票据++;
            this.票据.set(消息.id, ticket);
            return this.写入({ type: "sendCancelable", ticket, message: 消息 }, 完成);
          }
          // Existing TS server-request handlers use symbolic error codes; JSON-RPC
          // requires an integer on the wire. Keep the original code in data.
          if (typeof 消息.method !== "string" && 是对象(消息.error) && typeof 消息.error.code === "string") {
            消息.error = { ...消息.error, code: -32603,
              data: { twinnyCode: 消息.error.code, originalData: 消息.error.data } };
          }
          this.写入({ type: "send", message: 消息 }, 完成);
        } catch {
          完成(new Error("invalid protocol message"));
        }
      },
      final: (完成) => {
        this.写入({ type: "close" }, (错误) => {
          this.上游输入.end();
          完成(错误);
        });
      }
    });
    // Register before Writable queues the chunk: cancellation can then suppress
    // a request that has not reached _write, without affecting a reused ID.
    const 原写入 = this.协议输出.write.bind(this.协议输出);
    this.协议输出.write = ((块: string | Uint8Array, 编码或回调?: BufferEncoding | ((error?: Error | null) => void), 回调?: (error?: Error | null) => void) => {
      if (this.协议输出.destroyed || this.协议输出.writableEnded) {
        return typeof 编码或回调 === "string" ? 原写入(块, 编码或回调, 回调) : 原写入(块, 编码或回调);
      }
      const 大小 = typeof 块 === "string" ? Buffer.byteLength(块, typeof 编码或回调 === "string" ? 编码或回调 : "utf8") : 块.byteLength;
      if (大小 > 消息上限 || this.协议输出.writableLength + 大小 > 消息上限) {
        const callback = typeof 编码或回调 === "function" ? 编码或回调 : 回调;
        this.失败();
        if (!this.协议输出.destroyed) this.协议输出.destroy(new Error("bridge output backlog exceeded"));
        if (callback) queueMicrotask(() => callback(new Error("bridge output backlog exceeded")));
        return false;
      }
      try {
        const 消息: unknown = JSON.parse(typeof 块 === "string" ? 块 : Buffer.from(块).toString("utf8"));
        if (是对象(消息) && typeof 消息.method === "string" && 消息.method !== this.取消方法 && (typeof 消息.id === "string" || typeof 消息.id === "number")) {
          const 队列 = this.排队请求.get(消息.id) ?? [];
          队列.push({ 已取消: false });
          this.排队请求.set(消息.id, 队列);
        }
      } catch { /* _write reports invalid JSON */ }
      return typeof 编码或回调 === "string" ? 原写入(块, 编码或回调, 回调) : 原写入(块, 编码或回调);
    }) as Writable["write"];
    Object.assign(this.协议输出, { cancelRequest: (id: string | number) => {
      const ticket = this.票据.get(id);
      if (ticket !== undefined) {
        this.票据.delete(id);
        this.协议输出.write(JSON.stringify({ method: this.取消方法, params: { ticket } }));
        return;
      }
      const 记录 = this.排队请求.get(id)?.find((项) => !项.已取消);
      if (记录) 记录.已取消 = true;
    }, enableResponseTickets: () => { this.检查分发票据 = true; return this.响应票据键; },
    releaseResponseTickets: () => { this.票据.clear(); },
    acceptResponseTicket: (id: string | number, ticket: unknown) => {
      if (typeof ticket !== "number" || this.票据.get(id) !== ticket) return false;
      this.票据.delete(id);
      return true;
    } });
    this.协议输出.once("close", () => this.排队请求.clear());
    上游输出.on("data", (块: Buffer) => {
      if (this.结束) return;
      this.缓冲 = Buffer.concat([this.缓冲, 块]);
      this.消费();
    });
    上游输出.on("end", () => {
      this.上游已结束 = true;
      this.消费();
    });
    上游输出.on("error", () => this.失败());
    上游输入.on("error", () => this.失败());
    this.协议输入.once("end", () => { if (!this.检查分发票据) { this.票据.clear(); this.排队请求.clear(); } });
    this.协议输入.on("drain", () => {
      this.等待排空 = false;
      this.消费();
      if (!this.等待排空 && !this.结束) this.上游输出.resume();
    });
  }

  发送控制(命令: Record<string, unknown>): Promise<void> {
    return new Promise((完成, 拒绝) => this.写入(命令, (错误) => 错误 ? 拒绝(错误) : 完成()));
  }

  private 写入(消息: Record<string, unknown>, 完成: (错误?: Error | null) => void): void {
    if (this.结束 || this.上游输入.destroyed || this.上游输入.writableEnded) return 完成(new Error("bridge closed"));
    let 行: string;
    try { 行 = `${JSON.stringify(消息)}\n`; } catch { return 完成(new Error("invalid bridge message")); }
    const 大小 = Buffer.byteLength(行);
    if (大小 > 消息上限 || this.上游输入.writableLength + 大小 > 消息上限) return 完成(new Error("bridge input backlog exceeded"));
    this.上游输入.write(行, 完成);
  }

  private 消费(): void {
    while (!this.等待排空 && !this.结束) {
      const 末尾 = this.缓冲.indexOf(10);
      if (末尾 < 0) {
        if (this.缓冲.length > 消息上限 || (this.上游已结束 && this.缓冲.length !== 0)) this.失败();
        else if (this.上游已结束) {
          this.结束 = true;
          this.协议输入.end();
        }
        return;
      }
      if (末尾 + 1 > 消息上限) return this.失败();
      const 行 = this.缓冲.subarray(0, 末尾);
      this.缓冲 = this.缓冲.subarray(末尾 + 1);
      try {
        const 事件: unknown = JSON.parse(行.toString("utf8"));
        if (!是对象(事件) || typeof 事件.type !== "string") return this.失败();
        if (事件.type === "upstream" && !是对象(事件.message)) return this.失败();
        if (事件.type === "upstream" && 是对象(事件.message) && typeof 事件.message.method !== "string"
            && (typeof 事件.message.id === "string" || typeof 事件.message.id === "number")
            && typeof 事件.ticket === "number") {
          if (this.票据.get(事件.message.id) !== 事件.ticket) continue;
          if (this.检查分发票据) 事件.message[this.响应票据键] = 事件.ticket;
          else this.票据.delete(事件.message.id);
        }
        const 消息 = 事件.type === "upstream"
          ? 事件.message
          : { method: this.控制方法, params: 事件 };
        if (!this.协议输入.write(`${JSON.stringify(消息)}\n`)) {
          this.等待排空 = true;
          this.上游输出.pause();
        }
      } catch {
        return this.失败();
      }
    }
  }

  private 失败(): void {
    if (this.结束) return;
    this.结束 = true;
    this.票据.clear();
    this.排队请求.clear();
    const 错误 = new Error("invalid or unavailable bridge stream");
    this.协议输入.destroy(错误);
    this.协议输出.destroy(错误);
    this.上游输出.destroy();
    this.上游输入.destroy();
  }
}

function 是对象(值: unknown): 值 is Record<string, unknown> {
  return typeof 值 === "object" && 值 !== null && !Array.isArray(值);
}
