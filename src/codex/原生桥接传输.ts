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
  private readonly 待取消 = new Map<string | number, number>();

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
            const id = 消息.params.id;
            const ticket = (typeof id === "string" || typeof id === "number") ? this.票据.get(id) : undefined;
            if (typeof id === "string" || typeof id === "number") {
              const 数量 = this.待取消.get(id) ?? 0;
              if (数量 <= 1) this.待取消.delete(id);
              else this.待取消.set(id, 数量 - 1);
            }
            if (ticket === undefined) return 完成();
            this.票据.delete(id as string | number);
            return this.写入({ type: "cancelRequest", ticket }, 完成);
          }
          if (typeof 消息.method === "string" && (typeof 消息.id === "string" || typeof 消息.id === "number")) {
            if (this.票据.has(消息.id)) return 完成(new Error("duplicate client request id"));
            if (!Number.isSafeInteger(this.下个票据)) return 完成(new Error("request ticket exhausted"));
            const ticket = this.下个票据++;
            this.票据.set(消息.id, ticket);
            return this.写入({ type: "sendCancelable", ticket, message: 消息 }, 完成);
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
    Object.assign(this.协议输出, { cancelRequest: (id: string | number) => {
      this.待取消.set(id, (this.待取消.get(id) ?? 0) + 1);
      this.协议输出.write(JSON.stringify({ method: this.取消方法, params: { id } }));
    }, enableResponseTickets: () => { this.检查分发票据 = true; return this.响应票据键; },
    acceptResponseTicket: (id: string | number, ticket: unknown) => {
      if (typeof ticket !== "number" || this.待取消.has(id) || this.票据.get(id) !== ticket) return false;
      this.票据.delete(id);
      return true;
    } });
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
    this.协议输入.once("end", () => { this.票据.clear(); this.待取消.clear(); });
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
          if (this.待取消.has(事件.message.id) || this.票据.get(事件.message.id) !== 事件.ticket) continue;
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
    this.待取消.clear();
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
