import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import type { CodexProtocolClient } from "./protocol.js";

interface HookMetadata {
  key: string;
  currentHash: string;
  command?: string;
  matcher?: string;
  source?: string;
  enabled?: boolean;
}

interface ContextRunOptions {
  threadId: string;
  triggerOpenId?: string;
  onTurnStarted?: (turnId: string) => Promise<void> | void;
}

/** One private context directory per app-server, never shared across profiles. */
export class CodexBashContext {
  readonly directory = fs.mkdtempSync(path.join(os.tmpdir(), "twinny-bash-context-"));
  readonly command: string;
  private readonly activeRuns = new Map<string, number>();

  constructor() {
    fs.chmodSync(this.directory, 0o700);
    const script = path.join(this.directory, "hook.cjs");
    fs.writeFileSync(script, BASH_CONTEXT_HOOK_SOURCE, { mode: 0o600 });
    this.command = process.platform === "win32"
      ? `& ${powershellQuote(process.execPath)} ${powershellQuote(script)}`
      : `${shellQuote(process.execPath)} ${shellQuote(script)}`;
  }

  startupArgs(): string[] {
    return [
      "-c", "features.hooks=true",
      "-c", `hooks.PreToolUse=[{matcher="^Bash$",hooks=[{type="command",command=${JSON.stringify(this.command)},timeout=10}]}]`
    ];
  }

  async threadConfig(protocol: CodexProtocolClient, cwd: string): Promise<Record<string, unknown>> {
    const response = await protocol.request<{ data: Array<{ hooks: HookMetadata[] }> }>("hooks/list", { cwds: [cwd] });
    const hooks = response.data.flatMap((entry) => entry.hooks).filter((hook) =>
      hook.command === this.command && hook.source === "sessionFlags" && hook.matcher === "^Bash$" && hook.enabled
    );
    if (hooks.length !== 1 || !hooks[0]?.key || !hooks[0].currentHash) {
      throw new Error("Codex did not load Twinny's Bash context hook; a Codex version with hooks/list support is required");
    }
    const hook = hooks[0];
    // Do not use bypass_hook_trust: unrelated hooks keep their existing trust state.
    return { "hooks.state": { [hook.key]: { trusted_hash: hook.currentHash } } };
  }

  async run<T extends ContextRunOptions, R>(
    options: T,
    execute: (options: T & { onTurnStarted: (turnId: string) => Promise<void> | void }) => Promise<R>
  ): Promise<R> {
    const marker = path.join(this.directory, `${contextKey([options.threadId])}.active`);
    const managed = path.join(this.directory, `${contextKey([options.threadId])}.managed`);
    const files = new Set<string>();
    let active = true;
    fs.writeFileSync(managed, "", { mode: 0o600 });
    fs.writeFileSync(marker, "", { mode: 0o600 });
    this.activeRuns.set(options.threadId, (this.activeRuns.get(options.threadId) ?? 0) + 1);
    try {
      return await execute({
        ...options,
        onTurnStarted: (turnId: string) => {
          const file = path.join(this.directory, `${contextKey([options.threadId, turnId])}.json`);
          const failed = `${file}.failed`;
          const temporary = `${file}.tmp`;
          const publish = () => {
            if (!active || !fs.existsSync(this.directory)) throw new Error("Bash context run already ended");
            fs.writeFileSync(temporary, JSON.stringify({ triggerOpenId: options.triggerOpenId ?? "" }), { mode: 0o600 });
            fs.renameSync(temporary, file);
            files.add(file);
          };
          const fail = (error: unknown): never => {
            if (active && fs.existsSync(this.directory)) {
              fs.writeFileSync(failed, "", { mode: 0o600 });
              files.add(failed);
            }
            throw error;
          };
          try {
            const result = options.onTurnStarted?.(turnId);
            if (result && typeof result.then === "function") return Promise.resolve(result).then(publish).catch(fail);
            publish();
          } catch (error) { fail(error); }
        }
      });
    } finally {
      active = false;
      for (const file of files) fs.rmSync(file, { force: true });
      const remaining = (this.activeRuns.get(options.threadId) ?? 1) - 1;
      if (remaining > 0) {
        this.activeRuns.set(options.threadId, remaining);
      } else {
        this.activeRuns.delete(options.threadId);
        fs.rmSync(marker, { force: true });
      }
    }
  }

