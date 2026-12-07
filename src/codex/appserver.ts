import {
  spawn,
  type ChildProcessWithoutNullStreams,
  type SpawnOptionsWithoutStdio
} from "node:child_process";
import { EventEmitter } from "node:events";
import fs from "node:fs/promises";
import path from "node:path";
import { createHash, randomUUID } from "node:crypto";
import * as properLockfile from "proper-lockfile";
import { execa } from "execa";
import { TwinnyError } from "../errors.js";
import { createSafeStderrLogger } from "../observability/credentials.js";
import { ensureGuestWorkspaceTrust, ensureProjectTrust } from "../profiles/index.js";
import { commandForPlatform } from "../platform/commands.js";
import { GUEST_PROFILE_NAME, HOST_PROFILE_NAME, type CodexThreadNameUpdate, type ProfileName } from "../types.js";
import {
  CodexProtocolClient,
  createInitializeParams,
  type CodexNotificationMessage,
  type InitializeParams,
  type InitializeResponse
} from "./protocol.js";
import { readCodexRuntimeConfig, type CodexRuntimeConfig } from "./config.js";
import { parseCodexThreadNameUpdatedNotification } from "./thread-name.js";
import { CodexBashContext } from "./bash-context.js";
import { 原生桥接传输 } from "./原生桥接传输.js";
import { 原生目标调用 } from "./原生目标调用.js";
import {
  clearCodexThreadGoal,
  getCodexThreadGoal,
  resumeCodexThreadGoal,
  runCodexThreadGoal,
  setCodexThreadGoal,
  setCodexThreadGoalStatus,
  type GoalResumeOptions,
  type GoalRunOptions,
  type ThreadGoal
} from "./goal.js";
import {
  forkCodexThread,
  injectCodexThreadItems,
  listCodexThreads,
  readCodexThread,
  resumeCodexThread,
  rollbackCodexThread,
  searchCodexThreads,
  setCodexThreadName,
  startCodexThread,
  unsubscribeCodexThread,
  updateCodexThreadSettings,
  type ThreadForkResponse,
  type ThreadListParams,
  type ThreadListResponse,
  type ThreadReadResponse,
  type ThreadResumeResponse,
  type ThreadRollbackResponse,
  type ThreadSearchParams,
  type ThreadSearchResponse,
  type ThreadStartResponse
} from "./thread.js";
import {
  compactCodexThread,
  DANGER_FULL_ACCESS_SANDBOX_POLICY,
  interruptCodexTurn,
  startCodexTurn,
  steerCodexTurn,
  type CodexTurnInput,
  type ThreadCompactStartOptions,
  type TurnStartOptions
} from "./turn.js";

export interface CodexAppServerOptions {
  profile: ProfileName;
  binary: string;
  codexHome: string;
  cwd?: string;
  env?: NodeJS.ProcessEnv;
  requestTimeoutMs?: number;
  clientVersion?: string;
  masqueradeAsCodexCli?: boolean;
  stopTimeoutMs?: number;
  /** Experimental: use one Rust bridge and its single App Server connection. */
  nativeBridgeBinary?: string;
  nativeBridgeCodexVersion?: string;
}

export interface CodexAppServerProcessTreeTarget {
  pid: number;
  platform: NodeJS.Platform;
  isolatedProcessGroup: boolean;
  killChild(signal: NodeJS.Signals): boolean;
  groupSignalDelivered: boolean;
  signalAttempts: Map<NodeJS.Signals, Promise<boolean>>;
}

export interface CodexAppServerProcessTreeDependencies {
  killProcess?: typeof process.kill;
  killWindowsTree?: (pid: number, signal: NodeJS.Signals) => Promise<void>;
  currentTarget?: CodexAppServerProcessTreeTarget;
}

export interface ProfileCodexAppServerConfig {
  profile: ProfileName;
  codexHome: string;
}

export interface ProfileCodexAppServerPoolOptions {
  binary: string;
  profiles: Record<ProfileName, { codexHome: string }>;
  requestTimeoutMs?: number;
  clientVersion?: string;
  masqueradeAsCodexCli?: boolean;
  env?: NodeJS.ProcessEnv;
  nativeBridgeBinary?: string;
  nativeBridgeCodexVersion?: string;
}

export interface CodexAppServerEvents {
  stderr: [chunk: string];
  goalDiagnostic: [event: { threadId: string; report: unknown }];
  versionProbeFailed: [failure: CodexVersionProbeFailure];
  notification: [message: CodexNotificationMessage];
  threadNameUpdated: [update: CodexThreadNameUpdate];
  unhealthy: [error: Error];
  exit: [code: number | null, signal: NodeJS.Signals | null];
}

export interface CodexVersionProbeFailure {
  binary: string;
  reason: string;
  exitCode?: number;
  stderr?: string;
}

export declare interface CodexAppServer {
  on<K extends keyof CodexAppServerEvents>(
    event: K,
    listener: (...args: CodexAppServerEvents[K]) => void
  ): this;
  once<K extends keyof CodexAppServerEvents>(
    event: K,
    listener: (...args: CodexAppServerEvents[K]) => void
  ): this;
  off<K extends keyof CodexAppServerEvents>(
    event: K,
    listener: (...args: CodexAppServerEvents[K]) => void
  ): this;
  emit<K extends keyof CodexAppServerEvents>(event: K, ...args: CodexAppServerEvents[K]): boolean;
}

export class CodexAppServer extends EventEmitter {
  private child: ChildProcessWithoutNullStreams | undefined;
  private processTree: CodexAppServerProcessTreeTarget | undefined;
  private protocolClient: CodexProtocolClient | undefined;
  private initializeResponse: InitializeResponse | undefined;
  private startPromise: Promise<InitializeResponse> | undefined;
  private codexVersion: string | undefined;
  private bashContext: CodexBashContext | undefined;
  private nativeGoal: 原生目标调用 | undefined;
  private readonly appliedThreadModelSettings = new Map<string, string>();
  private readonly freshThreads = new Set<string>();
  private threadSettingsUpdateSupported: boolean | undefined;

  constructor(private readonly options: CodexAppServerOptions) {
    super();
  }

  get protocol(): CodexProtocolClient {
    if (!this.protocolClient) {
      throw new Error("Codex app-server is not started");
    }
    return this.protocolClient;
  }

  get initialized(): InitializeResponse | undefined {
    return this.initializeResponse;
  }

  readCodexVersion(): string {
    return this.codexVersion ?? "不可用";
  }

  async start(): Promise<InitializeResponse> {
    if (this.protocolClient && this.initializeResponse) {
      return this.initializeResponse;
    }
    if (this.startPromise) {
      return this.startPromise;
    }

    this.startPromise = this.startFresh();
    try {
      return await this.startPromise;
    } finally {
      this.startPromise = undefined;
    }
  }

