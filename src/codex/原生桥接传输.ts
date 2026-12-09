import { execFile } from "node:child_process";
import { Writable, type Readable } from "node:stream";
import { randomUUID } from "node:crypto";
import { TwinnyError } from "../errors.js";
import type { CodexRequestId } from "./protocol.js";

const 消息上限 = 8 * 1024 * 1024;
const 命令等待上限 = 64;
const 命令输入上限 = 64 * 1024;

type 命令等待响应 = {
  结束: ReturnType<typeof setTimeout>;
  完成: (结果: Kody执行结果) => void;
  拒绝: (错误: Error) => void;
};

export type Kody执行结果 = Record<string, unknown>;

class 桥接写入前拒绝 extends Error {}

type 待写入 = {
  内容: string;
  编号?: CodexRequestId;
  已取消?: boolean;
  原样: boolean;
};

type 写入回调 = (错误?: Error | null) => void;

/** 转发请求和取消票据，读取 Rust 已封装的客户端协议流。 */
export class 原生桥接传输 {
  readonly 协议输入: Readable;
  readonly 协议输出: Writable;
  readonly 控制方法: string;
  private 结束 = false;
  private readonly 响应票据键: string;
  private readonly 票据 = new Map<string | number, number>();
  private 下个票据 = 1;
  private readonly 排队请求 = new Map<CodexRequestId, 待写入[]>();
  private 待写字节 = 0;

  constructor(
    private readonly 上游输出: Readable,
    private readonly 上游输入: Writable,
    客户端协议 = randomUUID().replaceAll("-", "")
  ) {
    this.协议输入 = 上游输出;
    this.控制方法 = `$/twinny-bridge/${客户端协议}`;
    this.响应票据键 = `__twinny_ticket_${客户端协议}`;
    this.协议输出 = new Writable({
      objectMode: true,
      write: (项: 待写入, _编码, 完成) => {
        const 编号 = 项.编号;
        if (编号 === undefined) {
          return this.写入行(项.原样 ? 项.内容 : `{"type":"send","message":${项.内容}}\n`, 完成);
        }
        const 队列 = this.排队请求.get(编号);
        队列?.shift();
        if (队列?.length === 0) this.排队请求.delete(编号);
        if (项.已取消) return 完成();
        if (this.票据.has(编号)) return 完成(new Error("duplicate client request id"));
        if (!Number.isSafeInteger(this.下个票据)) return 完成(new Error("request ticket exhausted"));
        const ticket = this.下个票据++;
        this.票据.set(编号, ticket);
        this.写入行(`{"type":"sendCancelable","ticket":${ticket},"message":${项.内容}}\n`, 完成);
      },
      final: (完成) => {
        this.写入({ type: "close" }, (错误) => {
          this.上游输入.end();
          完成(错误);
        });
      }
    });
    Object.assign(this.协议输出, {
      writeBridgeMessage: (内容: string, 编号: CodexRequestId | undefined, 回调: 写入回调) =>
        this.安排写入({ 内容, 编号, 原样: false }, 回调),
      cancelRequest: (编号: CodexRequestId) => {
        const ticket = this.票据.get(编号);
        if (ticket !== undefined) {
          this.票据.delete(编号);
          this.安排写入({ 内容: `{"type":"cancelRequest","ticket":${ticket}}\n`, 原样: true });
          return;
        }
        const 记录 = this.排队请求.get(编号)?.find((项) => !项.已取消);
        if (记录) 记录.已取消 = true;
      },
      enableResponseTickets: () => this.响应票据键,
      releaseResponseTickets: () => this.票据.clear(),
      acceptResponseTicket: (编号: CodexRequestId, ticket: unknown) => {
        if (typeof ticket !== "number" || this.票据.get(编号) !== ticket) return false;
        this.票据.delete(编号);
        return true;
      }
    });
    this.协议输出.once("close", () => this.排队请求.clear());
    上游输出.on("error", () => this.失败());
    上游输入.on("error", () => this.失败());
  }

  private 安排写入(项: 待写入, 回调?: 写入回调): void {
    if (this.结束 || this.协议输出.destroyed || this.协议输出.writableEnded) {
      回调?.(new 桥接写入前拒绝("bridge closed"));
      return;
    }
    const 大小 = Buffer.byteLength(项.内容) + (项.原样 ? 0 : 1);
    if (this.待写字节 + 大小 > 消息上限) {
      this.失败();
      回调?.(new 桥接写入前拒绝("bridge output backlog exceeded"));
      return;
    }
    if (项.编号 !== undefined) {
      const 队列 = this.排队请求.get(项.编号) ?? [];
      队列.push(项);
      this.排队请求.set(项.编号, 队列);
    }
    this.待写字节 += 大小;
    this.协议输出.write(项, (错误) => {
      this.待写字节 -= 大小;
      回调?.(错误);
    });
  }

  发送控制(命令: Record<string, unknown>): Promise<void> {
    return new Promise((完成, 拒绝) => this.写入(命令, (错误) => 错误 ? 拒绝(错误) : 完成()));
  }

  private 写入(消息: Record<string, unknown>, 完成: 写入回调): void {
    let 行: string;
    try { 行 = `${JSON.stringify(消息)}\n`; } catch { return 完成(new 桥接写入前拒绝("invalid bridge message")); }
    this.写入行(行, 完成);
  }

  private 写入行(行: string, 完成: 写入回调): void {
    if (this.结束 || this.上游输入.destroyed || this.上游输入.writableEnded) return 完成(new 桥接写入前拒绝("bridge closed"));
    const 大小 = Buffer.byteLength(行);
    if (大小 > 消息上限 || this.上游输入.writableLength + 大小 > 消息上限) return 完成(new 桥接写入前拒绝("bridge input backlog exceeded"));
    this.上游输入.write(行, 完成);
  }