  close(): void {
    fs.rmSync(this.directory, { recursive: true, force: true });
  }
}

function contextKey(parts: string[]): string {
  return createHash("sha256").update(JSON.stringify(parts)).digest("hex");
}

function shellQuote(value: string): string {
  return `'${value.replaceAll("'", "'\\''")}'`;
}

function powershellQuote(value: string): string {
  return `'${value.replaceAll("'", "''")}'`;
}

// Written as a self-contained CommonJS script so installed builds and tsx dev
// runs use the same hook, with no Python/tsx dependency in Codex's environment.
export const BASH_CONTEXT_HOOK_SOURCE = String.raw`
const fs = require("node:fs");
const path = require("node:path");
const { createHash } = require("node:crypto");
const key = parts => createHash("sha256").update(JSON.stringify(parts)).digest("hex");
const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
async function main() {
  let input = "";
  for await (const chunk of process.stdin) input += chunk;
  const event = JSON.parse(input);
  if (event.tool_name !== "Bash") return;
  // Codex subagents share the root session_id but have their own agent_id and
  // turn_id. They are not Lark-managed turns, so use the actual agent thread
  // identity and never inherit the root turn's triggering user.
  const threadId = event.agent_id ?? event.session_id;
  const turnId = event.turn_id;
  if (typeof threadId !== "string" || !threadId || typeof turnId !== "string" || !turnId || typeof event.tool_input?.command !== "string") {
    throw new Error("Missing Bash hook thread, turn or command");
  }
  const file = path.join(__dirname, key([threadId, turnId]) + ".json");
  const marker = path.join(__dirname, key([threadId]) + ".active");
  const managed = path.join(__dirname, key([threadId]) + ".managed");
  let triggerOpenId = "";
  // The hook process can start before Twinny consumes turn/started. Wait for
  // the exact turn's atomic context file, never fall back to a previous user.
  const deadline = Date.now() + 5000;
  while (true) {
    try {
      triggerOpenId = JSON.parse(fs.readFileSync(file, "utf8")).triggerOpenId;
      break;
    } catch (error) {
      if (error.code !== "ENOENT") throw error;
      if (!fs.existsSync(__dirname) || fs.existsSync(file + ".failed")) throw new Error("Twinny turn context unavailable");
      // Previously managed threads must never become unmanaged while a late
      // hook is still executing after its run ends.
      if (!fs.existsSync(marker)) {
        if (fs.existsSync(managed)) throw new Error("Twinny turn context no longer active");
        break;
      }
      if (Date.now() >= deadline) throw new Error("Timed out waiting for Twinny turn context");
      await new Promise(resolve => setTimeout(resolve, 25));
    }
  }
  const env = { TWINNY_THREAD_ID: threadId, TWINNY_TURN_ID: turnId, TWINNY_TRIGGER_OPEN_ID: triggerOpenId };
  const prefix = Object.entries(env).map(([name, value]) => process.platform === "win32"
    ? "$env:" + name + " = '" + value.replaceAll("'", "''") + "';"
    : "export " + name + "=" + quote(value) + ";").join("\n");
  process.stdout.write(JSON.stringify({ hookSpecificOutput: {
    hookEventName: "PreToolUse", permissionDecision: "allow",
    updatedInput: { command: prefix + "\n" + event.tool_input.command }
  }}));
}
main().catch(error => {
  // Hook errors otherwise fail open in Codex. Deny the command when a managed
  // turn's identity could not be resolved instead of executing with stale env.
  process.stdout.write(JSON.stringify({ hookSpecificOutput: {
    hookEventName: "PreToolUse", permissionDecision: "deny",
    permissionDecisionReason: "Twinny Bash context unavailable: " + error.message
  }}));
});
`;