  private async startFresh(): Promise<InitializeResponse> {
    const codexVersion = this.options.nativeBridgeCodexVersion ??
      (this.options.nativeBridgeBinary && !this.options.masqueradeAsCodexCli
        ? "不可用" : await this.readCodexBinaryVersionBestEffort());
    if (this.options.nativeBridgeBinary && this.options.masqueradeAsCodexCli && !resolveCodexTuiClientInfoVersion(codexVersion)) {
      throw new Error("Native bridge requires a valid Codex version when masquerading as the CLI");
    }

    if (this.protocolClient) {
      this.initializeResponse = await this.protocolClient.initialize(this.createInitializeParams(codexVersion));
      this.codexVersion = codexVersion;
      return this.initializeResponse;
    }

    const bashContext = new CodexBashContext();
    this.bashContext = bashContext;
    const cwd = this.options.cwd ?? process.cwd();
    const invocation = this.options.nativeBridgeBinary
      ? commandForPlatform(this.options.nativeBridgeBinary, [
          "--codex", this.options.binary, "--cwd", cwd,
          "--codex-home", path.resolve(this.options.codexHome), "--bash-hook", bashContext.command
        ])
      : commandForPlatform(this.options.binary, ["app-server", "--listen", "stdio://", ...bashContext.startupArgs()]);
    const spawnOptions = {
      ...buildCodexAppServerSpawnOptions({
        cwd: this.options.cwd ?? process.cwd(),
        env: buildCodexAppServerEnv(this.options.codexHome, this.options.env ?? process.env)
      }, process.platform),
      windowsVerbatimArguments: invocation.windowsVerbatimArguments
    };
    const child = spawn(invocation.command, invocation.args, spawnOptions);
    const processTree = createCodexAppServerProcessTreeTarget(child, process.platform, spawnOptions.detached === true);

    child.stderr.setEncoding("utf8");
    const stderr = createSafeStderrLogger((line) => this.emit("stderr", line));
    const upstreamStderr = createSafeStderrLogger((line) => this.emit("stderr", line));
    child.stderr.on("data", (chunk: string) => stderr.write(chunk));
    child.stderr.on("end", () => stderr.end());

    const transport = this.options.nativeBridgeBinary ? new 原生桥接传输(child.stdout, child.stdin) : undefined;
    let nativeGoal: 原生目标调用 | undefined;
    const protocol = new CodexProtocolClient(transport?.协议输入 ?? child.stdout, transport?.协议输出 ?? child.stdin, {
      requestTimeoutMs: this.options.requestTimeoutMs,
      requestIdPrefix: `twinny-${this.profileName()}`,
      bridgeControl: transport ? { method: transport.控制方法, onEvent: (event) => {
        if (typeof event !== "object" || event === null) return;
        const frame = event as { type?: unknown; message?: unknown; code?: unknown };
        if (frame.type === "stderr" && typeof frame.message === "string") upstreamStderr.write(`${frame.message}\n`);
        else if (frame.type === "error" && typeof frame.message === "string") upstreamStderr.write(`Native bridge: ${frame.message}\n`);
        else if (frame.type === "exit") {
          upstreamStderr.end();
          nativeGoal?.关闭();
          protocol.close();
        } else nativeGoal?.处理事件(event);
      } } : undefined
    });
    if (transport) nativeGoal = new 原生目标调用(transport, protocol, (threadId, report) => {
      this.emit("stderr", "GOAL_SHORT_TURN_DIAGNOSTIC: inspect model, provider, network, and harness evidence");
      this.emit("goalDiagnostic", { threadId, report });
    });
    this.nativeGoal = nativeGoal;
    this.attachProtocolNotifications(protocol);
    this.child = child;
    this.processTree = processTree;
    this.protocolClient = protocol;
    this.initializeResponse = undefined;
    this.attachProtocolHealth(protocol, child, processTree);
    child.on("exit", (code, signal) => {
      upstreamStderr.end();
      nativeGoal?.关闭();
      bashContext.close();
      if (this.bashContext === bashContext) this.bashContext = undefined;
      const isCurrent = this.child === child && this.processTree === processTree;
      const cleanup = this.terminateProcessTreeBestEffort(processTree, "SIGKILL", "exit");
      if (!isCurrent) {
        void cleanup;
        return;
      }
      this.child = undefined;
      this.protocolClient = undefined;
      this.nativeGoal = undefined;
      this.initializeResponse = undefined;
      this.appliedThreadModelSettings.clear();
      this.threadSettingsUpdateSupported = undefined;
      void cleanup.then(() => {
        if (this.processTree === processTree) {
          this.processTree = undefined;
        }
        this.emit("exit", code, signal);
      });
    });
    protocol.start();

    try {
      this.initializeResponse = await protocol.initialize(this.createInitializeParams(codexVersion));
      this.codexVersion = codexVersion;
      return this.initializeResponse;
    } catch (error) {
      bashContext.close();
      nativeGoal?.关闭();
      protocol.close();
      await this.terminateProcessTreeBestEffort(processTree, "SIGTERM", "start failure");
      await this.terminateProcessTreeBestEffort(processTree, "SIGKILL", "start failure");
      if (this.child === child) {
        this.child = undefined;
      }
      if (this.processTree === processTree) {
        this.processTree = undefined;
      }
      if (this.protocolClient === protocol) {
        this.protocolClient = undefined;
        this.nativeGoal = undefined;
        this.initializeResponse = undefined;
        this.appliedThreadModelSettings.clear();
      }
      throw error;
    }
  }

  private createInitializeParams(codexVersionOutput: string): InitializeParams {
    if (!this.options.masqueradeAsCodexCli) {
      return createInitializeParams(this.options.clientVersion);
    }
    return createInitializeParams({
      name: "codex-tui",
      title: null,
      version: resolveCodexTuiClientInfoVersion(codexVersionOutput)
    });
  }

  private attachProtocolNotifications(protocol: CodexProtocolClient): void {
    protocol.on("notification", (message) => {
      this.emit("notification", message);
      const update = parseCodexThreadNameUpdatedNotification(message);
      if (update) {
        this.emit("threadNameUpdated", update);
      }
    });
  }

  private attachProtocolHealth(
    protocol: CodexProtocolClient,
    child: ChildProcessWithoutNullStreams,
    processTree: CodexAppServerProcessTreeTarget
  ): void {
    let unhealthy = false;
    const markUnhealthy = (error: Error): void => {
      if (
        unhealthy ||
        this.child !== child ||
        this.protocolClient !== protocol ||
        hasExited(child)
      ) {
        return;
      }
      unhealthy = true;
      this.initializeResponse = undefined;
      protocol.close();
      void this.terminateProcessTreeBestEffort(processTree, "SIGKILL", "unhealthy");
      this.emit("unhealthy", error);
    };
    const closedError = (stream: "protocol" | "stdin"): TwinnyError =>
      new TwinnyError(`Codex app-server ${stream} stream closed unexpectedly`, "CODEX_APP_SERVER_UNHEALTHY");

    protocol.on("error", markUnhealthy);
    protocol.once("close", () => markUnhealthy(closedError("protocol")));
    child.once("error", markUnhealthy);
    child.stdin.once("error", markUnhealthy);
    child.stdin.once("close", () => markUnhealthy(closedError("stdin")));
    child.stdout.once("error", markUnhealthy);
  }

