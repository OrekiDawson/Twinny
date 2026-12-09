import { execFile, execFileSync, spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { CodexProtocolClient } from "./protocol.js";
import { 原生桥接传输 } from "./原生桥接传输.js";

const bridge = process.env.TWINNY_TEST_BRIDGE;
type Frame = Record<string, unknown>;

function 进程已退出(child: ReturnType<typeof spawn>): boolean {
  return child.exitCode !== null || child.signalCode !== null;
}

async function 等待进程退出(child: ReturnType<typeof spawn>, 毫秒: number): Promise<boolean> {
  if (进程已退出(child)) return true;
  return new Promise((resolve) => {
    const 退出超时 = setTimeout(() => {
      child.off("exit", 处理退出);
      resolve(false);
    }, 毫秒);
    const 处理退出 = () => {
      clearTimeout(退出超时);
      resolve(true);
    };
    child.once("exit", 处理退出);
  });
}

function 终止Windows进程树(pid: number): Promise<void> {
  return new Promise((resolve, reject) => {
    execFile(
      "taskkill",
      ["/pid", String(pid), "/t", "/f"],
      { timeout: 5_000, killSignal: "SIGKILL", windowsHide: true },
      (执行错误) => {
        if (执行错误) {
          reject(new Error(`taskkill 未能终止完整进程树：${执行错误.message}`, { cause: 执行错误 }));
          return;
        }
        resolve();
      }
    );
  });
}

async function 终止进程树(child: ReturnType<typeof spawn>): Promise<void> {
  if (!child.pid) throw new Error("原生恢复桥接缺少可终止的进程标识");
  if (process.platform === "win32") {
    await 终止Windows进程树(child.pid);
    return;
  }
  if (!child.kill("SIGKILL") && !进程已退出(child)) {
    throw new Error("原生恢复桥接根进程强杀请求失败");
  }
}

async function 清理临时目录(临时目录路径: string): Promise<void> {
  const 可重试代码 = new Set(["EBUSY", "EPERM", "EACCES", "ENOTEMPTY"]);
  for (let 尝试 = 0; 尝试 < 20; 尝试 += 1) {
    try {
      rmSync(临时目录路径, { recursive: true, force: true });
      return;
    } catch (清理错误) {
      const 代码 = typeof 清理错误 === "object" && 清理错误 !== null && "code" in 清理错误
        ? String(清理错误.code)
        : "";
      if (!可重试代码.has(代码) || 尝试 === 19) throw 清理错误;
      await new Promise((resolve) => setTimeout(resolve, Math.min(25 + 尝试 * 10, 100)));
    }
  }
}

describe.skipIf(!bridge)("recovery over the TS transport and Rust bridge", () => {
  it("stops a pending resume and isolates its late response", async () => {
    const dir = mkdtempSync(join(tmpdir(), "twinny-recovery-e2e-"));
    const source = fileURLToPath(new URL("../../crates/twinny-core/tests/fixtures/goal_recovery_fixture.rs", import.meta.url));
    const exe = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
    execFileSync("rustc", [source, "-o", exe]);
    const 客户端协议 = "c1".repeat(16);
    const child = spawn(bridge!, ["--codex", exe, "--cwd", dir, "--codex-home", dir, "--client-protocol", 客户端协议], { stdio: ["pipe", "pipe", "pipe"] });
    let stderr = "";
    child.stderr.on("data", (part) => { stderr += String(part); });
    const transport = new 原生桥接传输(child.stdout, child.stdin, 客户端协议);
    const frames: Frame[] = [];
    let wake = () => {};
    const record = (frame: Frame) => { frames.push(frame); wake(); };
    const protocol = new CodexProtocolClient(transport.协议输入, transport.协议输出, {
      bridgeControl: { method: transport.控制方法, onEvent: (event) => record(event as Frame) }
    });
    protocol.on("notification", (message) => record({ type: "notification", ...message }));
    protocol.on("serverRequest", (message) => {
      record({ type: "approval", ...message });
      protocol.respond(message.id, { decision: "accept" });
    });
    const wait = async (match: (frame: Frame) => boolean) => {
      for (;;) {
        const found = frames.find(match);
        if (found) return found;
        await new Promise<void>((resolve, reject) => {
          const timeout = setTimeout(() => reject(new Error(`timed out: ${JSON.stringify(frames)} stderr=${stderr}`)), 10000);
          wake = () => { clearTimeout(timeout); resolve(); };
        });
      }
    };
    protocol.start();
    let 业务错误: unknown;
    let 业务失败 = false;
    try {
      await protocol.initialize({ clientInfo: { name: "test", title: null, version: "1" }, capabilities: { experimentalApi: true } });
      await transport.发送控制({
        type: "goal/resume", operationId: "op", threadId: "t", resumeParams: {},
        model: "m", modelProvider: "p", reasoningEffort: null,
        requestTimeoutMs: 10000, completionTimeoutMs: 0
      });
      expect(await wait((frame) => frame.operationId === "op" && (frame.type === "goal/started" || frame.type === "goal/rejected"))).toMatchObject({ type: "goal/started" });
      await wait((frame) => frame.method === "test/pending");
      await wait((frame) => frame.method === "test/approval-received");
      expect(frames.find((frame) => frame.type === "approval")?.id).toBe("approval-original");
      const raw = frames.findIndex((frame) => frame.method === "turn/started");
      const derived = frames.findIndex((frame) => frame.type === "goal/event" && (frame.event as Frame)?.type === "turnStarted");
      expect(raw).toBeGreaterThanOrEqual(0);
      expect(derived).toBeGreaterThan(raw);
      await transport.发送控制({ type: "goal/stop", operationId: "op", threadId: "t" });
      expect(await wait((frame) => frame.type === "goal/stopped" && frame.operationId === "op")).toMatchObject({ tracked: true });
      const count = frames.filter((frame) => frame.type === "goal/event" && frame.operationId === "op").length;
      protocol.notify("test/release", { threadId: "other" });
      await wait((frame) => frame.method === "test/released");
      expect(frames.filter((frame) => frame.type === "goal/event" && frame.operationId === "op")).toHaveLength(count);
      expect(await protocol.request("test/ping", { threadId: "independent" })).toEqual({ ok: true });
    } catch (执行错误) {
      业务错误 = 执行错误;
      业务失败 = true;
      throw 执行错误;
    } finally {
      try {
        protocol.close();
        let 进程树竞态错误: unknown;
        if (!(await 等待进程退出(child, 5_000))) {
          try {
            await 终止进程树(child);
          } catch (终止错误) {
            if (!进程已退出(child)) throw 终止错误;
            进程树竞态错误 = 终止错误;
          }
          if (!(await 等待进程退出(child, 5_000))) {
            throw new Error("原生恢复桥接进程未在清理期限内退出");
          }
        }
        try {
          await 清理临时目录(dir);
        } catch (清理错误) {
          if (进程树竞态错误 !== undefined) {
            throw new AggregateError([进程树竞态错误, 清理错误], "进程树终止竞态且临时目录未释放");
          }
          throw 清理错误;
        }
      } catch (清理错误) {
        if (业务失败) {
          throw new AggregateError([业务错误, 清理错误], "原生恢复测试与清理均失败");
        }
        throw 清理错误;
      }
    }
  }, 45000);
});
