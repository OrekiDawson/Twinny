import { randomUUID } from "node:crypto";
import { TwinnyError } from "../errors.js";
import type { 原生桥接传输 } from "./原生桥接传输.js";

type 等待响应 = {
  结束: ReturnType<typeof setTimeout>;
  完成: (结果: Kody命令解析结果) => void;
  拒绝: (错误: Error) => void;
};

export interface Kody命令解析结果 {
  namespace: "kody";
  command: Record<string, unknown> & { action: string };
}

const 等待上限 = 64;
const 输入上限 = 64 * 1024;

/** 只负责请求编号、Promise 和事件关联；命令语义由 Rust Core 决定。 */
export class 原生命令调用 {
  private readonly 等待中 = new Map<string, 等待响应>();

  constructor(private readonly 传输: 原生桥接传输) {}

  解析(输入: string, 超时 = 5_000): Promise<Kody命令解析结果> {
    if (!输入 || Buffer.byteLength(输入) > 输入上限 || !Number.isSafeInteger(超时) || 超时 <= 0 || 超时 > 30_000) {
      return Promise.reject(new TwinnyError("Kody command input is unavailable", "COMMAND_INVALID_ARGUMENT"));
    }
    if (this.等待中.size >= 等待上限) {
      return Promise.reject(new TwinnyError("Too many pending command requests", "COMMAND_BUSY"));
    }
    const requestId = randomUUID();
    return new Promise((完成, 拒绝) => {
      const 结束 = setTimeout(() => {
        this.等待中.delete(requestId);
        拒绝(new TwinnyError("Kody command parsing timed out", "COMMAND_TIMEOUT"));
      }, 超时);
      this.等待中.set(requestId, { 结束, 完成, 拒绝 });
      void this.传输.发送控制({ type: "command/parse", requestId, input: 输入 }).catch((错误) => {
        this.结束(requestId, new TwinnyError("Kody command bridge is unavailable", "COMMAND_UNAVAILABLE", 错误));
      });
    });
  }

  处理事件(事件: unknown): boolean {
    if (!是对象(事件) || 事件.type !== "command/parseResponse" || typeof 事件.requestId !== "string") return false;
    const 等待 = this.等待中.get(事件.requestId);
    if (!等待) return true;
    if (是对象(事件.result) && 是对象(事件.result.command)) {
      const 命令 = 事件.result.command;
      if (命令.namespace === "kody" && 是对象(命令.command) && typeof 命令.command.action === "string") {
        this.结束(事件.requestId, {
          namespace: "kody",
          command: 命令.command as Record<string, unknown> & { action: string }
        });
        return true;
      }
    }
    const 代码 = 是对象(事件.error) && typeof 事件.error.code === "string"
      ? 事件.error.code
      : "COMMAND_PROTOCOL_INVALID";
    const 文案 = 是对象(事件.error) && typeof 事件.error.message === "string"
      ? 事件.error.message
      : "Rust returned an invalid command response";
    this.结束(事件.requestId, new TwinnyError(文案, 代码, 事件.error));
    return true;
  }

  关闭(): void {
    for (const 请求 of [...this.等待中.values()]) {
      clearTimeout(请求.结束);
      请求.拒绝(new TwinnyError("Kody command bridge closed", "COMMAND_UNAVAILABLE"));
    }
    this.等待中.clear();
  }

  private 结束(requestId: string, 结果: Kody命令解析结果 | Error): void {
    const 等待 = this.等待中.get(requestId);
    if (!等待) return;
    this.等待中.delete(requestId);
    clearTimeout(等待.结束);
    if (结果 instanceof Error) 等待.拒绝(结果);
    else 等待.完成(结果);
  }
}

function 是对象(值: unknown): 值 is Record<string, unknown> {
  return typeof 值 === "object" && 值 !== null && !Array.isArray(值);
}