  async startThread(
    cwd: string,
    options: { developerInstructions?: string; model?: string; effort?: string; modelProvider?: string } = {}
  ): Promise<ThreadStartResponse> {
    await this.prepareThreadWorkspace(cwd);
    const modelSettings = await this.currentModelSettings(cwd);
    const config = await this.threadModelConfig(cwd, modelSettings);
    const response = await startCodexThread(this.protocol, {
      cwd,
      sandbox: this.options.profile === HOST_PROFILE_NAME ? "danger-full-access" : undefined,
      developerInstructions: options.developerInstructions,
      ...modelSettings,
      config
    });
    this.rememberThreadModelSettings(response.thread.id, modelSettings, config);
    this.freshThreads.add(response.thread.id);
    return response;
  }

  async resumeThread(
    threadId: string,
    cwd: string,
    options: { model?: string; effort?: string; modelProvider?: string } = {}
  ): Promise<ThreadResumeResponse> {
    this.freshThreads.delete(threadId);
    await this.prepareThreadWorkspace(cwd);
    const modelSettings = await this.currentModelSettings(cwd);
    const config = await this.threadModelConfig(cwd, modelSettings);
    this.appliedThreadModelSettings.delete(threadId);
    let settingsUpdateSucceeded = await this.updateThreadModelSettings(threadId, modelSettings);
    let response: ThreadResumeResponse;
    try {
      response = await resumeCodexThread(this.protocol, threadId, {
        cwd,
        ...modelSettings,
        config,
        sandbox: this.options.profile === HOST_PROFILE_NAME ? "danger-full-access" : undefined
      });
    } catch (error) {
      this.appliedThreadModelSettings.delete(threadId);
      throw error;
    }
    const resumedThreadId = response.thread.id;
    this.appliedThreadModelSettings.delete(resumedThreadId);
    if (response.modelProvider !== modelSettings.modelProvider) {
      throw new TwinnyError("Codex resumed this thread with a different provider; the turn was not started.", "CODEX_MODEL_SETTINGS_MISMATCH");
    }
    let updatedAfterResume = false;
    if (this.threadSettingsUpdateSupported !== false) {
      settingsUpdateSucceeded = await this.updateThreadModelSettings(resumedThreadId, modelSettings);
      updatedAfterResume = settingsUpdateSucceeded;
    }
    if ((!updatedAfterResume && response.model !== modelSettings.model) || response.modelProvider !== modelSettings.modelProvider) {
      this.appliedThreadModelSettings.delete(threadId);
      throw new TwinnyError("Codex resumed this thread with a different model or provider; the turn was not started.", "CODEX_MODEL_SETTINGS_MISMATCH");
    }
    const updateMethodUnsupported = this.threadSettingsUpdateSupported === false;
    const responseConfirmsSettings = response.model === modelSettings.model &&
      response.modelProvider === modelSettings.modelProvider &&
      (response.reasoningEffort === modelSettings.effort || (modelSettings.effort === null && (response.reasoningEffort === null || response.reasoningEffort === undefined)));
    if (settingsUpdateSucceeded || (updateMethodUnsupported && responseConfirmsSettings)) {
      this.rememberThreadModelSettings(resumedThreadId, modelSettings, config);
    } else {
      this.appliedThreadModelSettings.delete(threadId);
    }
    return updatedAfterResume
      ? { ...response, model: modelSettings.model, reasoningEffort: modelSettings.effort }
      : response;
  }

  async forkThread(
    threadId: string,
    cwd: string,
    options: {
      ephemeral?: boolean;
      developerInstructions?: string;
      model?: string;
      effort?: string;
      modelProvider?: string;
    } = {}
  ): Promise<ThreadForkResponse> {
    await this.prepareThreadWorkspace(cwd);
    const modelSettings = await this.currentModelSettings(cwd);
    const config = await this.threadModelConfig(cwd, modelSettings);
    const response = await forkCodexThread(this.protocol, threadId, {
      cwd,
      ...options,
      ...modelSettings,
      config
    });
    this.rememberThreadModelSettings(response.thread.id, modelSettings, config);
    return response;
  }

  async readConfig(cwd?: string): Promise<CodexRuntimeConfig> {
    return readCodexRuntimeConfig(this.protocol, cwd, this.options.codexHome);
  }

  async injectThreadItems(threadId: string, items: unknown[]): Promise<void> {
    await injectCodexThreadItems(this.protocol, { threadId, items });
  }

  async unsubscribeThread(threadId: string): Promise<void> {
    await unsubscribeCodexThread(this.protocol, threadId);
    this.appliedThreadModelSettings.delete(threadId);
  }

  async setThreadName(threadId: string, name: string): Promise<void> {
    await setCodexThreadName(this.protocol, { threadId, name });
  }

  async readThreadMetadata(threadId: string): Promise<{ path?: string | null }> {
    const response = await readCodexThread(this.protocol, threadId, { includeTurns: false });
    return { path: typeof response.thread.path === "string" ? response.thread.path : response.thread.path ?? null };
  }

  async readThread(threadId: string, options: { includeTurns?: boolean } = {}): Promise<ThreadReadResponse> {
    return readCodexThread(this.protocol, threadId, { includeTurns: options.includeTurns === true });
  }

  async listThreads(params: ThreadListParams = {}): Promise<ThreadListResponse> {
    return listCodexThreads(this.protocol, params);
  }

  async searchThreads(params: ThreadSearchParams): Promise<ThreadSearchResponse> {
    return searchCodexThreads(this.protocol, params);
  }

  async rollbackThread(threadId: string, numTurns: number): Promise<ThreadRollbackResponse> {
    return rollbackCodexThread(this.protocol, { threadId, numTurns });
  }

  async startTurn(options: TurnStartOptions): Promise<import("../types.js").CodexTurnResult> {
    this.freshThreads.delete(options.threadId);
    if (options.cwd) {
      await this.prepareThreadWorkspace(options.cwd);
    }
    const modelSettings = await this.currentModelSettings(options.cwd);
    const config = await this.threadModelConfig(options.cwd, modelSettings);
    return this.requireBashContext().run(this.buildTurnStartOptions({
      ...options,
      ...modelSettings,
      beforeStart: () => this.ensureThreadModelSettings(options.threadId, options.cwd, modelSettings, config)
    }), (tracked) => startCodexTurn(this.protocol, tracked, {
      requestTimeoutMs: this.options.requestTimeoutMs
    }));
  }