  private 失败(): void {
    if (this.结束) return;
    this.结束 = true;
    this.票据.clear();
    this.排队请求.clear();
    const 错误 = new Error("invalid or unavailable bridge stream");
    this.上游输出.destroy(错误);
    this.协议输出.destroy(错误);
    this.上游输入.destroy();
  }
}

/** 只负责 Kody 请求编号、Promise 和事件关联；命令语义由 Rust Core 决定。 */
export class 原生命令调用 {
  private readonly 等待中 = new Map<string, 命令等待响应>();

  constructor(private readonly 传输: 原生桥接传输) {}

  执行(
    输入: string,
    工作树: string,
    超时: number,
    调用者: "host" | "guest",
    写入启动预算 = 30_000,
    会话键?: string
  ): Promise<Kody执行结果> {
    if (!输入 || Buffer.byteLength(输入) > 命令输入上限 || !工作树 ||
        !Number.isSafeInteger(超时) || 超时 < 1_000 || 超时 > 120_000 ||
        (调用者 !== "host" && 调用者 !== "guest") ||
        !Number.isSafeInteger(写入启动预算) || 写入启动预算 < 0 || 写入启动预算 > 30_000) {
      return Promise.reject(new TwinnyError("Kody command input is unavailable", "COMMAND_INVALID_ARGUMENT"));
    }
    if (this.等待中.size >= 命令等待上限) {
      return Promise.reject(new TwinnyError("Too many pending command requests", "COMMAND_BUSY"));
    }
    const 请求编号 = randomUUID();
    const 当前时间 = Date.now();
    const 截止时间 = 当前时间 + 超时;
    return new Promise((完成, 拒绝) => {
      // Rust 保留原始截止时间，额外等待桥接传回执行结果。
      const 结束 = setTimeout(() => {
        this.等待中.delete(请求编号);
        拒绝(new TwinnyError("Kody command outcome is unknown", "COMMAND_OUTCOME_UNKNOWN"));
      }, 超时 + 2_000);
      this.等待中.set(请求编号, { 结束, 完成, 拒绝 });
      void this.传输.发送控制({
        type: "command/execute",
        requestId: 请求编号,
        input: 输入,
        cwd: 工作树,
        actorProfile: 调用者,
        conversationKey: 会话键,
        deadlineEpochMs: 截止时间,
        reviewStartDeadlineEpochMs: 当前时间 + Math.min(写入启动预算, 超时)
      }).catch((错误) => {
        const 未派发 = 错误 instanceof 桥接写入前拒绝;
        this.结束(请求编号, 未派发
          ? new TwinnyError("Kody command bridge is unavailable", "COMMAND_UNAVAILABLE", 错误)
          : new TwinnyError("Kody command outcome is unknown", "COMMAND_OUTCOME_UNKNOWN", 错误));
      });
    });
  }

  关停排队(): Promise<void> {
    return this.传输.发送控制({ type: "command/drain" });
  }

  处理事件(事件: unknown): boolean {
    if (!是对象(事件) || 事件.type !== "command/executeResponse" || typeof 事件.requestId !== "string") return false;
    if (!this.等待中.has(事件.requestId)) return true;
    if (!("error" in 事件) && 是对象(事件.result) && typeof 事件.result.display === "string" && 事件.result.display.trim()) {
      this.结束(事件.requestId, 事件.result);
      return true;
    }
    if ("result" in 事件 || !是对象(事件.error) || typeof 事件.error.code !== "string" || typeof 事件.error.message !== "string") {
      this.结束(事件.requestId, new TwinnyError("Kody command outcome is unknown", "COMMAND_OUTCOME_UNKNOWN"));
      return true;
    }
    this.结束(事件.requestId, new TwinnyError(事件.error.message, 事件.error.code, 事件.error));
    return true;
  }

  关闭(): void {
    for (const 请求 of [...this.等待中.values()]) {
      clearTimeout(请求.结束);
      请求.拒绝(new TwinnyError("Kody command outcome is unknown", "COMMAND_OUTCOME_UNKNOWN"));
    }
    this.等待中.clear();
  }

  private 结束(请求编号: string, 结果: Kody执行结果 | Error): void {
    const 等待 = this.等待中.get(请求编号);
    if (!等待) return;
    this.等待中.delete(请求编号);
    clearTimeout(等待.结束);
    if (结果 instanceof Error) 等待.拒绝(结果);
    else 等待.完成(结果);
  }
}

function 是对象(值: unknown): 值 is Record<string, unknown> {
  return typeof 值 === "object" && 值 !== null && !Array.isArray(值);
}

const MAX_WORKSPACE_FILE_BYTES = 30 * 1024 * 1024;

export function readWorkspaceFile(binary: string, workspace: string, relative: string): Promise<Buffer> {
  return readRestrictedFile(binary, "--read-workspace-file", workspace, relative);
}

export function readGeneratedImage(binary: string, codexHome: string, relative: string): Promise<Buffer> {
  return readRestrictedFile(binary, "--read-generated-image", codexHome, relative);
}

function readRestrictedFile(binary: string, mode: string, workspace: string, relative: string): Promise<Buffer> {
  return new Promise((resolve, reject) => {
    execFile(binary, [mode, workspace, relative], {
      encoding: "buffer",
      maxBuffer: MAX_WORKSPACE_FILE_BYTES,
      timeout: 30_000,
      windowsHide: true
    }, (error, stdout) => {
      if (error) return reject(new Error("受限文件读取失败或原生桥不可用"));
      resolve(stdout);
    });
  });
}
