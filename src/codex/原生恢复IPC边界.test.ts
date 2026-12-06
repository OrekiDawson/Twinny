import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { CodexProtocolClient } from "./protocol.js";
import { 原生桥接传输 } from "./原生桥接传输.js";
import { 原生恢复IPC } from "./原生恢复IPC.js";

const bridge = process.env.TWINNY_TEST_BRIDGE;
describe.skipIf(!bridge)("恢复 IPC 薄客户端真实桥接边界", () => {
  for (const 模式 of ["complete", "stop", "lease"] as const) {
    it(模式, async () => {
      const dir = mkdtempSync(join(tmpdir(), "twinny-recovery-client-"));
      const exe = join(dir, process.platform === "win32" ? "fixture.exe" : "fixture");
      execFileSync("rustc", [join(process.cwd(), "crates/twinny-core/tests/fixtures/recovery_ipc_client.rs"), "-o", exe]);
      const child = spawn(bridge!, ["--codex", exe, "--cwd", dir], { stdio: ["pipe", "pipe", "pipe"] });
      let stderr = "";
      child.stderr.on("data", (part) => { stderr += String(part); });
      const transport = new 原生桥接传输(child.stdout, child.stdin);
      let recovery!: 原生恢复IPC;
      const protocol = new CodexProtocolClient(transport.协议输入, transport.协议输出, {
        bridgeControl: { method: transport.控制方法, onEvent: (event) => recovery.处理事件(event) }
      });
      recovery = new 原生恢复IPC(transport, protocol, "t");
      const notifications: string[] = [];
      let wake = () => {};
      protocol.on("notification", (message) => { notifications.push(message.method); wake(); });
      const wait = async (method: string) => {
        while (!notifications.includes(method)) {
          await new Promise<void>((resolve, reject) => {
            const timer = setTimeout(() => reject(new Error(`notification timed out: ${method}; ${stderr}`)), 10000);
            wake = () => { clearTimeout(timer); resolve(); };
          });
        }
      };
      protocol.start();
      try {
        await protocol.initialize({ clientInfo: { name: "test", title: null, version: "1" }, capabilities: { experimentalApi: true } });
        await recovery.开始(10000);
        const pending = recovery.请求("thread/goal/get", { threadId: "t" }, 10000);
        const pendingCheck = 模式 === "complete"
          ? expect(pending).resolves.toMatchObject({ goal: { status: "paused" } })
          : expect(pending).rejects.toMatchObject({ code: "GOAL_RECOVERY_LEASE_LOST" });
        await wait("test/pending");
        if (模式 === "complete") {
          protocol.notify("test/release");
          await pendingCheck;
          await recovery.开始激活();
          await expect(recovery.请求("thread/goal/set", { threadId: "t", status: "active" }, 10000)).resolves.toMatchObject({ goal: { status: "active" } });
          await recovery.就绪();
        } else {
          if (模式 === "stop") await expect(recovery.停止()).resolves.toBe(true);
          else await expect(recovery.失权()).resolves.toEqual({ tracked: true });
          await pendingCheck;
          protocol.notify("test/release");
          await wait("test/released");
        }
        recovery.关闭();
        protocol.close();
        const [code] = await once(child, "exit");
        expect(code, stderr).toBe(0);
      } finally {
        recovery.关闭();
        if (child.exitCode === null && child.signalCode === null) {
          const exit = once(child, "exit");
          child.kill();
          await exit;
        }
        rmSync(dir, { recursive: true, force: true });
      }
    }, 30000);
  }
});