  async compactThread(options: ThreadCompactStartOptions & { cwd?: string }): Promise<import("../types.js").CodexTurnResult> {
    this.freshThreads.delete(options.threadId);
    const threadCwd = options.cwd ?? (await this.readThread(options.threadId, { includeTurns: false })).thread.cwd;
    if (!threadCwd) {
      throw new TwinnyError("Cannot compact this Codex thread because its workspace is unavailable.", "CODEX_THREAD_CWD_MISSING");
    }
    await this.prepareThreadWorkspace(threadCwd);
    const modelSettings = await this.currentModelSettings(threadCwd);
    const config = await this.threadModelConfig(threadCwd, modelSettings);
    return compactCodexThread(this.protocol, {
      ...options,
      beforeCompact: async () => {
        await this.ensureThreadModelSettings(options.threadId, threadCwd, modelSettings, config);
      }
    }, { requestTimeoutMs: this.options.requestTimeoutMs });
  }

  async steerTurn(options: { threadId: string; turnId: string; text?: string; input?: CodexTurnInput; cwd?: string }): Promise<void> {
    if (options.cwd) {
      await this.prepareThreadWorkspace(options.cwd);
    }
    if (this.nativeGoal?.是否跟踪(options.threadId)) {
      return this.nativeGoal.引导轮次(options, this.options.requestTimeoutMs);
    }
    await steerCodexTurn(this.protocol, options);
  }

  async interruptTurn(options: { threadId: string; turnId: string }): Promise<void> {
    if (this.nativeGoal?.是否跟踪(options.threadId)) {
      return this.nativeGoal.中断轮次(options, this.options.requestTimeoutMs);
    }
    await interruptCodexTurn(this.protocol, options);
  }

  async readAccountRateLimits(): Promise<unknown> {
    return this.protocol.request("account/rateLimits/read");
  }

  async setThreadGoal(threadId: string, objective: string): Promise<ThreadGoal> {
    if (this.options.nativeBridgeBinary) {
      if (!this.nativeGoal) throw new TwinnyError("Native Goal update is unavailable.", "GOAL_RECOVERY_UNAVAILABLE");
      return this.nativeGoal.更新目标(threadId, objective, this.options.requestTimeoutMs);
    }
    this.requireLegacyGoalApi();
    return setCodexThreadGoal(this.protocol, { threadId, objective }, { requestTimeoutMs: this.options.requestTimeoutMs });
  }

  async getThreadGoal(threadId: string): Promise<ThreadGoal | null> {
    if (this.options.nativeBridgeBinary) {
      if (!this.nativeGoal) throw new TwinnyError("Native Goal read is unavailable.", "GOAL_RECOVERY_UNAVAILABLE");
      return this.nativeGoal.读取目标(threadId, this.options.requestTimeoutMs);
    }
    this.requireLegacyGoalApi();
    return getCodexThreadGoal(this.protocol, threadId, { requestTimeoutMs: this.options.requestTimeoutMs });
  }

  async pauseThreadGoal(threadId: string): Promise<ThreadGoal | null> {
    if (this.options.nativeBridgeBinary) {
      if (!this.nativeGoal) throw new TwinnyError("Native Goal pause is unavailable.", "GOAL_RECOVERY_UNAVAILABLE");
      return this.nativeGoal.暂停目标(threadId, this.options.requestTimeoutMs);
    }
    this.requireLegacyGoalApi();
    return this.withGoalResumeLock(threadId, async () => {
      const goal = await getCodexThreadGoal(this.protocol, threadId, { requestTimeoutMs: this.options.requestTimeoutMs });
      // Remove recovery intent before pausing so a lost response cannot reactivate it.
      await this.clearPendingGoalResume(threadId);
      if (!goal || goal.status !== "active") return goal;
      return setCodexThreadGoalStatus(this.protocol, threadId, "paused", { requestTimeoutMs: this.options.requestTimeoutMs });
    });
  }

  async clearThreadGoal(threadId: string): Promise<void> {
    this.requireLegacyGoalApi();
    await clearCodexThreadGoal(this.protocol, threadId, { requestTimeoutMs: this.options.requestTimeoutMs });
  }

  async runGoal(options: GoalRunOptions): Promise<import("../types.js").CodexTurnResult> {
    if (this.options.nativeBridgeBinary && !this.nativeGoal) {
      throw new TwinnyError("Native Goal bridge is unavailable.", "CODEX_THREAD_GOAL_UNAVAILABLE");
    }
    this.nativeGoal?.确认可运行(options.threadId);
    if (options.cwd) {
      await this.prepareThreadWorkspace(options.cwd);
    }
    const modelSettings = await this.currentModelSettings(options.cwd);
    const config = await this.threadModelConfig(options.cwd, modelSettings);
    const reuseLoaded = this.freshThreads.delete(options.threadId) &&
      this.appliedThreadModelSettings.get(options.threadId) === JSON.stringify({ ...modelSettings, config });
    return this.requireBashContext().run({ ...options, ...modelSettings }, async (tracked) => {
      if (this.options.nativeBridgeBinary) {
        if (!this.nativeGoal) {
          throw new TwinnyError("Native Goal bridge is unavailable.", "CODEX_THREAD_GOAL_UNAVAILABLE");
        }
        return this.nativeGoal.运行目标(tracked, this.options.requestTimeoutMs, undefined, {
          resumeParams: {
            threadId: options.threadId, cwd: options.cwd, model: modelSettings.model,
            modelProvider: modelSettings.modelProvider, config,
            ...(this.options.profile === HOST_PROFILE_NAME ? { sandbox: "danger-full-access" } : {})
          },
          settingsParams: {
            threadId: options.threadId,
            collaborationMode: {
              mode: "default",
              settings: { model: modelSettings.model, reasoning_effort: modelSettings.effort, developer_instructions: null }
            }
          },
          model: modelSettings.model,
          modelProvider: modelSettings.modelProvider,
          reasoningEffort: modelSettings.effort,
          ...(reuseLoaded ? { reuseLoaded: true } : {})
        });
      }
      return runCodexThreadGoal(this.protocol, {
        ...tracked,
        beforeRun: async () => {
          await this.ensureThreadModelSettings(options.threadId, options.cwd, modelSettings, config);
          await this.setGoalDefaultMode(options.threadId, modelSettings);
        },
        sandbox: this.options.profile === HOST_PROFILE_NAME ? "danger-full-access" : undefined,
        sandboxPolicy: this.options.profile === HOST_PROFILE_NAME ? DANGER_FULL_ACCESS_SANDBOX_POLICY : undefined
      }, { requestTimeoutMs: this.options.requestTimeoutMs });
    });
  }

  private requireLegacyGoalApi(): void {
    if (this.options.nativeBridgeBinary) {
      throw new TwinnyError("Native Goal setup is unavailable until tracking precedes thread resume.", "CODEX_THREAD_GOAL_UNAVAILABLE");
    }
  }

  async resumeGoal(options: GoalResumeOptions): Promise<import("../types.js").CodexTurnResult> {
    if (this.options.nativeBridgeBinary) {
      if (!this.nativeGoal) throw new TwinnyError("Native Goal recovery is unavailable.", "GOAL_RECOVERY_UNAVAILABLE");
      this.nativeGoal.确认可运行(options.threadId);
      if (options.cwd) await this.prepareThreadWorkspace(options.cwd);
      const modelSettings = await this.currentModelSettings(options.cwd);
      const config = await this.threadModelConfig(options.cwd, modelSettings);
      this.freshThreads.delete(options.threadId);
      this.appliedThreadModelSettings.delete(options.threadId);
      return this.requireBashContext().run({ ...options, ...modelSettings, config }, (tracked) =>
        this.nativeGoal!.运行目标(tracked, this.options.requestTimeoutMs, undefined, {
          resumeParams: {
            threadId: options.threadId, cwd: options.cwd, model: modelSettings.model,
            modelProvider: modelSettings.modelProvider, config,
            ...(this.options.profile === HOST_PROFILE_NAME ? { sandbox: "danger-full-access" } : {})
          },
          settingsParams: {
            threadId: options.threadId,
            collaborationMode: { mode: "default", settings: { model: modelSettings.model, reasoning_effort: modelSettings.effort, developer_instructions: null } }
          },
          model: modelSettings.model, modelProvider: modelSettings.modelProvider, reasoningEffort: modelSettings.effort
        }, true));
    }
    return this.withGoalResumeLock(options.threadId, () =>
      this.withGoalResumeLock(options.threadId, (release) => this.resumeGoalLocked(options, release)), "running");
  }

  private async resumeGoalLocked(options: GoalResumeOptions, release: () => Promise<void>): Promise<import("../types.js").CodexTurnResult> {
    if (options.cwd) {
      await this.prepareThreadWorkspace(options.cwd);
    }
    const modelSettings = await this.currentModelSettings(options.cwd);
    const config = await this.threadModelConfig(options.cwd, modelSettings);
    const goalResumePausedAt = await this.pendingGoalResumeAt(options.threadId);
    return this.requireBashContext().run({
      ...options,
      ...modelSettings,
      config
    }, (tracked) =>
      resumeCodexThreadGoal(this.protocol, {
        ...tracked,
        beforeThreadResume: (threadId) => this.appliedThreadModelSettings.delete(threadId),
        onThreadResumed: (threadId) => this.appliedThreadModelSettings.delete(threadId),
        goalResumeWasPending: goalResumePausedAt !== undefined,
        goalResumePausedAt,
        beforeGoalPause: () => this.markPendingGoalResume(options.threadId, -1),
        afterGoalPaused: (goal) => this.markPendingGoalResume(options.threadId, goal.updatedAt),
        afterGoalActivated: () => this.clearPendingGoalResume(options.threadId),
        afterResumeSetup: release,
        afterResume: async () => {
          const updated = await this.updateThreadModelSettings(options.threadId, modelSettings);
          if (!updated && this.threadSettingsUpdateSupported === false) {
            return false;
          }
          if (!updated) throw new TwinnyError("Could not apply the active model settings to the resumed Goal.", "CODEX_MODEL_SETTINGS_UNCONFIRMED");
          return true;
        },
        afterSettingsValidated: async () => {
          await this.setGoalDefaultMode(options.threadId, modelSettings);
          this.rememberThreadModelSettings(options.threadId, modelSettings, config);
        },
        sandbox: this.options.profile === HOST_PROFILE_NAME ? "danger-full-access" : undefined,
        sandboxPolicy: this.options.profile === HOST_PROFILE_NAME ? DANGER_FULL_ACCESS_SANDBOX_POLICY : undefined
      }, { requestTimeoutMs: this.options.requestTimeoutMs }));
  }

  async stop(signal: NodeJS.Signals = "SIGTERM"): Promise<void> {
    this.appliedThreadModelSettings.clear();
    this.freshThreads.clear();
    this.threadSettingsUpdateSupported = undefined;
    const child = this.child;
    const processTree = this.processTree;
    this.nativeGoal?.关闭();
    this.protocolClient?.close();
    this.protocolClient = undefined;
    this.nativeGoal = undefined;
    this.initializeResponse = undefined;

    if (!child || !processTree) {
      return;
    }

    const gracefulExit = waitForChildExit(child, this.options.stopTimeoutMs ?? 3_000);
    if (!hasExited(child) && !processTree.signalAttempts.has("SIGKILL")) {
      await this.terminateProcessTree(processTree, signal);
    }

    await gracefulExit;
    await this.terminateProcessTree(processTree, "SIGKILL");
    await waitForChildExit(child, 2_000);
    if (this.child === child) {
      this.child = undefined;
    }
    if (this.processTree === processTree) {
      this.processTree = undefined;
    }
  }

  private terminateProcessTree(
    target: CodexAppServerProcessTreeTarget,
    signal: NodeJS.Signals
  ): Promise<boolean> {
    return terminateCodexAppServerProcessTree(target, signal, { currentTarget: this.processTree });
  }

  private async terminateProcessTreeBestEffort(
    target: CodexAppServerProcessTreeTarget,
    signal: NodeJS.Signals,
    reason: string
  ): Promise<void> {
    try {
      await this.terminateProcessTree(target, signal);
    } catch (error) {
      this.emit("stderr", `failed to terminate Codex app-server process tree after ${reason}: ${errorMessage(error)}`);
    }
  }

  private async prepareThreadWorkspace(cwd: string): Promise<void> {
    if (this.options.profile === GUEST_PROFILE_NAME) {
      await ensureGuestWorkspaceTrust(this.options.codexHome, cwd);
      return;
    }
    await ensureProjectTrust(this.options.codexHome, cwd);
  }

  private async currentModelSettings(cwd?: string): Promise<{
    model: string;
    effort: string | null;
    modelProvider: string;
  }> {
    const settings = await this.readConfig(cwd);
    if (!settings.model) {
      throw new TwinnyError(
        "Codex config.toml has no current model. Choose a model in CC Switch before starting a Twinny turn.",
        "CODEX_MODEL_NOT_CONFIGURED"
      );
    }
    return {
      model: settings.model,
      effort: settings.modelReasoningEffort ?? null,
      modelProvider: settings.modelProvider ?? "openai"
    };
  }

  private async threadModelConfig(
    cwd: string,
    modelSettings: { model: string; effort: string | null; modelProvider: string }
  ): Promise<Record<string, unknown>> {
    const config = await this.bashContextConfig(cwd);
    return {
      ...config,
      model_provider: modelSettings.modelProvider,
      model_reasoning_effort: modelSettings.effort
    };
  }

  private rememberThreadModelSettings(
    threadId: string,
    modelSettings: { model: string; effort: string | null; modelProvider: string },
    config: Record<string, unknown>
  ): void {
    this.appliedThreadModelSettings.set(threadId, JSON.stringify({ ...modelSettings, config }));
  }

  private async ensureThreadModelSettings(
    threadId: string,
    cwd: string,
    modelSettings: { model: string; effort: string | null; modelProvider: string },
    config: Record<string, unknown>
  ): Promise<void> {
    const signature = JSON.stringify({ ...modelSettings, config });
    if (this.appliedThreadModelSettings.get(threadId) === signature) {
      return;
    }
    this.appliedThreadModelSettings.delete(threadId);
    let settingsUpdateSucceeded = await this.updateThreadModelSettings(threadId, modelSettings);
    const response = await resumeCodexThread(this.protocol, threadId, {
      cwd,
      ...modelSettings,
      config,
      sandbox: this.options.profile === HOST_PROFILE_NAME ? "danger-full-access" : undefined
    });
    if (response.thread.id !== threadId) {
      this.appliedThreadModelSettings.delete(response.thread.id);
      throw new TwinnyError("Codex resumed a different thread; the turn was not started.", "CODEX_THREAD_RESUME_MISMATCH");
    }
    if (response.modelProvider !== modelSettings.modelProvider) {
      throw new TwinnyError("Codex resumed this thread with a different provider; the turn was not started.", "CODEX_MODEL_SETTINGS_MISMATCH");
    }
    let updatedAfterResume = false;
    if (this.threadSettingsUpdateSupported !== false) {
      settingsUpdateSucceeded = await this.updateThreadModelSettings(threadId, modelSettings);
      updatedAfterResume = settingsUpdateSucceeded;
    }
    if ((!updatedAfterResume && response.model !== modelSettings.model) ||
        response.modelProvider !== modelSettings.modelProvider) {
      throw new TwinnyError(
        `Codex resumed thread with ${response.modelProvider ?? "unknown provider"}/${response.model ?? "unknown model"}, expected ${modelSettings.modelProvider}/${modelSettings.model}.`,
        "CODEX_MODEL_SETTINGS_MISMATCH"
      );
    }
    const updateMethodUnsupported = this.threadSettingsUpdateSupported === false;
    const responseConfirmsSettings = response.model === modelSettings.model &&
      response.modelProvider === modelSettings.modelProvider &&
      (response.reasoningEffort === modelSettings.effort || (modelSettings.effort === null && (response.reasoningEffort === null || response.reasoningEffort === undefined)));
    if (!settingsUpdateSucceeded && (!updateMethodUnsupported || !responseConfirmsSettings)) {
      throw new TwinnyError(
        "Codex could not confirm the active model, provider, and reasoning effort for this resumed thread; the turn was not started.",
        "CODEX_MODEL_SETTINGS_UNCONFIRMED"
      );
    }
    if (settingsUpdateSucceeded || (updateMethodUnsupported && responseConfirmsSettings)) {
      this.appliedThreadModelSettings.set(threadId, signature);
    }
  }

  private async setGoalDefaultMode(
    threadId: string,
    modelSettings: { model: string; effort: string | null }
  ): Promise<void> {
    await updateCodexThreadSettings(this.protocol, {
      threadId,
      collaborationMode: {
        mode: "default",
        settings: {
          model: modelSettings.model,
          reasoning_effort: modelSettings.effort,
          developer_instructions: null
        }
      }
    });
  }

  private async updateThreadModelSettings(
    threadId: string,
    modelSettings: { model: string; effort: string | null; modelProvider: string }
  ): Promise<boolean> {
    if (this.threadSettingsUpdateSupported === false) {
      return false;
    }
    try {
      await updateCodexThreadSettings(this.protocol, {
        threadId,
        model: modelSettings.model,
        effort: modelSettings.effort
      });
      this.threadSettingsUpdateSupported = true;
      return true;
    } catch (error) {
      if (isCodexMethodUnavailable(error)) {
        this.threadSettingsUpdateSupported = false;
      }
      return false;
    }
  }

  private pendingGoalResumeFile(): string {
    return path.join(this.options.codexHome, "twinny-pending-goal-resumes.json");
  }

  private async withGoalResumeLock<T>(threadId: string, run: (release: () => Promise<void>) => Promise<T>, scope: "resume" | "running" = "resume"): Promise<T> {
    await fs.mkdir(this.options.codexHome, { recursive: true });
    const key = createHash("sha256").update(threadId).digest("hex");
    const target = path.join(this.options.codexHome, `twinny-goal-${scope}-${key}.locktarget`);
    await fs.appendFile(target, "", { mode: 0o600 });
    let release: () => Promise<void>;
    try {
      release = await properLockfile.lock(target, { realpath: false });
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ELOCKED") {
        throw new TwinnyError("This Goal is already being recovered.", "CODEX_GOAL_RECOVERY_IN_PROGRESS", error);
      }
      throw error;
    }
    let released = false;
    const releaseOnce = async (): Promise<void> => {
      if (!released) {
        await release();
        released = true;
      }
    };
    try {
      return await run(releaseOnce);
    } finally {
      await releaseOnce();
    }
  }

  private async readPendingGoalResumeState(): Promise<{ pending: Record<string, number>; legacy: string[]; file: string }> {
    const original = this.pendingGoalResumeFile();
    const separate = `${original}.v2`;
    const read = async (file: string): Promise<unknown> => {
      try {
        return JSON.parse(await fs.readFile(file, "utf8"));
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
        throw error;
      }
    };
    const primary = await read(original);
    const secondary = await read(separate);
    const legacy = Array.isArray(primary) && primary.every((value) => typeof value === "string") ? primary : [];
    const hasLegacy = Array.isArray(primary) && primary.every((value) => typeof value === "string");
    if (!hasLegacy && primary !== undefined && secondary !== undefined) {
      throw new Error("Conflicting pending Goal recovery state files");
    }
    const file = hasLegacy || secondary !== undefined ? separate : original;
    const parsed = file === separate ? secondary : primary;
    if (parsed === undefined) return { pending: {}, legacy, file };
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed) ||
        Object.values(parsed).some((value) => typeof value !== "number" || !Number.isFinite(value))) {
      throw new Error("Invalid pending Goal recovery state");
    }
    return { pending: parsed as Record<string, number>, legacy, file };
  }

  private assertGoalNotInLegacyRecords(threadId: string, legacy: string[]): void {
    if (legacy.includes(threadId)) {
      throw new TwinnyError(
        "This Goal has a legacy recovery record requiring manual review; the original file was preserved.",
        "CODEX_GOAL_RECOVERY_LEGACY"
      );
    }
  }

  private async pendingGoalResumeAt(threadId: string): Promise<number | undefined> {
    const state = await this.readPendingGoalResumeState();
    this.assertGoalNotInLegacyRecords(threadId, state.legacy);
    return state.pending[threadId];
  }

  private async updatePendingGoalResumes(threadId: string, update: (pending: Record<string, number>) => void): Promise<void> {
    await fs.mkdir(this.options.codexHome, { recursive: true });
    const lockTarget = path.join(this.options.codexHome, "twinny-goal-resume-state.locktarget");
    await fs.appendFile(lockTarget, "", { mode: 0o600 });
    const release = await properLockfile.lock(lockTarget, {
      realpath: false,
      retries: { retries: 100, minTimeout: 20, maxTimeout: 100 }
    });
    let temporary: string | undefined;
    try {
      const state = await this.readPendingGoalResumeState();
      this.assertGoalNotInLegacyRecords(threadId, state.legacy);
      temporary = `${state.file}.${randomUUID()}.tmp`;
      update(state.pending);
      const handle = await fs.open(temporary, "wx", 0o600);
      try {
        await handle.writeFile(JSON.stringify(state.pending), "utf8");
        await handle.sync();
      } finally {
        await handle.close();
      }
      await fs.rename(temporary, state.file);
    } finally {
      try {
        if (temporary) await fs.rm(temporary, { force: true });
      } finally {
        await release();
      }
    }
  }

  private async markPendingGoalResume(threadId: string, pausedAt: number): Promise<void> {
    await this.updatePendingGoalResumes(threadId, (pending) => { pending[threadId] = pausedAt; });
  }

  private async clearPendingGoalResume(threadId: string): Promise<void> {
    await this.updatePendingGoalResumes(threadId, (pending) => { delete pending[threadId]; });
  }

  private requireBashContext(): CodexBashContext {
    if (!this.bashContext) throw new Error("Codex app-server Bash context is not initialized");
    return this.bashContext;
  }

  private bashContextConfig(cwd: string): Promise<Record<string, unknown>> {
    return this.requireBashContext().threadConfig(this.protocol, cwd);
  }

  private buildTurnStartOptions(options: TurnStartOptions): TurnStartOptions {
    if (this.options.profile !== HOST_PROFILE_NAME) {
      return options;
    }
    return {
      ...options,
      sandboxPolicy: DANGER_FULL_ACCESS_SANDBOX_POLICY
    };
  }

  private profileName(): ProfileName {
    return this.options.profile;
  }

  private async readCodexBinaryVersionBestEffort(): Promise<string> {
    const invocation = commandForPlatform(this.options.binary, ["--version"]);
    try {
      const result = await execa(invocation.command, invocation.args, {
        env: buildCodexAppServerEnv(this.options.codexHome, this.options.env ?? process.env),
        reject: false,
        timeout: 5_000,
        windowsHide: process.platform === "win32",
        windowsVerbatimArguments: invocation.windowsVerbatimArguments
      });
      const version = result.stdout.trim() || result.stderr.trim();
      if (result.exitCode === 0 && parseCodexCliVersionOutput(version)) {
        return version;
      }
      this.emit("versionProbeFailed", {
        binary: this.options.binary,
        reason: version ? "unparseable output" : "empty output",
        exitCode: result.exitCode ?? undefined,
        stderr: result.stderr.trim() || undefined
      });
    } catch (error) {
      this.emit("versionProbeFailed", {
        binary: invocation.command,
        reason: error instanceof Error ? error.message : "failed to run codex --version"
      });
    }
    return this.readCodexBinaryVersionFromPathBestEffort();
  }

  private async readCodexBinaryVersionFromPathBestEffort(): Promise<string> {
    const candidates = [this.options.binary];
    try {
      candidates.push(await fs.realpath(this.options.binary));
    } catch {
      // Path probing is best effort only; the command failure above is the useful diagnostic.
    }
    for (const candidate of candidates) {
      const version = parseCodexCliVersionOutput(candidate);
      if (version) {
        return version;
      }
    }
    return "";
  }
}

function isCodexMethodUnavailable(error: unknown): boolean {
  if (!(error instanceof TwinnyError) || error.code !== "CODEX_REQUEST_FAILED") return false;
  const cause = error.cause;
  if (!cause || typeof cause !== "object") return false;
  const details = cause as { code?: unknown; message?: unknown };
  return details.code === -32601 || (typeof details.message === "string" && /method.*not found|unknown method/i.test(details.message));
}

export class ProfileCodexAppServerPool {
  private readonly servers = new Map<ProfileName, CodexAppServer>();

  constructor(private readonly options: ProfileCodexAppServerPoolOptions) {
    const profiles = options.profiles;
    for (const profile of Object.keys(profiles)) {
      this.servers.set(
        profile,
        new CodexAppServer({
          profile,
          binary: options.binary,
          codexHome: profiles[profile].codexHome,
          env: options.env,
          requestTimeoutMs: options.requestTimeoutMs,
          clientVersion: options.clientVersion,
          masqueradeAsCodexCli: options.masqueradeAsCodexCli,
          nativeBridgeBinary: options.nativeBridgeBinary,
          nativeBridgeCodexVersion: options.nativeBridgeCodexVersion
        })
      );
    }
  }

  async startAll(): Promise<Record<ProfileName, InitializeResponse>> {
    const entries = await Promise.all(
      Array.from(this.servers.entries(), async ([profile, server]) => [profile, await server.start()] as const)
    );
    return Object.fromEntries(entries);
  }

  get(profile: ProfileName): CodexAppServer {
    const server = this.servers.get(profile);
    if (!server) {
      throw new Error(`No Codex app-server configured for profile ${profile}`);
    }
    return server;
  }

  listProfiles(): ProfileName[] {
    return [...this.servers.keys()];
  }

  replace(profile: ProfileName, config: { binary?: string; codexHome: string }): CodexAppServer {
    const server = new CodexAppServer({
      profile,
      binary: config.binary ?? this.options.binary,
      codexHome: config.codexHome,
      env: this.options.env,
      requestTimeoutMs: this.options.requestTimeoutMs,
      clientVersion: this.options.clientVersion,
      masqueradeAsCodexCli: this.options.masqueradeAsCodexCli,
      nativeBridgeBinary: this.options.nativeBridgeBinary,
      nativeBridgeCodexVersion: this.options.nativeBridgeCodexVersion
    });
    this.servers.set(profile, server);
    return server;
  }

  async remove(profile: ProfileName, signal: NodeJS.Signals = "SIGTERM"): Promise<void> {
    const server = this.servers.get(profile);
    if (!server) {
      return;
    }
    this.servers.delete(profile);
    await server.stop(signal);
  }

  async restart(profile: ProfileName): Promise<InitializeResponse> {
    const server = this.get(profile);
    await server.stop();
    return server.start();
  }

  async stopAll(signal: NodeJS.Signals = "SIGTERM"): Promise<void> {
    await Promise.all(Array.from(this.servers.values(), (server) => server.stop(signal)));
  }
}

export function parseCodexCliVersionOutput(output: string): string | undefined {
  return /(\d+\.\d+\.\d+(?:[-+][A-Za-z0-9._-]+)?)/.exec(output)?.[1];
}

export function resolveCodexTuiClientInfoVersion(codexVersionOutput: string): string {
  return sanitizeUserAgentVersionToken(parseCodexCliVersionOutput(codexVersionOutput)) ?? "";
}

function sanitizeUserAgentVersionToken(value: string | undefined): string | undefined {
  const trimmed = value?.trim();
  if (!trimmed) {
    return undefined;
  }
  return /^[A-Za-z0-9][A-Za-z0-9._+~-]*$/.test(trimmed) ? trimmed : undefined;
}

export function buildCodexAppServerSpawnOptions(
  options: Pick<SpawnOptionsWithoutStdio, "cwd" | "env">,
  platform: NodeJS.Platform = process.platform
): SpawnOptionsWithoutStdio {
  return {
    ...options,
    detached: platform !== "win32",
    windowsHide: platform === "win32",
    stdio: ["pipe", "pipe", "pipe"]
  };
}

export function createCodexAppServerProcessTreeTarget(
  child: Pick<ChildProcessWithoutNullStreams, "pid" | "kill">,
  platform: NodeJS.Platform = process.platform,
  isolatedProcessGroup = platform !== "win32"
): CodexAppServerProcessTreeTarget {
  return {
    pid: child.pid ?? 0,
    platform,
    isolatedProcessGroup,
    killChild: (signal) => child.kill(signal),
    groupSignalDelivered: false,
    signalAttempts: new Map()
  };
}

export function terminateCodexAppServerProcessTree(
  target: CodexAppServerProcessTreeTarget,
  signal: NodeJS.Signals,
  dependencies: CodexAppServerProcessTreeDependencies = {}
): Promise<boolean> {
  const existing = target.signalAttempts.get(signal);
  if (existing) {
    return existing;
  }
  const attempt = terminateCodexAppServerProcessTreeOnce(target, signal, dependencies).catch((error) => {
    target.signalAttempts.delete(signal);
    throw error;
  });
  target.signalAttempts.set(signal, attempt);
  return attempt;
}

async function terminateCodexAppServerProcessTreeOnce(
  target: CodexAppServerProcessTreeTarget,
  signal: NodeJS.Signals,
  dependencies: CodexAppServerProcessTreeDependencies
): Promise<boolean> {
  const current = dependencies.currentTarget;
  if (current && current !== target && current.pid === target.pid) {
    return false;
  }
  if (!Number.isSafeInteger(target.pid) || target.pid <= 1 || target.pid === process.pid) {
    return false;
  }

  if (target.platform === "win32") {
    try {
      await (dependencies.killWindowsTree ?? killWindowsProcessTree)(target.pid, signal);
      return true;
    } catch (error) {
      if (isMissingProcessError(error)) {
        return true;
      }
      try {
        return target.killChild(signal);
      } catch (childError) {
        if (isMissingProcessError(childError)) {
          return true;
        }
        throw error;
      }
    }
  }

  if (!target.isolatedProcessGroup) {
    try {
      return target.killChild(signal);
    } catch (error) {
      if (isMissingProcessError(error)) {
        return true;
      }
      throw error;
    }
  }

  try {
    (dependencies.killProcess ?? process.kill)(-target.pid, signal);
    target.groupSignalDelivered = true;
    return true;
  } catch (error) {
    if (isMissingProcessError(error)) {
      return true;
    }
    // Darwin returns EPERM for a process-group kill when any group member is
    // unsignalable, even though signalable members still receive the signal.
    // Only accept that partial-success result for a SIGKILL escalation after
    // this isolated group was previously reached successfully. An initial
    // EPERM remains an error so an unrelated or polluted PGID is never trusted.
    if (
      target.platform === "darwin" &&
      signal === "SIGKILL" &&
      target.groupSignalDelivered &&
      isPermissionError(error)
    ) {
      return true;
    }
    throw error;
  }
}

async function killWindowsProcessTree(pid: number, signal: NodeJS.Signals): Promise<void> {
  const args = ["/PID", String(pid), "/T"];
  if (signal === "SIGKILL") {
    args.push("/F");
  }
  const result = await execa("taskkill", args, {
    reject: false,
    timeout: 5_000,
    windowsHide: true
  });
  if (result.exitCode === 0 || result.exitCode === 128) {
    return;
  }
  throw new Error(result.stderr.trim() || `taskkill exited with code ${result.exitCode ?? "unknown"}`);
}

function isMissingProcessError(error: unknown): boolean {
  return typeof error === "object" && error !== null && "code" in error && error.code === "ESRCH";
}

function isPermissionError(error: unknown): boolean {
  return typeof error === "object" && error !== null && "code" in error && error.code === "EPERM";
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function hasExited(child: ChildProcessWithoutNullStreams): boolean {
  return child.exitCode !== null || child.signalCode !== null;
}

function waitForChildExit(child: ChildProcessWithoutNullStreams, timeoutMs: number): Promise<boolean> {
  if (hasExited(child)) {
    return Promise.resolve(true);
  }

  return new Promise((resolve) => {
    const timeout = setTimeout(() => {
      cleanup();
      resolve(false);
    }, timeoutMs);
    timeout.unref?.();

    const onExit = (): void => {
      cleanup();
      resolve(true);
    };
    const cleanup = (): void => {
      clearTimeout(timeout);
      child.off("exit", onExit);
    };

    child.once("exit", onExit);
  });
}

export function buildCodexAppServerEnv(codexHome: string, source: NodeJS.ProcessEnv = process.env): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = {};
  for (const [key, value] of Object.entries(source)) {
    if (value !== undefined) {
      env[key] = value;
    }
  }

  env.PATH = codexChildPath(env.PATH ?? env.Path);
  env.CODEX_HOME = path.resolve(codexHome);
  env.NO_COLOR = source.NO_COLOR ?? "1";
  return env;
}

function defaultPath(): string {
  if (process.platform === "win32") {
    return process.env.PATH ?? process.env.Path ?? "";
  }
  return ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"].join(":");
}

function codexChildPath(sourcePath: string | undefined): string {
  const nodeBinDir = path.dirname(process.execPath);
  const entries = [nodeBinDir, ...(sourcePath ?? defaultPath()).split(path.delimiter)].filter(Boolean);
  return [...new Set(entries)].join(path.delimiter);
}
