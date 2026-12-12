import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { lazy, Suspense, useCallback, useEffect, useId, useMemo, useRef, useState, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { containsComposingInput, isCompositionKey, observeInputComposition } from "./composition";
import messages from "./messages.json";
import { 合并子Agent状态, 合并远端活动, updateLive, type LiveEvent, type LiveApproval, type LiveState, type SubagentEvent,
  type 执行活动, type 远端活动记录, type 远端活动页 } from "./live";
import { reviewField } from "./review";
import { SettingsPage, settingsPages, type SettingsPage as SettingsCategory } from "./SettingsPage";
import { settingsPaint, settingsTiming } from "./settingsTiming";
import { Icon } from "./Icon";
import { TitleBarButtons, TitleBarMenu, useTitleBarLayout } from "./TitleBar";
import { ComposerAdd } from "./ComposerAdd";
import { 消息提交提示, 消息输入框 } from "./消息输入框";
import { 上下文菜单区域, use上下文菜单, 复制上下文文本 } from "./上下文菜单";
import { ComposerModel, 读取模型目录, type ModelChoice } from "./ComposerModel";
import { SessionGoalBar, type GoalChange, type SessionGoal } from "./SessionGoal";
import { SessionPlan, type PlanProgress } from "./SessionPlan";
import { ProviderFailure, type ProviderProblem } from "./ProviderFailure";
import { ProjectPicker, projectName } from "./ProjectPicker";
import { ProjectActions, ProjectMenuDialog } from "./ProjectActions";
import { AssistantWorkspace } from "./AssistantWorkspace";
import { NetworkWorkspace, 会话活动列表 } from "./NetworkWorkspace";
import { LanFirstUse } from "./NetworkSettings";
import { SourceControl } from "./SourceControl";
import { SubagentPanel } from "./SubagentPanel";
import { 使用侧栏偏好, 侧栏分隔条 } from "./工作台侧栏";
import { 按活动分组, 会话活动组 } from "./会话执行活动";
import { Markdown内容 } from "./Markdown内容";
import { 会话工作区, 新建会话工作区 } from "./会话工作区";
import { SettingsSelect } from "./SettingsSelect";
import type { ProjectRepositories } from "./ReviewPanel";
import { useAppearance, useShowReadyWindow, type Locale, type SessionPermission } from "./theme";
import { DialogActions, PlatformUX, showConfirmation } from "./DialogActions";
import { absoluteProjectPath, desktopPlatform, elevationPresentation, sessionPermissionModes, 去重项目路径, 项目路径显示, 项目路径标识, type DesktopPlatform } from "./platformUx";
import { ElevationSetupDialog } from "./NativeSudoDiagnostics";
import "./style.css";

const ReviewPanel = lazy(() => import("./ReviewPanel"));

type Labels = typeof messages["en-US"];
type ChatScope = { mode: "personalAssistant" } | { mode: "project"; directory: string };
type ResumeTarget = { provider: string; model: string; receiver: string; binding: string; fork: boolean };
type ReconnectResult = { status: "confirm"; target: ResumeTarget } | { status: "connected"; history: History; branch_title: string | null };
type ChatSummary = { id: string; preview: string; status: string | null };
type ChatPage = { sessions: ChatSummary[]; next_cursor: string | null };
type DraftAttachment = { id: number; name: string; path: string };
type PlanTarget = { threadId: string; turnId: string; itemId: string };
type TurnDraft = { text: string; attachmentIds: number[]; model: ModelChoice | null; plan: boolean; executePlan: PlanTarget | null };
type RunningTurn = {
  chat: History;
  scope: ChatScope | null;
  preview: string;
  turnId: string | null;
  started: boolean;
  live: LiveState;
  planProgress: PlanProgress | null;
  subagents: ReadonlyMap<string, SubagentEvent>;
  stopRequested: boolean;
  stopFailed: boolean;
  stopUnavailable: boolean;
  approval: LiveApproval | null;
  approvalSubmitting: boolean;
  approvalFailed: boolean;
};
type AttachmentError = "attachmentLimit" | "attachmentStorageLimit" | "attachmentTooLarge" | "attachmentUnsupported" | "attachmentUnavailable";
type History = { id: string; status: string | null; recovered_turn_status: string | null; recovered_draft_matches: boolean;
  can_send: boolean; permission?: SessionPermission | null; preserve_draft: boolean; model_settings: ModelChoice | null; model_selection_applied: boolean | null;
  planning: boolean; executable_plan: PlanTarget | null; subagent_events?: SubagentEvent[];
  entries: { kind: string; text: string; activity?: 执行活动; plan_target?: PlanTarget; problem?: ProviderProblem; attachments?: { name: string; text: string }[] }[] };
function readSettingsRoute(): SettingsCategory | null {
  const path = location.hash;
  if (path === "#/settings") return "appearance";
  const page = path.slice("#/settings/".length);
  return path.startsWith("#/settings/") ? settingsPages.find(item => item === page) ?? null : null;
}

function 项目存储键(配置域: string): string {
  return 配置域 === "default" ? "twinny.projects" : "twinny.projects." + 配置域;
}

function 读取项目列表(配置域: string, 平台: DesktopPlatform): string[] {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(项目存储键(配置域)) ?? "[]");
    return Array.isArray(value) ? value.filter(path => typeof path === "string" && absoluteProjectPath(path, 平台)) : [];
  } catch { return []; }
}

function 保存项目列表(配置域: string, 项目: string[]) {
  try { localStorage.setItem(项目存储键(配置域), JSON.stringify(项目)); }
  catch { /* 当前窗口仍保留项目。 */ }
}

function 读取项目标记(配置域: string): Map<string, string | null> {
  const 标记 = new Map<string, string | null>();
  try {
    const 已存: unknown = JSON.parse(localStorage.getItem(项目存储键(配置域) + ".metadata") ?? "[]");
    if (Array.isArray(已存)) {
      for (const 项 of 已存) {
        if (Array.isArray(项) && typeof 项[0] === "string" && (项[1] === null || typeof 项[1] === "string")) {
          标记.set(项[0], 项[1]);
        }
      }
    }
  } catch { /* 无有效标记时使用项目目录名。 */ }
  return 标记;
}

function SessionRow({ title, current, running, busy, labels, open, stop }: {
  title: string; current: boolean; running: boolean; busy: boolean; labels: Labels;
  open: () => void; stop?: () => Promise<void>;
}) {
  const menu = use上下文菜单<HTMLButtonElement>((_, text) => [
    { label: text.openSession, run: open, disabled: busy },
    { label: text.copy, run: () => 复制上下文文本(title) },
    ...(stop ? [{ label: labels.stopTurn, run: stop }] : []),
  ]);
  return <li><button type="button" className="session" title={title}
    aria-current={current ? "true" : undefined} aria-disabled={busy || undefined} aria-haspopup="menu"
    onContextMenu={menu.onContextMenu} onKeyDown={menu.onKeyDown} onClick={() => { if (!busy) open(); }}>
    {title}{running && <span className="sr-only"> {labels.turnRunning}</span>}
  </button></li>;
}

function Composer({ 文案: t, 草稿, 更新草稿, 操作中, 正在打开, 支持发送, 发送受限, 新聊天, 首条提示, children: 工具区, 发送, 输入框, 停止, 等待停止, attachments, goalMode, selectGoal, cancelGoal, planMode, selectPlan, cancelPlan, reconnect }: {
  文案: Labels; 草稿: string; 更新草稿: (新草稿: string) => void; 操作中: boolean;
  正在打开: boolean; 支持发送: boolean; 发送受限: boolean; 新聊天: boolean; 首条提示?: string; children?: ReactNode;
  发送: () => void; 输入框: React.RefObject<HTMLTextAreaElement | null>;
  停止?: () => void; 等待停止?: boolean;
  goalMode: boolean; selectGoal?: () => void; cancelGoal: () => void;
  planMode: boolean; selectPlan?: () => void; cancelPlan: () => void;
  attachments: {
    files: DraftAttachment[]; error: AttachmentError | null;
    pick: () => void; remove: (id: number) => void;
    surface: React.RefObject<HTMLDivElement | null>;
  };
  reconnect?: { run: () => void; message?: string; action: string; cancel?: () => void };
}) {
  const 可以发送 = 支持发送 && !操作中 && !发送受限 && !!草稿.trim() && (!goalMode || [...草稿.trim()].length <= 4000);
  const 主操作名称 = 停止 ? (等待停止 ? t.stoppingTurn : t.stopTurn) : goalMode ? t.goalControl.saveGoal : t.send;
  const 提交名称 = 支持发送 && !停止 ? 主操作名称 : undefined;
  const 继续入口 = !支持发送 && reconnect && !reconnect.cancel;
  return <form className="composer" onSubmit={event => {
    event.preventDefault();
    if (!containsComposingInput(event.currentTarget) && !停止 && 可以发送) 发送();
  }}>
    <div className="composer-surface" ref={attachments.surface}>
      <消息输入框 ref={输入框} value={草稿} onChange={event => 更新草稿(event.target.value)} disabled={正在打开}
        可以提交={可以发送 && !停止} 提交名称={提交名称} 换行名称={t.composerNewLine}
        aria-label={t.prompt} aria-describedby={支持发送 ? undefined : "composer-availability"}
        placeholder={goalMode ? t.goalControl.prompt : planMode ? t.planControl.prompt : 新聊天 ? 首条提示 ?? t.firstPrompt : t.followupPrompt}
        maxLength={65536} rows={新聊天 ? 3 : 2} />
      {(goalMode || planMode) && <div className="composer-goal-mode">
        <Icon name={goalMode ? "goal" : "plan"} />
        <span>{goalMode ? t.goalControl.mode : t.planControl.mode}</span>
        <button type="button" className="quiet-button attachment-remove" aria-label={goalMode ? t.goalControl.leave : t.planControl.leave}
          title={goalMode ? t.goalControl.leave : t.planControl.leave} disabled={操作中} onClick={goalMode ? cancelGoal : cancelPlan}><Icon name="close" /></button>
      </div>}
      {attachments.files.length > 0 && <ul className="composer-attachments" aria-label={t.attachments}>
        {attachments.files.map(file => <li className="attachment-chip" key={file.id}>
          <Icon name="attachFile" />
          <span title={file.path}>{file.name}</span>
          <button className="quiet-button attachment-remove" type="button" disabled={操作中}
            aria-label={t.removeAttachment.replace("{name}", file.name)} title={t.removeAttachment.replace("{name}", file.name)}
            onClick={() => attachments.remove(file.id)}><Icon name="close" /></button>
        </li>)}
      </ul>}
      {attachments.error && <p className="attachment-error" role="alert">{t[attachments.error]}</p>}
      <div className="composer-toolbar">
        <div className="composer-context">
          {支持发送 && <ComposerAdd label={t.composerAdd} attachmentLabel={t.attachFiles}
            disabled={操作中} pickAttachment={attachments.pick} goalLabel={t.goal} pickGoal={goalMode ? undefined : selectGoal}
            planLabel={t.planControl.mode} pickPlan={planMode ? undefined : selectPlan} />}
          {工具区}
        </div>
        {继续入口 ? <button type="button" className="quiet-button" disabled={操作中} onClick={reconnect.run}>{reconnect.action}</button>
          : <消息提交提示 提交名称={提交名称} 换行名称={t.composerNewLine}>
          <button className="primary-button composer-action" type={停止 ? "button" : "submit"}
            disabled={停止 ? 等待停止 : !可以发送} aria-label={主操作名称} title={停止 ? 主操作名称 : undefined} onClick={停止}>
            <Icon name={停止 ? "stop" : goalMode ? "goal" : "send"} />
          </button>
        </消息提交提示>}
      </div>
    </div>
    {!支持发送 && <div className="composer-status" id="composer-availability" hidden={!!继续入口 && !reconnect.message}>
      {(reconnect?.message || !reconnect) && <span role="status">{reconnect?.message ?? t.sendUnavailable}</span>}
      {reconnect?.cancel && <div className="composer-resume-actions">
        <DialogActions dangerous focusDismiss
          confirm={{ label: reconnect.action, disabled: 操作中, run: reconnect.run }}
          dismiss={{ label: t.cancelResumeChat, disabled: 操作中, run: reconnect.cancel }} />
      </div>}
    </div>}
  </form>;
}

function QuitConfirmation({ labels, dismiss }: { labels: Labels; dismiss: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const waiting = useRef(false);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState(false);
  const title = useId();
  const details = useId();
  useEffect(() => { showConfirmation(dialog.current); }, []);

  async function decide(accepted: boolean) {
    if (waiting.current) return;
    waiting.current = true;
    setBusy(true);
    try {
      await invoke("respond_to_quit", { accepted });
      dialog.current?.close();
      dismiss();
    } catch {
      waiting.current = false;
      setBusy(false);
      if (accepted) setProblem(true);
      else { dialog.current?.close(); dismiss(); }
    }
  }

  return <dialog className="project-picker-dialog" ref={dialog} aria-labelledby={title} aria-describedby={details}
    onCancel={event => { event.preventDefault(); void decide(false); }}>
    <h2 id={title}>{labels.nativeMenu.quit}</h2>
    <p id={details}>{labels.nativeMenu.quitActive}</p>
    {problem && <p role="alert">{labels.nativeMenuUnavailable}</p>}
    <DialogActions dangerous
      confirm={{ label: labels.nativeMenu.quit, disabled: busy, run: () => void decide(true) }}
      dismiss={{ label: labels.nativeMenu.cancelQuit, disabled: busy, run: () => void decide(false) }} />
  </dialog>;
}

function App() {
  const [canSend, setCanSend] = useState(false);
  const [platform, setPlatform] = useState<DesktopPlatform>("other");
  const [授权引导, 显示授权引导] = useState(false);
  const [quitConfirmation, setQuitConfirmation] = useState(false);
  const [settingsPage, setSettingsPage] = useState<SettingsCategory | null>(readSettingsRoute);
  const settingsReturn = useRef<HTMLElement | null>(null);
  const [hostReady, setHostReady] = useState(false);
  const [integratedTitleBar, setIntegratedTitleBar] = useState(false);
  const [workbenchMenu, setWorkbenchMenu] = useState(false);
  const titleBar = useTitleBarLayout(integratedTitleBar);
  const [menuError, setMenuError] = useState<"nativeMenuUnavailable" | "hostUnavailable" | "menuFailed" | null>(null);
  const [窄窗口, 设置窄窗口] = useState(() => window.matchMedia("(max-width: 720px)").matches);
  const [紧凑详情, 设置紧凑详情] = useState(() => window.matchMedia("(max-width: 999px)").matches);
  const [窄窗导航展开, 设置窄窗导航展开] = useState(false);
  const [窄窗详情展开, 设置窄窗详情展开] = useState(false);
  const [导航展开, 保存导航展开] = 使用侧栏偏好<boolean>("navigation.open", true);
  const [详情展开, 保存详情展开] = 使用侧栏偏好<boolean>("details.open", true);
  const [导航宽度, 保存导航宽度] = 使用侧栏偏好<number>("navigation.width", 248);
  const [详情宽度, 保存详情宽度] = 使用侧栏偏好<number>("details.width", 320);
  const navigationVisible = 窄窗口 ? 窄窗导航展开 : 导航展开;
  function setNavigationVisible(展开: boolean) {
    if (窄窗口) 设置窄窗导航展开(展开);
    else 保存导航展开(展开);
  }
  function 设置详情展开(展开: boolean) {
    if (紧凑详情) 设置窄窗详情展开(展开);
    else 保存详情展开(展开);
  }
  const [reviewVisible, setReviewVisible] = useState(false);
  useEffect(() => {
    const 导航断点 = window.matchMedia("(max-width: 720px)");
    const 详情断点 = window.matchMedia("(max-width: 999px)");
    function 同步侧栏(event: MediaQueryListEvent) {
      设置窄窗口(event.matches);
      设置窄窗导航展开(false);
    }
    function 同步详情(event: MediaQueryListEvent) {
      设置紧凑详情(event.matches);
      设置窄窗详情展开(false);
    }
    导航断点.addEventListener("change", 同步侧栏);
    详情断点.addEventListener("change", 同步详情);
    return () => {
      导航断点.removeEventListener("change", 同步侧栏);
      详情断点.removeEventListener("change", 同步详情);
    };
  }, []);
  const { appearance, unavailable, locale, labels: t } = useAppearance();
  useShowReadyWindow(hostReady && (!!appearance || unavailable));
  function routeToSettings(page: SettingsCategory | null) {
    window.history.replaceState(null, "", page ? "#/settings/" + page : location.pathname + location.search);
    setSettingsPage(page);
  }

  function openSettings(page: SettingsCategory = "appearance") {
    if (document.querySelector("dialog:modal")) return;
    if (!settingsPage) {
      settingsReturn.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      settingsTiming("settings-click");
      settingsPaint("settings-feedback");
    }
    routeToSettings(page);
  }

  function returnToWorkbench() {
    routeToSettings(null);
    requestAnimationFrame(() => {
      const previous = settingsReturn.current;
      for (const 控件 of [previous, promptInput.current, 设置入口.current]) {
        if (!控件?.isConnected) continue;
        控件.focus({ preventScroll: true });
        if (document.activeElement === 控件) break;
      }
    });
  }
  const 设置入口 = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    const update = () => setSettingsPage(readSettingsRoute());
    window.addEventListener("hashchange", update);
    return () => window.removeEventListener("hashchange", update);
  }, []);
  const [networkOpen, setNetworkOpen] = useState(false);
  const [sourceOpen, setSourceOpen] = useState(false);
  const [networkSidebar, setNetworkSidebar] = useState<HTMLDivElement | null>(null);
  const [sessions, setSessions] = useState<ChatSummary[] | null>(null);
  const [loadingSessions, setLoadingSessions] = useState(false);
  const [sessionError, setSessionError] = useState<"assistantPermissionUnavailable" | "assistantSandboxNotReady" | "projectSandboxNotReady" | "projectPermissionUnavailable" | "directoryMissing" | "directoryDenied" | "directoryInvalid" | "directoryUnavailable" | "directoryExists" | "projectDefaultUnavailable" | "sessionFailed" | "openProjectFailed" | "createChatFailed" | null>(null);
  const 清除沙箱提示 = useCallback(() => setSessionError(错误 =>
    错误 === "projectSandboxNotReady" || 错误 === "assistantSandboxNotReady" ? null : 错误), []);
  const 当前配置域 = useRef<string | null>(null);
  const 当前项目列表 = useRef<string[]>([]);
  const [projects, setProjects] = useState<string[]>([]);
  const [项目标记, 设置项目标记] = useState(() => new Map<string, string | null>());
  const [项目对话框, 设置项目对话框] = useState<{ directory: string; mode: "rename" | "settings" | "remove" } | null>(null);
  const [picking, setPicking] = useState(false);
  const [等待打开启动目标, 设置等待打开启动目标] = useState(false);
  const 启动目标正在打开 = useRef(false);
  const 启动队列查询 = useRef(0);
  const [destination, setDestination] = useState("new");
  const [draftProjectName, setDraftProjectName] = useState("");
  const [draftPermission, setDraftPermission] = useState<SessionPermission | null>(null);
  const [draftProjectRoot, setDraftProjectRoot] = useState<string | null>(null);
  const [searchVisible, setSearchVisible] = useState(false);
  const [search, setSearch] = useState("");
  const searchInput = useRef<HTMLInputElement>(null);
  useEffect(() => { if (searchVisible) searchInput.current?.focus(); }, [searchVisible]);
  const [query, setQuery] = useState("");
  const [正在组合搜索, 设置正在组合搜索] = useState(false);
  const 会话列表请求 = useRef(0);
  const [archived, setArchived] = useState(false);
  const [scope, setScope] = useState<ChatScope | null>(null);
  const 会话列表视图 = useRef({ scope, query, archived });
  会话列表视图.current = { scope, query, archived };
  const 会话列表工作 = useRef<{ active: boolean; next: {
    target: ChatScope; cursor: string | null; term: string; fromArchive: boolean; generation: number;
  } | null }>({ active: false, next: null });
  const project = scope?.mode === "project" ? scope.directory : null;
  const [reviewTarget, setReviewTarget] = useState<{ project: string; repositories: ProjectRepositories } | null>(null);
  const repositories = reviewTarget && reviewTarget.project === project ? reviewTarget.repositories : null;
  const [仓库刷新, 刷新仓库] = useState(0);
  const [reviewLookupFailed, setReviewLookupFailed] = useState<string | null>(null);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [history, setHistory] = useState<History | null>(null);
  const [modelOverride, setModelOverride] = useState<{ context: string; choice: ModelChoice } | null>(null);
  const [modelProblem, setModelProblem] = useState<"changed" | "unavailable" | "unconfirmed" | null>(null);
  const modelContext = JSON.stringify([history?.id, scope, destination, draftProjectRoot, appearance?.projectRoot]);
  const modelSelection = modelOverride?.context === modelContext ? modelOverride.choice : null;
  const [historyError, setHistoryError] = useState(false);
  const [只读历史状态, 设置只读历史状态] = useState<{ id: string; 版本: string; 加载中: boolean } | null>(null);
  const [正在创建会话, 设置正在创建会话] = useState(false);
  const [正在打开历史, 设置正在打开历史] = useState(false);
  const 正在核验会话 = useRef(new Map<string, Promise<History>>());
  const 正在恢复会话 = useRef(new Map<string, Promise<ReconnectResult>>());
  const [, 刷新会话后台状态] = useState(0);
  const 正在恢复当前会话 = !!history && 正在恢复会话.current.has(history.id);
  const opening = 正在创建会话 || 正在打开历史 || 正在恢复当前会话
    || (!!history && 正在核验会话.current.has(history.id));
  const [resumeProblem, setResumeProblem] = useState<"resumeProviderChanged" | "resumeProviderModelRequired" | "resumeForkPending" | "resumeForkQueue" | "resumeForkAttachments" | "resumeForkUnsupported" | "resumeUnverifiedFork" | "resumeEndpointUnverified" | "resumeGoalActive" | "resumeFailed" | null>(null);
  const [resumeTarget, setResumeTarget] = useState<ResumeTarget | null>(null);
  const [forkedChat, setForkedChat] = useState<string | null>(null);
  const [trayStatus, setTrayStatus] = useState(false);
  const conversationStream = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!trayStatus) return;
    const timeout = window.setTimeout(() => setTrayStatus(false), 4500);
    return () => window.clearTimeout(timeout);
  }, [trayStatus]);
  const [prompt, setPrompt] = useState("");
  const [欢迎序号, 设置欢迎序号] = useState(() => Math.floor(Math.random() * t.welcome.length));
  const promptInput = useRef<HTMLTextAreaElement>(null);
  const modelTrigger = useRef<HTMLButtonElement>(null);
  const 待核验发送 = useRef(new Map<string, TurnDraft>());
  const 当前待核验草稿 = useRef<TurnDraft | null>(null);
  const selectedChat = useRef<string | null>(null);
  const 打开会话代次 = useRef(0);
  const 正在打开的历史 = useRef(new Map<string, Promise<{
    state: string; revision: string; history?: History;
  }>>());
  const 只读历史代次 = useRef(0);
  const 只读历史请求 = useRef(new Map<string, { 键: string; 结果: Promise<History> }>());
  const 已读会话修订 = useRef<{ id: string; revision: string } | null>(null);
  const 本地会话代数 = useRef(new Map<string, number>());
  const 正在读取历史 = useRef(new Map<string, {
    版本: string; 本地代数: number; 结果: Promise<History>;
  }>());
  const [draftAttachments, setDraftAttachments] = useState<DraftAttachment[]>([]);
  const 恢复草稿 = useRef(new Map<string, { text: string; attachments: DraftAttachment[] }>());
  const [attachmentError, setAttachmentError] = useState<AttachmentError | null>(null);
  const [attaching, setAttaching] = useState(false);
  const pendingAttachment = useRef(false);
  const composerSurface = useRef<HTMLDivElement>(null);
  const [turnError, setTurnError] = useState<"sendUnavailable" | "assistantPermissionChanged" | "approvalUnhandled" | "turnUnknown" | "turnBusy" | "turnFailed" | null>(null);
  const runningTurns = useRef(new Map<string, RunningTurn>());
  const [, setRunningVersion] = useState(0);
  const pendingPermissions = useRef(new Map<string, SessionPermission>());
  const applyingPermissions = useRef(new Set<string>());
  const [permissionProblems, setPermissionProblems] = useState<Record<string, "unavailable" | "unconfirmed" | "unsupported">>({});
  const visiblePermissionProblem = history ? permissionProblems[history.id] : undefined;
  const visiblePendingPermission = history ? pendingPermissions.current.get(history.id) : undefined;
  const visiblePermissionApplying = !!history && applyingPermissions.current.has(history.id);
  const visibleTurn = history && runningTurns.current.get(history.id);
  const 子Agent历史 = history?.subagent_events;
  const 子Agent状态 = useMemo(() => 合并子Agent状态(new Map(), 子Agent历史 ?? []), [子Agent历史]);
  const 当前子Agent = visibleTurn?.subagents ?? 子Agent状态;
  const 显示子Agent = !sourceOpen && !!history && 当前子Agent.size > 0;
  const 可用详情 = !networkOpen && (显示子Agent || !!project && reviewVisible);
  const 显示详情 = 可用详情 && (紧凑详情 ? 窄窗详情展开 : 详情展开);
  const 活动轮次 = visibleTurn?.turnId ?? null;
  const 停止已请求 = visibleTurn?.stopRequested ?? false;
  const 停止失败 = visibleTurn?.stopFailed ?? false;
  const 停止不可重试 = visibleTurn?.stopUnavailable ?? false;
  const 待审批 = visibleTurn?.approval ?? null;
  const 提交审批中 = visibleTurn?.approvalSubmitting ?? false;
  const 审批失败 = visibleTurn?.approvalFailed ?? false;

  const [lastLive, setLive] = useState<LiveState>({ status: "", items: {} });
  const live = visibleTurn?.live ?? lastLive;
  const 历史条目 = history?.entries;
  const 历史分组 = useMemo(() => 按活动分组(历史条目 ?? [], 条目 => 条目.activity), [历史条目]);
  const [goal, setGoal] = useState<SessionGoal | null>(null);
  const [goalState, setGoalState] = useState<"idle" | "loading" | "loaded" | "error">("idle");
  const [goalMode, setGoalMode] = useState(false);
  const [planMode, setPlanMode] = useState(false);
  const [lastPlanProgress, setPlanProgress] = useState<PlanProgress | null>(null);
  const planProgress = visibleTurn ? visibleTurn.planProgress : lastPlanProgress;
  const [planProblem, setPlanProblem] = useState<"unavailable" | "changed" | null>(null);
  const [goalProblem, setGoalProblem] = useState<"changed" | "unconfirmed" | "attachments" | "readTimedOut" | "writerUnavailable" | null>(null);
  const 目标保存中 = useRef(new Set<string>());
  const [, 刷新目标保存状态] = useState(0);
  const goalSaving = !!history && 目标保存中.current.has(history.id);
  const goalRequest = useRef(0);
  const 导航锁定 = 正在创建会话 || picking || attaching || !!visibleTurn && !visibleTurn.started;
  const busy = opening || 导航锁定 || goalSaving;
  const composerBusy = busy || !!visibleTurn || visiblePermissionApplying;
  const sessionRows = [...(sessions ?? [])];
  if (scope && !archived && !query) {
    for (const turn of runningTurns.current.values()) {
      const sameScope = scope.mode === "project"
        ? turn.scope?.mode === "project" && turn.scope.directory === scope.directory
        : turn.scope?.mode === "personalAssistant";
      if (sameScope && !sessionRows.some(chat => chat.id === turn.chat.id)) {
        sessionRows.unshift({ id: turn.chat.id, preview: turn.preview, status: null });
      }
    }
  }
  function reportAttachmentError(error: unknown) {
    setAttachmentError(error === "attachmentLimit" || error === "attachmentStorageLimit" || error === "attachmentTooLarge" ||
      error === "attachmentUnsupported" ? error : "attachmentUnavailable");
  }
  function addDraftAttachments(files: DraftAttachment[]) {
    setDraftAttachments(current => [...current, ...files.filter(file => !current.some(existing => existing.id === file.id))]);
  }
  async function editAttachments(action: () => Promise<void>) {
    if (busy || pendingAttachment.current) return;
    当前待核验草稿.current = null;
    pendingAttachment.current = true;
    setAttaching(true);
    setAttachmentError(null);
    try { await action(); }
    catch (error) { reportAttachmentError(error); }
    finally {
      pendingAttachment.current = false;
      setAttaching(false);
    }
  }
  function discardDraftAttachments(ids: number[], id = selectedChat.current) {
    if (!ids.length) return;
    setDraftAttachments(current => current.filter(file => !ids.includes(file.id)));
    void invoke("remove_attachments", { ids }).catch(error => {
      if (selectedChat.current === id) reportAttachmentError(error);
    });
  }
  function 清除已接收的恢复草稿(id: string, draft: TurnDraft) {
    const 留存 = 恢复草稿.current.get(id);
    if (留存) {
      const text = 留存.text === draft.text ? "" : 留存.text;
      const attachments = 留存.attachments.filter(file => !draft.attachmentIds.includes(file.id));
      if (text || attachments.length) 恢复草稿.current.set(id, { text, attachments });
      else 恢复草稿.current.delete(id);
    }
    discardDraftAttachments(draft.attachmentIds, id);
  }
  const attachmentControls = {
    files: draftAttachments, error: attachmentError, surface: composerSurface,
    pick: () => void editAttachments(async () => {
      addDraftAttachments(await invoke<DraftAttachment[]>("pick_attachments", {
        title: t.attachFiles, existing: draftAttachments.map(file => file.id),
      }));
    }),
    remove: (id: number) => void editAttachments(async () => {
      await invoke("remove_attachments", { ids: [id] });
      setDraftAttachments(current => current.filter(file => file.id !== id));
      promptInput.current?.focus();
    }),
  };
  const acceptDrop = useRef<(drop: { id: number; x: number; y: number }) => void>(() => {});
  acceptDrop.current = ({ id, x, y }) => {
    if (!(history ? history.can_send : canSend) || (窄窗口 && navigationVisible) ||
        !composerSurface.current?.contains(document.elementFromPoint(x, y))) return;
    void editAttachments(async () => {
      addDraftAttachments(await invoke<DraftAttachment[]>("attach_drop", {
        id, existing: draftAttachments.map(file => file.id),
      }));
    });
  };
  useEffect(() => {
    const subscription = listen<{ id: number; x: number; y: number }>("twinny:attachment-drop", event => acceptDrop.current(event.payload));
    return () => { void subscription.then(unlisten => unlisten(), () => undefined); };
  }, []);
  async function refreshGoal(id: string) {
    if (selectedChat.current !== id) return;
    const request = ++goalRequest.current;
    const 仍在读取 = () => selectedChat.current === id && request === goalRequest.current;
    setGoalState("loading");
    try {
      const value = await invoke<SessionGoal | null>("read_goal", { id });
      if (仍在读取()) {
        setGoal(value);
        setGoalState("loaded");
      }
    } catch { if (仍在读取()) setGoalState("error"); }
  }
  const goalChat = history?.id;
  useEffect(() => {
    if (goalChat && !目标保存中.current.has(goalChat)) void refreshGoal(goalChat);
    return () => { goalRequest.current++; };
  }, [goalChat]);
  async function changeGoal(id: string, change: GoalChange) {
    if (selectedChat.current !== id || 目标保存中.current.has(id)) return false;
    目标保存中.current.add(id);
    刷新目标保存状态(版本 => 版本 + 1);
    setGoalProblem(null);
    ++goalRequest.current;
    try {
      const result = await invoke<SessionGoal | null>("manage_goal", { id, change });
      if (selectedChat.current === id) {
        setGoal(result);
        setGoalState("loaded");
      }
      return true;
    } catch (error) {
      if (selectedChat.current === id) {
        setGoalProblem(error === "goal_changed" ? "changed" : error === "goal_read_timed_out" ? "readTimedOut"
          : error === "goal_writer_unavailable" ? "writerUnavailable" : "unconfirmed");
      }
      if (error === "goal_connection_lost" || error === "goal_read_timed_out" || error === "goal_writer_unavailable") {
        setHistory(current => current?.id === id ? { ...current, can_send: false } : current);
      }
      await refreshGoal(id);
      return false;
    } finally {
      目标保存中.current.delete(id);
      刷新目标保存状态(版本 => 版本 + 1);
    }
  }
  async function saveDraftGoal(id: string, objective: string) {
    if (draftAttachments.length) {
      setGoalProblem("attachments");
      return;
    }
    const 代次 = 打开会话代次.current;
    if (await changeGoal(id, { kind: "create", objective })
      && selectedChat.current === id && 打开会话代次.current === 代次) {
      setPrompt(current => current === objective ? "" : current);
      setGoalMode(false);
      promptInput.current?.focus();
    }
  }
  function chooseGoalMode() {
    setPlanMode(false);
    setGoalMode(true);
    setGoalProblem(null);
    if (history && goalState === "error") void refreshGoal(history.id);
    promptInput.current?.focus();
  }
  function choosePlanMode() {
    setGoalMode(false);
    setPlanMode(true);
    setPlanProblem(null);
    promptInput.current?.focus();
  }
  function cancelGoalMode() {
    setGoalMode(false);
    setGoalProblem(null);
    promptInput.current?.focus();
  }
  const 已自动复核 = useRef<string | null>(null);
  useEffect(() => {
    if (turnError !== "turnUnknown" && turnError !== "approvalUnhandled") {
      已自动复核.current = null;
      return;
    }
    if (!history || opening || runningTurns.current.has(history.id) || 已自动复核.current === history.id) return;
    已自动复核.current = history.id;
    void recoverTurn();
  }, [history?.id, opening, turnError, visibleTurn]);

  async function recoverTurn() {
    if (!history || opening) return;
    const id = history.id;
    if (正在核验会话.current.has(id)) return;
    const 打开代次 = 打开会话代次.current;
    const 仍为当前会话 = () => selectedChat.current === id && 打开会话代次.current === 打开代次;
    const draft = 待核验发送.current.get(id) ?? null;
    const 已在读取 = 只读历史请求.current.get(id)?.结果;
    const 核验 = (async () => {
      await 已在读取?.catch(() => undefined);
      return invoke<History>("recover_turn", { id, draft });
    })();
    正在核验会话.current.set(id, 核验);
    刷新会话后台状态(版本 => 版本 + 1);
    try {
      const 已核验 = await 核验;
      if (待核验发送.current.get(id) === draft) 待核验发送.current.delete(id);
      if (draft && 已核验.recovered_draft_matches && (!仍为当前会话() || 当前待核验草稿.current === draft)) {
        清除已接收的恢复草稿(id, draft);
        if (仍为当前会话() && 当前待核验草稿.current === draft) {
          当前待核验草稿.current = null;
          setPrompt(草稿 => 草稿 === draft.text ? "" : 草稿);
        }
      }
      if (!仍为当前会话()) return;
      清除只读历史状态();
      setHistory(已核验);
      setLive({ status: "", items: {} });
      setTurnError(null);
    }
    catch { if (仍为当前会话()) setTurnError("turnUnknown"); }
    finally {
      正在核验会话.current.delete(id);
      刷新会话后台状态(版本 => 版本 + 1);
    }
  }
  function updateRunningTurn(id: string, update: (turn: RunningTurn) => RunningTurn) {
    const turn = runningTurns.current.get(id);
    if (!turn) return;
    const 更新 = update(turn);
    if (更新 === turn) return;
    runningTurns.current.set(id, 更新);
    setRunningVersion(version => version + 1);
  }

  async function 停止当前轮次(聊天: string, 轮次: string) {
    const turn = runningTurns.current.get(聊天);
    if (turn?.turnId !== 轮次 || turn.stopRequested) return;
    updateRunningTurn(聊天, current => ({ ...current, stopFailed: false, stopRequested: true }));
    try {
      await invoke("interrupt_turn", { id: 聊天, turnId: 轮次 });
    } catch {
      updateRunningTurn(聊天, current => current.turnId === 轮次
        ? { ...current, stopRequested: false, stopFailed: true } : current);
    }
  }

  async function 提交审批(决定: "accept" | "decline" | "cancel") {
    if (!history) return;
    const id = history.id;
    const turn = runningTurns.current.get(id);
    if (!turn?.turnId || !turn.approval || turn.approvalSubmitting) return;
    const turnId = turn.turnId;
    const requestId = turn.approval.request_id;
    updateRunningTurn(id, current => ({ ...current, approvalFailed: false, approvalSubmitting: true }));
    try {
      await invoke("respond_to_approval", { id, turnId, requestId, decision: 决定 });
    } catch {
      updateRunningTurn(id, current => current.turnId === turnId && current.approval?.request_id === requestId
        ? { ...current, approvalFailed: true, approvalSubmitting: false } : current);
    }
  }

  async function applySessionPermission(id: string, permission: SessionPermission) {
    if (applyingPermissions.current.has(id)) return;
    本地会话代数.current.set(id, (本地会话代数.current.get(id) ?? 0) + 1);
    applyingPermissions.current.add(id);
    pendingPermissions.current.set(id, permission);
    setRunningVersion(version => version + 1);
    try {
      const actual = await invoke<SessionPermission>("update_session_permission", { id, permission });
      pendingPermissions.current.delete(id);
      setHistory(chat => chat?.id === id ? { ...chat, permission: actual } : chat);
      setPermissionProblems(previous => {
        const next = { ...previous };
        delete next[id];
        return next;
      });
    } catch (error) {
      const problem = error === "permission_unsupported" ? "unsupported"
        : error === "permission_unconfirmed" || error === "permission_rejected" ? "unconfirmed" : "unavailable";
      setPermissionProblems(previous => ({ ...previous, [id]: problem }));
      if (problem === "unconfirmed") setHistory(chat => chat?.id === id ? { ...chat, permission: null } : chat);
    } finally {
      applyingPermissions.current.delete(id);
      setRunningVersion(version => version + 1);
    }
  }

  async function sendTurn(chat: History, text: string, 新聊天范围?: ChatScope, executePlan: PlanTarget | null = null) {
    if (!chat.can_send || !text.trim() || runningTurns.current.has(chat.id) || pendingAttachment.current
      || 正在核验会话.current.has(chat.id) || 目标保存中.current.has(chat.id)
      || applyingPermissions.current.has(chat.id) || pendingPermissions.current.has(chat.id)
      || permissionProblems[chat.id] === "unconfirmed") return;
    const draft: TurnDraft = { text, attachmentIds: executePlan ? [] : draftAttachments.map(file => file.id), model: 新聊天范围 ? null : modelSelection,
      plan: !executePlan && planMode, executePlan };
    if (selectedChat.current === chat.id) 当前待核验草稿.current = executePlan ? null : draft;
    setPlanProgress(null);
    setPlanProblem(null);
    setModelProblem(null);
    setTurnError(null);
    setLive({ status: "", items: {} });
    本地会话代数.current.set(chat.id, (本地会话代数.current.get(chat.id) ?? 0) + 1);
    runningTurns.current.set(chat.id, {
      chat, scope: 新聊天范围 ?? scope, preview: text, turnId: null, started: false, live: { status: "", items: {} }, planProgress: null,
      subagents: 合并子Agent状态(new Map(), chat.subagent_events ?? []), stopRequested: false, stopFailed: false, stopUnavailable: false,
      approval: null, approvalSubmitting: false, approvalFailed: false,
    });
    setRunningVersion(version => version + 1);

    const onEvent = new Channel<LiveEvent>();
    let activeTurn = "";
    let settled = false;
    let canApplyPermission = false;
    onEvent.onmessage = event => {
      if (settled || event.thread_id !== chat.id) return;
      if (event.kind === "running" && !activeTurn) {
        activeTurn = event.turn_id;
        if (executePlan && selectedChat.current === chat.id) setPlanMode(false);
      }
      if (!activeTurn || event.turn_id !== activeTurn) return;
      updateRunningTurn(chat.id, current => {
        if (event.kind === "subagents") {
          const 状态 = 合并子Agent状态(current.subagents, event.subagents ?? []);
          return 状态 === current.subagents ? current : { ...current, subagents: 状态 };
        }
        const next = {
          ...current,
          live: updateLive(current.live, event, { running: "turnRunning", approval: "approvalPending", completed: "", failed: "turnExecutionFailed", interrupted: "turnInterrupted" }),
        };
        if (event.kind === "running") {
          next.started = true;
          next.turnId = event.turn_id;
        }
        if (event.kind === "plan_progress" && event.plan) next.planProgress = event.plan;
        if (event.kind === "approval" && event.approval) {
          next.approval = event.approval;
          next.approvalFailed = false;
        }
        if (event.kind === "terminal" || event.kind === "approval_resolved") {
          next.approval = null;
          next.approvalSubmitting = false;
          next.approvalFailed = false;
        }
        if (event.kind === "terminal") {
          next.turnId = null;
          next.stopRequested = false;
          next.stopFailed = false;
        } else if (event.kind === "interrupt_rejected") {
          next.stopUnavailable = true;
          next.stopRequested = false;
          next.stopFailed = true;
        }
        return next;
      });
    };
    try {
      const updated = await invoke<History>("send_turn", { id: chat.id, draft, onEvent });
      canApplyPermission = updated.can_send;
      const 当前 = 会话列表视图.current;
      const 本轮范围 = 新聊天范围 ?? scope;
      if (当前.scope && JSON.stringify(当前.scope) === JSON.stringify(本轮范围)) {
        void refreshSessions(当前.scope, null, 当前.query, 当前.archived);
      }
      if (!updated.preserve_draft && !executePlan) {
        清除已接收的恢复草稿(chat.id, draft);
      }
      if (selectedChat.current !== chat.id) return;
      setHistory(updated);
      setPlanMode(updated.planning);
      setPlanProgress(updated.executable_plan ? null : runningTurns.current.get(chat.id)?.planProgress ?? null);
      if (updated.model_selection_applied === false) setModelProblem("unconfirmed");
      if (draft.model && updated.model_settings) setModelOverride(null);
      void refreshGoal(chat.id);
      if (!updated.preserve_draft && !executePlan) {
        setPrompt(current => current === text ? "" : current);
      }
      const status = runningTurns.current.get(chat.id)?.live.status ?? "";
      setLive({ items: {}, status: status === "turnExecutionFailed" && updated.entries.at(-1)?.problem ? "" : status });
    } catch (error) {
      const 状态 = (error === "resume_guard_unavailable" || error === "project_in_use") ? "sendUnavailable" : error === "assistant_permission_changed" ? "assistantPermissionChanged" : error === "turn_busy" ? "turnBusy" : error === "approval_unhandled" ? "approvalUnhandled" : error === "result_unknown" || error === "cleanup_failed" ? "turnUnknown" : "turnFailed";
      if (状态 === "approvalUnhandled" || 状态 === "turnUnknown") 待核验发送.current.set(chat.id, draft);
      if (selectedChat.current !== chat.id) return;
      if (error === "resume_guard_unavailable") {
        setHistory(目前 => 目前?.id === chat.id ? { ...目前, can_send: false } : 目前);
        setResumeProblem("resumeFailed");
        return;
      }
      if (error === "plan_unavailable" || error === "plan_changed") {
        setPlanProblem(error === "plan_changed" ? "changed" : "unavailable");
        return;
      }
      if (error === "modelListUnavailable" || error === "modelSelectionChanged") {
        setModelProblem(error === "modelListUnavailable" ? "unavailable" : "changed");
        return;
      }
      if (error === "attachmentLimit" || error === "attachmentUnavailable") {
        reportAttachmentError(error);
        return;
      }
      const 已见活动 = 状态 === "turnUnknown" || 状态 === "approvalUnhandled" ? runningTurns.current.get(chat.id)?.live.items : undefined;
      setLive({ status: "", items: Object.fromEntries(Object.entries(已见活动 ?? {}).map(([键, 条目]) =>
        [键, typeof 条目 !== "string" && 条目.status === "running" ? { ...条目, status: "unknown" as const } : 条目])) });
      setTurnError(状态);
    } finally {
      settled = true;
      runningTurns.current.delete(chat.id);
      const permission = pendingPermissions.current.get(chat.id);
      if (permission) {
        if (canApplyPermission) void applySessionPermission(chat.id, permission);
        else setPermissionProblems(previous => ({ ...previous, [chat.id]: "unavailable" }));
      }
      setRunningVersion(version => version + 1);
    }
  }
  function 清除只读历史状态() {
    ++只读历史代次.current;
    设置只读历史状态(null);
  }

  function 读取只读历史(id: string, 版本: string) {
    const 代次 = ++只读历史代次.current;
    const 本地代数 = 本地会话代数.current.get(id) ?? 0;
    const 键 = JSON.stringify([id, 版本, 本地代数]);
    const 仍在查看 = () => selectedChat.current === id && 只读历史代次.current === 代次
      && (本地会话代数.current.get(id) ?? 0) === 本地代数;
    const 旧请求 = 只读历史请求.current.get(id);
    let 结果 = 旧请求?.键 === 键 ? 旧请求.结果 : undefined;
    if (!结果) {
      const 核验 = 正在核验会话.current.get(id);
      const 本次读取 = Promise.resolve().then(async () => {
        if (核验) {
          const 已核验 = await 核验.catch(() => null);
          if (已核验) return 已核验;
        }
        await 旧请求?.结果.catch(() => undefined);
        // A new view may attach to this same read while it is queued.
        // Only a different read or a local write invalidates the request.
        if (只读历史请求.current.get(id)?.结果 !== 本次读取
          || (本地会话代数.current.get(id) ?? 0) !== 本地代数) throw new Error("history_request_superseded");
        return invoke<History>("resume_session", { id, readOnly: true });
      });
      结果 = 本次读取;
      只读历史请求.current.set(id, { 键, 结果 });
      const 清除 = () => {
        if (只读历史请求.current.get(id)?.结果 === 结果) 只读历史请求.current.delete(id);
      };
      void 结果.then(清除, 清除);
    }
    设置只读历史状态({ id, 版本, 加载中: true });
    void 结果.then(持久历史 => {
      if (!仍在查看()) return;
      设置只读历史状态(null);
      setHistory(之前 => 之前?.id === id && !之前.entries.length && !之前.can_send ? 持久历史 : 之前);
    }, () => {
      if (仍在查看()) 设置只读历史状态({ id, 版本, 加载中: false });
    });
  }

  async function openSession(id: string) {
    if (导航锁定 || (selectedChat.current === id && (
      正在打开的历史.current.has(id) || 正在核验会话.current.has(id)
      || 正在恢复会话.current.has(id) || 目标保存中.current.has(id)
    ))) return;
    const 已保留 = history?.id !== id && 保留离开的恢复草稿();
    待恢复发送.current = null;
    const 代次 = ++打开会话代次.current;
    const 仍在打开 = () => selectedChat.current === id && 打开会话代次.current === 代次;
    selectedChat.current = id;
    清除只读历史状态();
    setPlanMode(false); setPlanProgress(null); setPlanProblem(null);
    setResumeProblem(null);
    setResumeTarget(null);
    setGoalMode(false);
    setGoalProblem(null);
    setModelProblem(null);
    goalRequest.current++; setGoal(null); setGoalState("idle");
    if (history?.id !== id) {
      const 草稿 = 待核验发送.current.get(id) ?? null;
      const 留存 = 恢复草稿.current.get(id);
      当前待核验草稿.current = 草稿;
      setPrompt(留存?.text ?? 草稿?.text ?? "");
      if (!已保留) discardDraftAttachments(draftAttachments.map(file => file.id));
      setDraftAttachments(留存?.attachments ?? []);
      setAttachmentError(null);
    }
    setHistory(null);
    setHistoryError(false);
    setTurnError(null);
    setLive({ status: "", items: {} });
    const visible = runningTurns.current.get(id);
    if (visible) {
      setHistory(visible.chat);
      设置正在打开历史(false);
      return;
    }
    设置正在打开历史(true);
    let 请求 = 正在打开的历史.current.get(id);
    if (!请求) {
      const 现有操作 = 正在恢复会话.current.get(id) ?? 正在核验会话.current.get(id);
      请求 = (async () => {
        await 现有操作?.catch(() => undefined);
        const 快照 = await invoke<{ state: string; revision: (string | null)[] }>("turn_state", { id });
        if (快照.state !== "ready") return { state: 快照.state, revision: JSON.stringify([快照.state, 快照.revision]) };
        return { state: 快照.state, revision: JSON.stringify(快照.revision), history: await invoke<History>("resume_session", { id }) };
      })();
      正在打开的历史.current.set(id, 请求);
      const 清除 = () => { 正在打开的历史.current.delete(id); };
      void 请求.then(清除, 清除);
    }
    try {
      const 快照 = await 请求;
      if (!仍在打开()) return;
      if (快照.history) {
        已读会话修订.current = { id, revision: 快照.revision };
        setHistory(快照.history);
      }
      else {
        setHistory({ id, status: null, recovered_turn_status: null, recovered_draft_matches: false, can_send: false,
          preserve_draft: false, model_settings: null, model_selection_applied: null, planning: false, executable_plan: null, entries: [] });
        setTurnError(快照.state === "unknown" ? "turnUnknown" : "turnBusy");
        // 轮次锁只限制写入。会话历史仍可读，读取期间也可开始观察其他进程的活动。
        读取只读历史(id, 快照.revision);
      }
    }
    catch { if (仍在打开()) setHistoryError(true); }
    finally { if (仍在打开()) 设置正在打开历史(false); }
  }
  type 本机运行组合 = { provider: string; model: string; reasoningEffort: string };
  type 本机活动 = { 会话: string; 轮次: string; 记录: 远端活动记录; 模型: ModelChoice | null };
  const [本机接收活动, 保存本机接收活动] = useState<本机活动 | null>(null);
  const 会话更新 = useMemo(() => [历史条目, live.items, 待审批, 本机接收活动], [历史条目, live.items, 待审批, 本机接收活动]);
  const 本机活动游标 = useRef<本机活动 | null>(null);
  const 观察会话编号 = history?.id;
  const 待刷新会话历史 = turnError === "turnBusy" || turnError === "turnUnknown";
  useEffect(() => {
    if (!观察会话编号 || opening || goalSaving || networkOpen || sourceOpen || settingsPage !== null) return;
    const id = 观察会话编号;
    let 仍在观察 = true;
    let 已见运行 = 待刷新会话历史;
    let 定时器: number | undefined;
    const 当前会话 = () => 仍在观察 && selectedChat.current === id
      && !runningTurns.current.has(id) && !applyingPermissions.current.has(id) && !目标保存中.current.has(id);
    async function 观察() {
      let 观察间隔 = 2500;
      try {
        if (!当前会话()) return;
        const { state: 状态, revision } = await invoke<{ state: string; revision: (string | null)[] }>("turn_state", { id });
        if (!当前会话()) return;
        const 版本 = JSON.stringify(revision);
        const 已读 = 已读会话修订.current;
        if (状态 === "busy") {
          已见运行 = true;
          setTurnError(之前 => 之前 ?? "turnBusy");
          观察间隔 = 900;
          const 已见 = 本机活动游标.current?.会话 === id ? 本机活动游标.current : null;
          const 结果 = await invoke<
            { state: "absent" | "unchanged" }
            | { state: "updated"; snapshot: {
              sessionId: string; turnId: string; page: 远端活动页; runtimeSelection?: 本机运行组合;
            } }
          >("local_agent_activity", { id, turnId: 已见?.轮次 ?? null, cursor: 已见?.记录.游标 ?? 0, runtimeConfirmed: !!已见?.模型 });
          if (!当前会话()) return;
          if (结果.state === "absent") {
            if (本机活动游标.current?.会话 === id) {
              本机活动游标.current = null;
              保存本机接收活动(null);
            }
          } else if (结果.state === "updated" && 结果.snapshot.sessionId === id) {
            const { turnId: 轮次, page: 页, runtimeSelection: 运行组合 } = 结果.snapshot;
            const 范围 = JSON.stringify([id, 轮次]);
            const 现有 = 已见?.记录.范围 === 范围 ? 已见.记录
              : { 范围, 游标: 0, 缺失: false, 条目: new Map(), 待衔接: new Set<string>() };
            if (页.nextCursor < 现有.游标) return;
            const 活动: 本机活动 = {
              会话: id, 轮次, 记录: 合并远端活动(现有, 页),
              模型: 运行组合 ? { provider: 运行组合.provider, model: 运行组合.model, effort: 运行组合.reasoningEffort } : null,
            };
            本机活动游标.current = 活动;
            保存本机接收活动(活动);
          }
        } else if (状态 === "unknown") {
          已见运行 = true;
          if (本机活动游标.current?.会话 === id) {
            本机活动游标.current = null;
            保存本机接收活动(null);
          }
          setTurnError(之前 => 之前 === null || 之前 === "turnBusy" ? "turnUnknown" : 之前);
        } else if (状态 === "ready" && (已见运行 || (已读?.id === id && 已读.revision !== 版本))) {
          const 本地代数 = 本地会话代数.current.get(id) ?? 0;
          let 读取 = 正在读取历史.current.get(id);
          if (读取 && (读取.版本 !== 版本 || 读取.本地代数 !== 本地代数)) return;
          if (!读取) {
            const 结果 = invoke<History>("refresh_session_history", { id, revision });
            读取 = { 版本, 本地代数, 结果 };
            正在读取历史.current.set(id, 读取);
            const 清除 = () => {
              if (正在读取历史.current.get(id)?.结果 === 结果) 正在读取历史.current.delete(id);
            };
            void 结果.then(清除, 清除);
          }
          const 已保存 = await 读取.结果;
          if (!当前会话() || (本地会话代数.current.get(id) ?? 0) !== 读取.本地代数) return;
          已见运行 = false;
          if (本机活动游标.current?.会话 === id) {
            本机活动游标.current = null;
            保存本机接收活动(null);
          }
          已读会话修订.current = { id, revision: 版本 };
          清除只读历史状态();
          setHistory(之前 => 之前?.id === id ? 已保存 : 之前);
          setTurnError(之前 => 之前 === "turnBusy" || 之前 === "turnUnknown" ? null : 之前);
        } else if (状态 === "ready" && 已读?.id !== id) {
          已读会话修订.current = { id, revision: 版本 };
        }
      } catch {
        // 瞬时读盘失败保留当前界面，下一次观察继续核验执行状态。
      } finally {
        if (仍在观察) 定时器 = window.setTimeout(() => void 观察(), 观察间隔);
      }
    }
    void 观察();
    return () => { 仍在观察 = false; window.clearTimeout(定时器); };
  }, [观察会话编号, 待刷新会话历史, opening, goalSaving, networkOpen, sourceOpen, settingsPage]);

  const 待恢复发送 = useRef<{ id: string; text: string } | null>(null);
  function 保留离开的恢复草稿() {
    const id = history?.id;
    if (!id || selectedChat.current !== id || (!正在恢复会话.current.has(id) && !正在核验会话.current.has(id)
      && !resumeTarget && !resumeProblem && !恢复草稿.current.has(id))) return false;
    if (prompt || draftAttachments.length) 恢复草稿.current.set(id, { text: prompt, attachments: draftAttachments });
    else 恢复草稿.current.delete(id);
    return true;
  }

  async function reconnectChat(直接发送?: string) {
    if (!history || !scope || busy || history.can_send || 正在恢复会话.current.has(history.id)) return;
    const id = history.id;
    const 代次 = 打开会话代次.current;
    const 仍在会话 = () => selectedChat.current === id && 打开会话代次.current === 代次;
    const confirmed = resumeTarget;
    if (直接发送) 待恢复发送.current = { id, text: 直接发送 };
    const 草稿 = 待恢复发送.current?.id === id ? 待恢复发送.current : null;
    setResumeProblem(null);
    setResumeTarget(null);
    const 恢复 = invoke<ReconnectResult>("reconnect_session", { id, scope, confirmed, locale });
    正在恢复会话.current.set(id, 恢复);
    刷新会话后台状态(版本 => 版本 + 1);
    try {
      const reconnected = await 恢复;
      if (!仍在会话()) {
        const 列表 = 会话列表视图.current;
        if (reconnected.status === "connected" && reconnected.branch_title && 列表.scope
          && JSON.stringify(列表.scope) === JSON.stringify(scope)) {
          void refreshSessions(列表.scope, null, 列表.query, 列表.archived);
        }
        return;
      }
      if (reconnected.status === "confirm") {
        setResumeTarget(reconnected.target);
        return;
      }
      selectedChat.current = reconnected.history.id;
      setHistory(current => current?.id === id ? reconnected.history : current);
      setPlanMode(reconnected.history.planning);
      if (reconnected.branch_title) {
        const branch = reconnected.history;
        const preview = reconnected.branch_title;
        const 留存 = 恢复草稿.current.get(id);
        if (留存 && branch.id !== id) {
          恢复草稿.current.set(branch.id, 留存);
          恢复草稿.current.delete(id);
        }
        setSessions(current => [{ id: branch.id, preview, status: branch.status },
          ...(current ?? []).filter(chat => chat.id !== branch.id)]);
        setForkedChat(branch.id);
      }
      setTurnError(null);
      if (草稿 && 待恢复发送.current === 草稿) {
        待恢复发送.current = null;
        if (reconnected.history.id === id && !reconnected.history.planning) {
          void sendTurn(reconnected.history, 草稿.text);
        }
      }
      requestAnimationFrame(() => {
        if (selectedChat.current === reconnected.history.id && 打开会话代次.current === 代次) promptInput.current?.focus();
      });
    } catch (error) {
      if (!仍在会话()) return;
      if (草稿 && 待恢复发送.current === 草稿) 待恢复发送.current = null;
      if (error === "turn_busy") setTurnError("turnBusy");
      else if (error === "result_unknown" || error === "cleanup_failed") setTurnError("turnUnknown");
      else if (error === "resume_provider_changed") setResumeProblem("resumeProviderChanged");
      else if (error === "resume_provider_model_required") setResumeProblem("resumeProviderModelRequired");
      else if (error === "resume_fork_pending" || error === "resume_fork_empty") setResumeProblem("resumeForkPending");
      else if (error === "resume_fork_queue") setResumeProblem("resumeForkQueue");
      else if (error === "resume_fork_attachments") setResumeProblem("resumeForkAttachments");
      else if (error === "resume_fork_unsupported") setResumeProblem("resumeForkUnsupported");
      else if (error === "resume_unverified_fork") setResumeProblem("resumeUnverifiedFork");
      else if (error === "resume_endpoint_unverified") setResumeProblem("resumeEndpointUnverified");
      else if (error === "resume_goal_active") setResumeProblem("resumeGoalActive");
      else setResumeProblem("resumeFailed");
    } finally {
      正在恢复会话.current.delete(id);
      刷新会话后台状态(版本 => 版本 + 1);
    }
  }
  function clearChat(保留草稿 = false) {
    const 已保留 = !保留草稿 && 保留离开的恢复草稿();
    待恢复发送.current = null;
    ++打开会话代次.current;
    清除只读历史状态();
    if (!保留草稿) setPlanMode(false);
    setPlanProgress(null); setPlanProblem(null);
    setResumeProblem(null);
    setResumeTarget(null);
    if (!保留草稿) setGoalMode(false);
    setGoalProblem(null);
    setModelProblem(null);
    ++goalRequest.current;
    selectedChat.current = null;
    当前待核验草稿.current = null;
    设置正在创建会话(false);
    设置正在打开历史(false);
    setHistory(null);
    setHistoryError(false);
    setDraftPermission(null);
    if (!保留草稿) {
      setPrompt("");
      if (已保留) setDraftAttachments([]);
      else discardDraftAttachments(draftAttachments.map(file => file.id));
      setAttachmentError(null);
    }
    setTurnError(null);
    setLive({ status: "", items: {} });
    setGoal(null);
    setGoalState("idle");
  }

  function chatError(error: unknown, fallback: "sessionFailed" | "openProjectFailed" | "createChatFailed") {
    switch (error) {
      case "assistant_permission_unavailable": return "assistantPermissionUnavailable";
      case "assistant_sandbox_not_ready": return "assistantSandboxNotReady";
      case "project_sandbox_not_ready": return "projectSandboxNotReady";
      case "project_permission_unavailable": return "projectPermissionUnavailable";
      case "directory_missing": return "directoryMissing";
      case "directory_denied": return "directoryDenied";
      case "directory_invalid": return "directoryInvalid";
      case "directory_exists": return "directoryExists";
      case "project_default_unavailable": return "projectDefaultUnavailable";
      case "working_directory_unavailable": return "directoryUnavailable";
      default: return fallback;
    }
  }

  async function refreshSessions(target: ChatScope, cursor: string | null = null, term = query, fromArchive = archived) {
    const 工作 = 会话列表工作.current;
    if (cursor && 工作.active) return;
    工作.next = { target, cursor, term, fromArchive, generation: ++会话列表请求.current };
    setLoadingSessions(true);
    setSessionError(null);
    if (!cursor) { setSessions(null); setNextCursor(null); }
    if (工作.active) return;
    工作.active = true;
    try {
      while (工作.next) {
        const { target, cursor, term, fromArchive, generation } = 工作.next;
        工作.next = null;
        try {
          const page = await invoke<ChatPage>("scoped_chats", { scope: target, cursor, search: term || null, archived: fromArchive });
          if (generation !== 会话列表请求.current) continue;
          setSessions(previous => {
            if (!cursor || !previous) return page.sessions;
            const 已加载 = new Set(previous.map(会话 => 会话.id));
            return [...previous, ...page.sessions.filter(会话 => !已加载.has(会话.id))];
          });
          setNextCursor(page.next_cursor === cursor ? null : page.next_cursor);
        } catch (error) {
          if (generation === 会话列表请求.current) setSessionError(chatError(error, "sessionFailed"));
        }
      }
    } finally {
      工作.active = false;
      setLoadingSessions(false);
    }
  }

  useEffect(() => {
    if (!scope || 正在组合搜索 || search.trim() === query) return;
    const 定时器 = window.setTimeout(() => {
      const 关键词 = search.trim();
      setQuery(关键词);
      void refreshSessions(scope, null, 关键词, archived);
    }, 180);
    return () => window.clearTimeout(定时器);
  }, [scope, search, query, archived, 正在组合搜索]);

  function openScope(target: ChatScope, 保留草稿 = false, 读取列表 = true) {
    setNetworkOpen(false);
    if (target.mode === "personalAssistant") setSourceOpen(false);
    clearChat(保留草稿);
    ++会话列表请求.current;
    会话列表工作.current.next = null;
    setLoadingSessions(false);
    setSearchVisible(false);
    设置正在组合搜索(false);
    setSearch("");
    setQuery("");
    setArchived(false);
    setScope(target);
    setSessions(null);
    setNextCursor(null);
    if (读取列表) void refreshSessions(target, null, "", false);
  }

  function rememberProject(directory: string) {
    const 配置域 = 当前配置域.current;
    const 新项目列表 = 去重项目路径([directory, ...当前项目列表.current], platform);
    当前项目列表.current = 新项目列表;
    setProjects(新项目列表);
    if (配置域) 保存项目列表(配置域, 新项目列表);
    if (配置域 && 项目标记.get(项目路径标识(directory, platform)) === null) 保存项目标记(directory, "");
  }

  function 项目显示名称(directory: string) {
    return 项目标记.get(项目路径标识(directory, platform)) || projectName(directory);
  }

  function 保存项目标记(directory: string, 标记: string | null) {
    const 配置域 = 当前配置域.current;
    if (!配置域) throw new Error("profile_unavailable");
    const 下一版 = new Map(项目标记);
    const pathKey = 项目路径标识(directory, platform);
    if (标记 === "") 下一版.delete(pathKey);
    else 下一版.set(pathKey, 标记);
    localStorage.setItem(项目存储键(配置域) + ".metadata", JSON.stringify([...下一版]));
    设置项目标记(下一版);
  }

  function 从项目列表移除(directory: string) {
    保存项目标记(directory, null);
    const 保留 = 当前项目列表.current.filter(项目 => 项目 !== directory);
    当前项目列表.current = 保留;
    setProjects(保留);
    if (当前配置域.current) 保存项目列表(当前配置域.current, 保留);
    if (!scope && destination === `project:${directory}`) setDestination("new");
  }

  function showNewChat() {
    if (导航锁定) return;
    const 间隔 = 1 + Math.floor(Math.random() * (t.welcome.length - 1));
    设置欢迎序号(上次 => (上次 + 间隔) % t.welcome.length);
    setNetworkOpen(false);
    setSourceOpen(false);
    clearChat();
    ++会话列表请求.current;
    会话列表工作.current.next = null;
    setLoadingSessions(false);
    setScope(null);
    setSessionError(null);
    setDestination("new");
    setSearchVisible(false);
    setDraftProjectName("");
    setDraftPermission(null);
    setDraftProjectRoot(null);
    promptInput.current?.focus();
  }

  async function chooseProjectRoot() {
    if (busy) return null;
    setPicking(true);
    try {
      return await invoke<string | null>("pick_project_parent", { title: t.projectStorage.choose });
    } finally {
      setPicking(false);
    }
  }

  async function startNewChat() {
    if (busy || !canSend || !prompt.trim() || pendingAttachment.current) return;
    if (goalMode && draftAttachments.length) {
      setGoalProblem("attachments");
      return;
    }
    设置正在创建会话(true);
    setModelProblem(null);
    setSessionError(null);
    try {
      let target = scope;
      if (!target) {
        const directory = destination === "new" ? await invoke<string>("allocate_project", {
          parent: draftProjectRoot,
          name: draftProjectName.trim() || null,
        }) : destination.slice("project:".length);
        rememberProject(directory);
        setDestination(`project:${directory}`);
        target = { mode: "project", directory };
      }
      const chat = await invoke<History>("new_chat", {
        scope: target, model: modelSelection,
        permission: target.mode === "project" ? draftPermission : null,
      });
      setDraftPermission(null);
      openScope(target, true, goalMode);
      selectedChat.current = chat.id;
      setHistory(chat);
      if (goalMode) {
        const 新会话范围 = target;
        const 代次 = 打开会话代次.current;
        void saveDraftGoal(chat.id, prompt).finally(() => {
          if (打开会话代次.current === 代次) void refreshSessions(新会话范围, null, "", false);
        });
      } else void sendTurn(chat, prompt, target);
    } catch (error) {
      if (error === "modelListUnavailable" || error === "modelSelectionChanged") {
        setModelProblem(error === "modelListUnavailable" ? "unavailable" : "changed");
      } else setSessionError(chatError(error, "createChatFailed"));
    } finally {
      设置正在创建会话(false);
    }
  }

  async function pickProject(forDraft = false) {
    if (导航锁定 || (forDraft && opening)) return;
    setPicking(true);
    setSessionError(null);
    try {
      const directory = await invoke<string | null>("pick_project", { title: t.openProject });
      if (!directory) return;
      rememberProject(directory);
      if (forDraft) {
        clearChat(true);
        setScope(null);
        setDestination("project:" + directory);
      } else {
        openScope({ mode: "project", directory });
      }
    } catch (error) {
      setSessionError(chatError(error, "openProjectFailed"));
    } finally {
      setPicking(false);
    }
  }

  async function refreshLaunchQueue() {
    const 序号 = ++启动队列查询.current;
    try {
      const 有待处理 = await invoke<boolean>("launch_pending");
      if (序号 === 启动队列查询.current) 设置等待打开启动目标(有待处理);
    } catch {
      if (序号 === 启动队列查询.current) 设置等待打开启动目标(false);
    }
  }

  async function openLaunchTarget() {
    if (busy || 活动轮次 || 启动目标正在打开.current) return;
    启动目标正在打开.current = true;
    setPicking(true);
    try {
      const target = await invoke<{ directory: string; attachments: DraftAttachment[]; attachment_error: AttachmentError | null } | null>(
        "open_launch_target", { existing: draftAttachments.map(file => file.id) },
      );
      if (!target) return;
      rememberProject(target.directory);
      setDestination("project:" + target.directory);
      openScope({ mode: "project", directory: target.directory }, true);
      if (target.attachments.length) {
        addDraftAttachments(target.attachments);
        promptInput.current?.focus();
      }
      if (target.attachment_error) reportAttachmentError(target.attachment_error);
    } catch (error) {
      setSessionError(chatError(error, "openProjectFailed"));
    } finally {
      await refreshLaunchQueue();
      启动目标正在打开.current = false;
      setPicking(false);
    }
  }

  useEffect(() => {
    let active = true;
    const subscription = listen("twinny:launch-target", () => { if (active) void refreshLaunchQueue(); });
    void subscription.then(() => { if (active) void refreshLaunchQueue(); }, () => undefined);
    return () => {
      active = false;
      启动队列查询.current++;
      void subscription.then(unlisten => unlisten(), () => undefined);
    };
  }, []);

  useEffect(() => {
    if (hostReady && 等待打开启动目标 && !busy && !活动轮次 && !prompt && !draftAttachments.length) void openLaunchTarget();
  }, [hostReady, 等待打开启动目标, busy, 活动轮次, prompt, draftAttachments.length]);

  useEffect(() => {
    setReviewLookupFailed(null);
    if (!project || !reviewVisible || networkOpen) { setReviewTarget(null); return; }
    let active = true;
    invoke<ProjectRepositories>("project_repositories", { workspace: project }).then(items => {
      if (active) setReviewTarget({ project, repositories: items });
    }, () => {
      if (!active) return;
      setReviewTarget(null);
      setReviewLookupFailed(project);
    });
    return () => { active = false; };
  }, [project, reviewVisible, networkOpen, 仓库刷新]);

  useEffect(() => {
    let active = true;
    void invoke<{ can_send: boolean; integrated_title_bar: boolean; workbench_menu: boolean; platform: string;
      profile: string; imported_projects: string[] }>("desktop_info").then(
      value => {
        if (!active) return;
        setCanSend(value.can_send);
        setIntegratedTitleBar(value.integrated_title_bar);
        setWorkbenchMenu(value.workbench_menu);
        const 当前平台 = desktopPlatform(value.platform);
        setPlatform(当前平台);
        const 待保存项目 = 当前项目列表.current;
        当前配置域.current = value.profile;
        const 标记 = 读取项目标记(value.profile);
        设置项目标记(标记);
        当前项目列表.current = 去重项目路径(
          [...待保存项目, ...读取项目列表(value.profile, 当前平台), ...value.imported_projects]
            .filter(directory => 标记.get(项目路径标识(directory, 当前平台)) !== null), 当前平台,
        );
        setProjects(当前项目列表.current);
        if (待保存项目.length) 保存项目列表(value.profile, 当前项目列表.current);
      },
      () => { if (active) setMenuError("hostUnavailable"); },
    ).finally(() => { if (active) setHostReady(true); });
    return () => { active = false; };
  }, []);

  const menuActions = useRef({ openSettings, pickProject, showNewChat, showAssistant: () => {}, showRunning: () => {} });
  useEffect(() => {
    menuActions.current = {
      openSettings, pickProject, showNewChat,
      showAssistant: () => { if (!导航锁定) openScope({ mode: "personalAssistant" }); },
      showRunning: () => {
        setTrayStatus(!活动轮次);
        if (活动轮次) conversationStream.current?.focus();
      }
    };
  });
  useEffect(() => {
    let active = true;
    const subscription = listen<string>("twinny:native-menu", event => {
      if (!active) return;
      if (event.payload === "about") menuActions.current.openSettings("about");
      if (event.payload === "settings" || event.payload === "tray-settings") menuActions.current.openSettings();
      if (event.payload === "quit-confirm") setQuitConfirmation(true);
      if (event.payload === "open-project") void menuActions.current.pickProject();
      if (event.payload === "tray-new") menuActions.current.showNewChat();
      if (event.payload === "tray-assistant") menuActions.current.showAssistant();
      if (event.payload === "tray-running") menuActions.current.showRunning();
    });
    void subscription.then(() => active ? invoke("configure_native_menu", { locale }) : undefined)
      .catch(() => { if (active) setMenuError("menuFailed"); });
    return () => {
      active = false;
      void subscription.then(unlisten => unlisten(), () => undefined);
    };
  }, [locale]);

  const navigationTrigger = useRef<HTMLButtonElement>(null);
  const 左侧栏 = useRef<HTMLElement>(null);
  const 详情开关 = useRef<HTMLButtonElement>(null);
  const reviewPanel = useRef<HTMLElement>(null);
  const 审查返回 = useRef<HTMLElement | null>(null);
  function 关闭审查() {
    setReviewVisible(false);
    requestAnimationFrame(() => {
      for (const 控件 of [审查返回.current, 详情开关.current, navigationTrigger.current]) {
        控件?.focus({ preventScroll: true });
        if (document.activeElement === 控件) break;
      }
    });
  }
  function toggleProjectReview() {
    if (reviewVisible && 显示详情) {
      setReviewVisible(false);
      return;
    }
    审查返回.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    if (窄窗口) setNavigationVisible(false);
    setReviewVisible(true);
    设置详情展开(true);
    requestAnimationFrame(() => reviewPanel.current?.focus());
  }
  const session = history && sessions?.find(chat => chat.id === history.id);
  const chatTitle = session?.preview || t.sessionUntitled;
  const assistantHome = scope?.mode === "personalAssistant" && !history && !historyError;
  const draftTarget = project ? `project:${project}` : destination;
  const chooseDestination = (value: string) => {
    if (scope) {
      clearChat(true);
      setScope(null);
    }
    if (draftTarget !== value) setDraftPermission(null);
    setSessionError(null);
    setDestination(value);
  };
  const destinationControl = scope?.mode !== "personalAssistant" && <ProjectPicker labels={t}
    value={draftTarget} projects={projects} projectLabel={项目显示名称} busy={busy} select={chooseDestination} browse={() => void pickProject(true)}
    name={draftProjectName} root={draftProjectRoot} defaultRoot={appearance?.projectRoot ?? null}
    chooseRoot={chooseProjectRoot} save={(name, root) => {
      setDraftProjectName(name);
      setDraftProjectRoot(root);
      chooseDestination("new");
    }} />;
  const modelScope = scope ?? (destination.startsWith("project:") ?
    { mode: "project" as const, directory: destination.slice("project:".length) } : null);
  const 其他进程正在运行 = turnError === "turnBusy" && !visibleTurn && !goalSaving;
  const 当前活动模型 = 本机接收活动 && 本机接收活动.会话 === history?.id
    ? 本机接收活动.模型 : null;
  const 最近模型 = history?.model_settings ?? null;
  const 显示模型 = 其他进程正在运行 ? 当前活动模型
    ?? (最近模型 && { ...最近模型, effort: null }) : 最近模型;
  const modelControl = <ComposerModel key={modelContext}
    labels={t.composerModel} disabled={composerBusy || !(history?.can_send ?? canSend)} active={!!history}
    selection={modelSelection} triggerRef={modelTrigger} openSettings={() => openSettings("models")}
    effective={显示模型}
    load={signal => 读取模型目录({ id: history?.id ?? null, scope: modelScope, parent: draftProjectRoot }, signal)}
    select={choice => {
      setModelOverride(choice ? { context: modelContext, choice } : null);
      setModelProblem(null);
    }} />;

  const 提权界面 = elevationPresentation(platform, t.sessionPermission.elevation);
  const 权限选项 = sessionPermissionModes.map(权限 => ({
    value: 权限,
    label: 权限 === "administrator" ? 提权界面.label : t.sessionPermission[权限],
    summary: t.sessionPermission.modeDetails[权限],
    icon: 权限 === "readOnly" || 权限 === "workspaceWrite" ? "plan" as const
      : 权限 === "administrator" ? "settings" as const : "openProject" as const,
    tone: 权限 === "administrator" ? "danger" as const : 权限 === "fullAccess" ? "caution" as const : undefined,
  }));
  const draftPermissionControl = scope?.mode !== "personalAssistant" && <SettingsSelect
    id="draft-session-permission" label={t.sessionPermission.title} menuTitle={t.sessionPermission.approvalTitle} value={draftPermission ?? appearance?.newChatPermission ?? ""}
    currentLabel={draftPermission === null && appearance?.newChatPermission === "autoReview" ? t.sessionPermission.autoReview : undefined}
    disabled={!canSend || busy}
    options={权限选项}
    onChange={value => {
      if (value === "administrator") 显示授权引导(true);
      else if (value === "readOnly" || value === "workspaceWrite" || value === "fullAccess") setDraftPermission(value);
    }} />;

  function 更新草稿(文字: string) {
    待恢复发送.current = null;
    当前待核验草稿.current = null;
    setPrompt(文字);
  }
  const firstComposer = <Composer 文案={t} 草稿={prompt} 更新草稿={更新草稿} 操作中={busy} 正在打开={opening} 支持发送={canSend}
    attachments={attachmentControls} goalMode={goalMode} selectGoal={chooseGoalMode} cancelGoal={cancelGoalMode}
    planMode={planMode} selectPlan={choosePlanMode} cancelPlan={() => setPlanMode(false)}
    发送受限={false} 新聊天 首条提示={assistantHome ? t.assistantTaskPrompt : undefined}
    输入框={promptInput} 发送={() => void startNewChat()}>
    {destinationControl}
    {draftPermissionControl}
    {modelControl}
  </Composer>;

  const 可随发送恢复 = !!scope && !archived && !turnError && !resumeTarget && !resumeProblem;
  const 会话输入 = history && <>
          {goal && <SessionGoalBar key={history.id} goal={goal} labels={t} locale={locale}
            disabled={composerBusy || !!turnError} readOnly={!history.can_send} stale={goalState === "error"}
            refresh={() => void refreshGoal(history.id)}
            change={change => void changeGoal(history.id, change)} />}
          {!goal && goalMode && (goalState === "error" || goalState === "loading") && <div className="goal-load-error">
            <span role="status">{goalState === "error" ? t.goalFailed : t.goalLoading}</span>
            {goalState === "error" && <button type="button" className="quiet-button"
              onClick={() => void refreshGoal(history.id)}>{t.goalRefresh}</button>}
          </div>}
          {goal && goalMode && <p className="goal-load-error" role="status">{t.goalControl.existingDraft}</p>}
          <Composer 文案={t} 草稿={prompt} 更新草稿={更新草稿} 操作中={composerBusy} 正在打开={opening || !!visibleTurn && !visibleTurn.started} 支持发送={history.can_send || 可随发送恢复} attachments={attachmentControls}
            reconnect={scope && !archived && !history.can_send && !turnError && (resumeTarget || resumeProblem) ? {
              run: () => void reconnectChat(),
              action: resumeTarget?.fork ? t.confirmForkChat : resumeTarget ? t.confirmResumeChat : t.retryHistory,
              cancel: resumeTarget ? () => { 待恢复发送.current = null; setResumeTarget(null); promptInput.current?.focus(); } : undefined,
              message: resumeTarget ? (resumeTarget.fork ? t.resumeForkContext : t.resumeContext).replace("{provider}", resumeTarget.provider).replace("{model}", resumeTarget.model).replace("{receiver}", resumeTarget.receiver)
                : opening ? t.reconnectingChat : resumeProblem ? t[resumeProblem] : undefined,
            } : undefined}
            goalMode={goalMode} selectGoal={history.can_send && !goal && !turnError ? chooseGoalMode : undefined} cancelGoal={cancelGoalMode}
            planMode={planMode} selectPlan={!turnError && goal?.status !== "active" ? choosePlanMode : undefined} cancelPlan={() => setPlanMode(false)}
            发送受限={!!turnError || !!visiblePendingPermission || visiblePermissionProblem === "unconfirmed" || (goalMode && (!!goal || goalState !== "loaded"))} 新聊天={false} 输入框={promptInput}
            发送={() => {
              if (goalMode) void saveDraftGoal(history.id, prompt);
              else if (history.can_send) void sendTurn(history, prompt);
              else if (可随发送恢复) void reconnectChat(prompt);
            }}
            停止={活动轮次 && !停止不可重试 ? () => void 停止当前轮次(history.id, 活动轮次) : undefined} 等待停止={停止已请求}>
            {scope?.mode === "project" && history.can_send && !archived && !turnError &&
              <div className="composer-permission">
                <SettingsSelect id="active-session-permission" label={t.sessionPermission.title} menuTitle={t.sessionPermission.approvalTitle}
                  value={visiblePendingPermission ?? history.permission ?? ""} currentLabel={history.permission === "autoReview" ? t.sessionPermission.autoReview : undefined}
                  disabled={visiblePermissionApplying}
                  options={权限选项}
                  onChange={value => {
                    if (value === "administrator") { 显示授权引导(true); return; }
                    if (value !== "readOnly" && value !== "workspaceWrite" && value !== "fullAccess") return;
                    if (runningTurns.current.has(history.id)) {
                      if (value === history.permission) pendingPermissions.current.delete(history.id);
                      else pendingPermissions.current.set(history.id, value);
                      setRunningVersion(version => version + 1);
                    } else void applySessionPermission(history.id, value);
                  }} />
                {(visiblePermissionApplying || visiblePendingPermission && !visiblePermissionProblem) &&
                  <small role="status">{visiblePermissionApplying ? t.sessionPermission.applying : t.sessionPermission.afterTurn}</small>}
                {visiblePermissionProblem && <small role="alert">{t.sessionPermission[visiblePermissionProblem]}</small>}
                {visiblePermissionProblem && visiblePendingPermission && !visiblePermissionApplying && !活动轮次 &&
                  <button type="button" className="quiet-button"
                    onClick={() => void applySessionPermission(history.id, visiblePendingPermission)}>{t.retry.retry}</button>}
              </div>}
            {scope?.mode === "personalAssistant" && history.permission &&
              <span className="composer-permission" aria-label={t.sessionPermission.title}>{t.sessionPermission[history.permission]}</span>}
            {modelControl}
          </Composer>
  </>;

  return <PlatformUX.Provider value={platform}><上下文菜单区域 labels={t.contextMenu}><div className="app" onKeyDown={event => {
    if (settingsPage || event.defaultPrevented || isCompositionKey(event.nativeEvent) || event.key !== "Escape") return;
    if (窄窗口 && navigationVisible) {
      setNavigationVisible(false);
      navigationTrigger.current?.focus();
    } else if (紧凑详情 && 显示详情) {
      设置详情展开(false);
      详情开关.current?.focus();
    }
  }}>
    <header className={integratedTitleBar ? "workbench-toolbar integrated-title-bar" : "workbench-toolbar"}>
      <button type="button" ref={navigationTrigger} className="quiet-button workbench-icon" aria-label={t.sidebar} title={t.sidebar}
        aria-controls="workspace-navigation" aria-expanded={navigationVisible} disabled={settingsPage !== null}
        onClick={() => {
          if (窄窗口 && !navigationVisible) 设置窄窗详情展开(false);
          setNavigationVisible(!navigationVisible);
        }}>
        <Icon name={navigationVisible ? "sidebarClose" : "sidebarOpen"} />
      </button>
      {workbenchMenu && <TitleBarMenu labels={t.nativeMenu} openProject={() => void pickProject()}
        openSettings={openSettings}
        quit={() => void invoke("request_quit").catch(() => setMenuError("menuFailed"))}
        about={() => openSettings("about")} />}
      {integratedTitleBar && <span className="workbench-drag-region" ref={titleBar.drag} aria-hidden="true" />}
      {可用详情 && <button type="button" className="quiet-button workbench-icon 详情按钮" ref={详情开关}
        aria-label={t.subagentPanel.sidebar} title={t.subagentPanel.sidebar} aria-controls="kody-panel"
        aria-expanded={显示详情} disabled={settingsPage !== null} onClick={() => {
          if (窄窗口 && !显示详情) setNavigationVisible(false);
          设置详情展开(!显示详情);
        }}><Icon name={显示详情 ? "sidebarClose" : "sidebarOpen"} /></button>}
      {integratedTitleBar && <TitleBarButtons labels={t.titleBar}
        maximize={titleBar.maximize} onError={() => setMenuError("menuFailed")} />}
    </header>
    {menuError && <p className="workbench-alert" role="alert">{t[menuError]}</p>}
    <div className="desktop-route-body">
      <div className="workbench-route" inert={settingsPage !== null} data-inactive={settingsPage !== null || undefined}>
    {sessionError && <div className="workbench-alert">
      <span role="alert">{t[sessionError]}</span>
      {platform === "windows" && (sessionError === "projectSandboxNotReady" || sessionError === "assistantSandboxNotReady") &&
        <button type="button" className="quiet-button" onClick={() => openSettings("projects")}>{t.sessionSandboxSetup.configure}</button>}
    </div>}
    {modelProblem && <p className="workbench-alert" role="status">{t.composerModel[modelProblem]}</p>}
    {goalProblem && <p className="workbench-alert" role="status">{t.goalControl[goalProblem]}</p>}
    <main className="workbench">
      <aside id="workspace-navigation" className="workspace-navigation" ref={左侧栏}
        data-collapsed={!navigationVisible || undefined} style={!窄窗口 && navigationVisible ? { width: 导航宽度 } : undefined}>
        <div className="workspace-navigation-scroll" hidden={!navigationVisible}>
        <nav aria-label={t.workspace}>
          <button className="navigation-item icon-label" disabled={导航锁定} onClick={() => {
            showNewChat();
            if (窄窗口) setNavigationVisible(false);
          }}><Icon name="newChat" /><span className="button-label">{t.newChat}</span></button>
          <button className="navigation-item icon-label" aria-current={scope?.mode === "personalAssistant" ? "page" : undefined} disabled={导航锁定}
            onClick={() => openScope({ mode: "personalAssistant" })}>
            <Icon name="assistant" filled={scope?.mode === "personalAssistant"} />
            <span className="button-label">{t.personalAssistant}</span>
          </button>
          <button type="button" className="navigation-item icon-label" aria-current={networkOpen ? "page" : undefined}
            onClick={() => {
              setSourceOpen(false);
              setNetworkOpen(value => !value);
              if (窄窗口) setNavigationVisible(false);
            }}>
            <Icon name="设备" /><span className="button-label">{t.networkWorkspace.title}</span>
          </button>
          <button type="button" className="navigation-item icon-label" aria-current={sourceOpen ? "page" : undefined}
            onClick={() => {
              setNetworkOpen(false);
              setSourceOpen(open => !open);
              if (窄窗口) setNavigationVisible(false);
            }}>
            <Icon name="GitHub线框" /><span className="button-label">{t.sourceControl.title}</span>
          </button>
          <div ref={setNetworkSidebar} hidden={!networkOpen} />
          <div className="workspace-heading">
            <h2>{t.projects}</h2>
            <button className="quiet-button workbench-icon" aria-label={t.addProject} title={t.addProject}
              disabled={导航锁定} onClick={() => void pickProject()}><Icon name="addProject" /></button>
          </div>
          {等待打开启动目标 && <button type="button" className="navigation-item icon-label"
            disabled={busy || !!活动轮次} onClick={() => void openLaunchTarget()}>
            <Icon name="openProject" /><span className="button-label">{t.openLaunchTarget}</span>
          </button>}
          {projects.length > 0 && <ul className="project-list">{projects.map(directory =>
            <ProjectActions key={directory} name={项目显示名称(directory)} directory={项目路径显示(directory, platform)}
              selected={project === directory} labels={t.projectMenu} actionLabel={t.projectActions.replace("{project}", 项目显示名称(directory))}
              blocked={导航锁定} canEdit={!!当前配置域.current} desktopActions={platform !== "other"}
              open={() => openScope({ mode: "project", directory })}
              newChat={() => {
                showNewChat();
                setDestination(`project:${directory}`);
                if (窄窗口) setNavigationVisible(false);
              }}
              openFolder={() => invoke("open_project_location", { directory, terminal: false })}
              openTerminal={() => invoke("open_project_location", { directory, terminal: true })}
              edit={details => 设置项目对话框({ directory, mode: details ? "settings" : "rename" })}
              remove={() => 设置项目对话框({ directory, mode: "remove" })}
              review={project === directory && !networkOpen ? { label: t.review, toggle: toggleProjectReview } : undefined} />
          )}</ul>}
        </nav>
        {!networkOpen && scope && (!assistantHome || searchVisible || archived) && <div className="chat-navigation">
          <div className="workspace-heading">
            <h2>{t.sessions}</h2>
            <div className="navigation-actions">
              <button className="quiet-button workbench-icon" aria-label={t.searchChats} title={t.searchChats}
                aria-controls="chat-search" aria-expanded={searchVisible} onClick={() => setSearchVisible(!searchVisible)}><Icon name="search" /></button>
              <button className="quiet-button workbench-icon" aria-label={t.archivedChats} title={t.archivedChats}
                aria-pressed={archived} disabled={busy} onClick={() => {
                  setArchived(!archived);
                  void refreshSessions(scope, null, query, !archived);
                }}><Icon name="archive" filled={archived} /></button>
            </div>
          </div>
          <div id="chat-search" role="search" className="chat-search" hidden={!searchVisible}>
            <input ref={searchInput} type="search" value={search} maxLength={512} aria-label={t.searchChats}
              placeholder={t.searchChats} onChange={event => setSearch(event.target.value)}
              onCompositionStart={() => 设置正在组合搜索(true)} onCompositionEnd={event => {
                setSearch(event.currentTarget.value);
                设置正在组合搜索(false);
              }} />
          </div>
          {sessions && sessionRows.length === 0 && (!history || archived || query) && <p className="navigation-status">{query ? t.noSearchResults : archived ? t.noArchivedChats : t.sessionEmpty}</p>}
          {sessionRows.length > 0 && <ul className="chat-list">{sessionRows.map(chat => {
            const running = runningTurns.current.get(chat.id);
            const turn = running?.turnId;
            return <SessionRow key={chat.id} title={chat.preview || t.sessionUntitled} current={selectedChat.current === chat.id}
              running={!!running} busy={导航锁定} labels={t} open={() => {
                if (窄窗口) setNavigationVisible(false);
                setSourceOpen(false);
                void openSession(chat.id);
              }} stop={turn && !running?.stopRequested && !running?.stopUnavailable
                ? () => 停止当前轮次(chat.id, turn) : undefined} />;
          })}</ul>}
          {loadingSessions && <p className="navigation-status" role="status">{t.sessionLoading}</p>}
          {sessionError && <button className="quiet-button icon-label" disabled={busy} onClick={() => void refreshSessions(scope)}><Icon name="refresh" />{t.refresh}</button>}
          {nextCursor && <button className="quiet-button" disabled={busy} onClick={() => void refreshSessions(scope, nextCursor)}>{t.loadMore}</button>}
        </div>}
        </div>
        <div className="workspace-navigation-footer">
          <button type="button" className="navigation-item icon-label" ref={设置入口}
            aria-label={t.settings} title={navigationVisible ? undefined : t.settings} onClick={() => openSettings()}>
            <Icon name="settings" />
            {navigationVisible && <span className="button-label">{t.settings}</span>}
          </button>
        </div>
        {!窄窗口 && navigationVisible && <侧栏分隔条 侧栏={左侧栏} 方向="left" 标签={t.resizeNavigation} 保存={保存导航宽度} />}
      </aside>
      <NetworkWorkspace labels={t.networkWorkspace} 执行文案={t.executionActivity} Markdown文案={t.markdown} elevation={t.sessionPermission.elevation}
        visible={networkOpen && settingsPage === null} sidebar={networkSidebar} 换行名称={t.composerNewLine}
        未命名会话={t.sessionUntitled} 档位文案={t.composerModel.efforts} 最新消息={t.latestMessages} />
      {sourceOpen && <SourceControl key={project} directory={project} labels={t.sourceControl}
        项目执行中={[...runningTurns.current.values()].some(turn => turn.scope?.mode === "project" && turn.scope.directory === project)}
        分支变更回调={() => 刷新仓库(版本 => 版本 + 1)}
        打开工作树={工作树目录 => {
          rememberProject(工作树目录);
          openScope({ mode: "project", directory: 工作树目录 });
        }} />}
      <section className="conversation" hidden={networkOpen || sourceOpen} aria-label={t.sessions} inert={networkOpen || sourceOpen || 窄窗口 && navigationVisible}>
        {assistantHome ? <会话工作区 标题={t.personalAssistant} 输入={firstComposer} 最新消息={t.latestMessages}>
          <AssistantWorkspace labels={t}
            sessions={query || archived ? null : sessions || sessionRows.length ? sessionRows : null} loading={loadingSessions} busy={导航锁定}
            onOpen={id => void openSession(id)}
            onHistory={() => { setNavigationVisible(true); setSearchVisible(true); }} />
          </会话工作区>
          : !history && !historyError && <新建会话工作区 欢迎语={t.welcome[欢迎序号 % t.welcome.length]} 输入={firstComposer}>
            {!scope && <LanFirstUse labels={t.lanFirewall} setup={() => openSettings("devices")} />}
            {opening && <p className="conversation-progress" role="status">{t.historyLoading}</p>}
            {trayStatus && <p className="conversation-progress" role="status">{t.runningEmpty}</p>}
          </新建会话工作区>}
        {historyError && <会话工作区 标题={t.sessions} 最新消息={t.latestMessages}>
          <p role="alert">{t.historyFailed}</p>
          <button className="quiet-button" onClick={showNewChat}>{t.newChat}</button>
        </会话工作区>}
        {history && <会话工作区 标题={chatTitle} 会话={history.id} 更新={会话更新}
          最新消息={t.latestMessages} 消息流={conversationStream} 输入={会话输入}>
            {trayStatus && !活动轮次 && <p className="conversation-progress" role="status">{t.runningEmpty}</p>}
            {forkedChat === history.id && <p className="conversation-live" role="status">{t.resumedBranchStatus}</p>}
            {history.recovered_turn_status && <p role="status">{t.recoveredStatus} · {reviewField(history.recovered_turn_status, locale)}</p>}
            {history.entries.length > 0 ? <ol className="messages">{历史分组.map(分组 => {
              const index = 分组.开始;
              if ("活动" in 分组) return <li key={index}><会话活动组 活动={分组.活动} 文案={t.executionActivity} /></li>;
              const entry = 分组.原项;
              return <li key={index} data-kind={entry.kind}>
              {!entry.problem && entry.kind !== "plan" && <span className="sr-only">{entry.kind === "userMessage" ? t.user : t.assistant}</span>}
              {entry.kind !== "plan" && entry.text && <Markdown内容 正文={entry.text} 文案={t.markdown}
                引用={!archived && !goalMode ? 文字 => {
                  const 引用 = 文字.split("\n").map(行 => "> " + 行).join("\n");
                  const 新草稿 = prompt ? prompt + "\n\n" + 引用 + "\n\n" : 引用 + "\n\n";
                  if (新草稿.length <= 65536) 更新草稿(新草稿);
                } : undefined} />}
              {entry.kind === "plan" && <SessionPlan labels={t.planControl} text={entry.text}
                revise={entry.plan_target && entry.plan_target.turnId === history.executable_plan?.turnId && entry.plan_target.itemId === history.executable_plan.itemId && history.can_send && !composerBusy && !turnError ? choosePlanMode : undefined}
                execute={entry.plan_target && entry.plan_target.turnId === history.executable_plan?.turnId && entry.plan_target.itemId === history.executable_plan.itemId && history.can_send && !composerBusy && !turnError && !goalMode && goal?.status !== "active"
                  ? () => void sendTurn(history, t.planControl.executionPrompt, undefined, entry.plan_target) : undefined} />}
              {entry.problem && <ProviderFailure problem={entry.problem} labels={t.providerFailure} disabled={busy}
                settings={index === history.entries.length - 1 ? () => void openSettings() : undefined}
                retry={index === history.entries.length - 1 && entry.problem.canRetryDraft && history.can_send && history.preserve_draft && !turnError && history.entries[index - 1]?.text === prompt
                  ? () => void sendTurn(history, prompt) : undefined}
                chooseModel={index === history.entries.length - 1 && history.can_send && !turnError ? () => {
                  modelTrigger.current?.focus();
                  if (modelTrigger.current?.getAttribute("aria-expanded") === "false") modelTrigger.current.click();
                } : undefined}
                reconnect={index === history.entries.length - 1 && !history.can_send && scope && !archived && !turnError && !resumeTarget && !resumeProblem
                  ? () => void reconnectChat() : undefined} />}
              {entry.attachments?.map((file, index) => <details className="message-attachment" key={index}>
                <summary title={file.name}><span className="message-attachment-label"><Icon name="attachFile" /><span>{file.name}</span></span></summary>
                <pre dir="auto">{file.text}</pre>
              </details>)}
            </li>; })}</ol> : 只读历史状态?.id === history.id ? (
              只读历史状态.加载中 ? <p role="status">{t.historyLoading}</p> : <div>
                <p role="alert">{t.historyFailed}</p>
                <button type="button" className="quiet-button"
                  onClick={() => 读取只读历史(history.id, 只读历史状态.版本)}>{t.retryHistory}</button>
              </div>
            ) : !goal && <p>{t.historyEmpty}</p>}
            {停止失败 && <p role="alert">{t.stopTurnFailed}</p>}
            {live.status && <p className="conversation-live" role="status">{t[live.status as "turnRunning" | "approvalPending" | "turnExecutionFailed" | "turnInterrupted" | "providerRetryWaiting"]}</p>}
            {待审批 && <section className="approval-card" aria-labelledby="approval-title">
              <h2 id="approval-title">{待审批.kind === "command" ? t.approvalCommand : t.approvalFiles}</h2>
              {待审批.cwd && <p dir="auto" className="approval-path">{待审批.cwd}</p>}
              {待审批.details ? <pre dir="auto">{待审批.details}</pre> : <p>{t.approvalDetailsUnavailable}</p>}
              {审批失败 && <p role="alert">{t.approvalReplyFailed}</p>}
              <DialogActions dangerous
                confirm={待审批.can_accept ? { label: t.approvalAccept, disabled: 提交审批中 || 停止已请求, run: () => void 提交审批("accept") } : undefined}
                dismiss={待审批.can_decline || 待审批.can_cancel ? {
                  label: 待审批.can_decline ? t.approvalDecline : t.approvalCancel, disabled: 提交审批中 || 停止已请求,
                  run: () => void 提交审批(待审批.can_decline ? "decline" : "cancel"),
                } : undefined} />
            </section>}
            {按活动分组(Object.entries(live.items), ([, 值]) => typeof 值 === "string" ? undefined : 值).map(分组 =>
              "活动" in 分组 ? <会话活动组 key={"activity:" + 分组.开始} 活动={分组.活动} 文案={t.executionActivity} />
                : <Markdown内容 key={分组.原项[0]} 正文={分组.原项[1] as string} 文案={t.markdown} 流式 />)}
            {其他进程正在运行 && 本机接收活动?.会话 === history.id
              && <会话活动列表 活动={本机接收活动.记录} 文案={t.networkWorkspace} 执行文案={t.executionActivity} Markdown文案={t.markdown} />}
            {planProgress && <SessionPlan labels={t.planControl} progress={planProgress} running={!!活动轮次} />}
            {planProblem && <p role="alert">{t.planControl[planProblem]}</p>}
            {goalSaving && <p role="status" className="conversation-live">{t.goalControl.saving}</p>}
            {正在恢复当前会话 && <p role="status" className="conversation-live">{t.reconnectingChat}</p>}
            {turnError && !(turnError === "turnBusy" && goalSaving) &&
              <p role={turnError === "turnBusy" ? "status" : "alert"} className={turnError === "turnBusy" ? "conversation-live" : undefined}>{t[turnError]}</p>}
            {(turnError === "turnUnknown" || turnError === "approvalUnhandled") &&
              <button className="quiet-button" onClick={() => void recoverTurn()} disabled={opening}>{t.checkTurn}</button>}
        </会话工作区>}
      </section>
      {可用详情 && <aside className="kody-panel" id="kody-panel" ref={reviewPanel} hidden={!显示详情}
        aria-label={t.subagentPanel.sidebar} tabIndex={-1} style={!紧凑详情 ? { width: 详情宽度 } : undefined}>
        <div className="kody-panel-content">
          {显示子Agent && <SubagentPanel key={history.id} labels={t.subagentPanel} 状态={当前子Agent} />}
          {project && reviewVisible && (repositories?.length ? <Suspense fallback={<p role="status">{t.reviewLoading}</p>}>
            <ReviewPanel key={project + ":" + 仓库刷新} workspace={project} locale={locale}
              repositories={repositories} visible={显示详情} close={关闭审查} />
          </Suspense> : <section>
            <div className="review-heading">
              <h2>{t.review}</h2>
              <button type="button" className="quiet-button" onClick={关闭审查}>{t.closeReview}</button>
            </div>
            {reviewLookupFailed === project ? <p role="alert">{t.reviewRepositoryUnavailable}</p>
              : repositories ? <p>{t.reviewNoRepository}</p>
                : <p role="status">{t.reviewLoading}</p>}
          </section>)}
        </div>
        {!紧凑详情 && 显示详情 && <侧栏分隔条 侧栏={reviewPanel} 方向="right" 标签={t.subagentPanel.resize} 保存={保存详情宽度} />}
      </aside>}
    </main>
      </div>
      {settingsPage && <SettingsPage page={settingsPage} selectPage={routeToSettings} close={returnToWorkbench}
        appearance={appearance} unavailable={unavailable} labels={t} platform={platform}
        onSandboxReady={清除沙箱提示} 权限选项={权限选项} 打开提权配置={() => 显示授权引导(true)} />}
    </div>
    {授权引导 && <ElevationSetupDialog presentation={提权界面} labels={t.sessionPermission.elevation}
      sudoLabels={t.nativeSudo} dismiss={() => 显示授权引导(false)} />}
    {项目对话框 && <ProjectMenuDialog name={项目显示名称(项目对话框.directory)}
      directory={项目路径显示(项目对话框.directory, platform)} mode={项目对话框.mode}
      labels={t.projectMenu} dismiss={() => 设置项目对话框(null)}
      save={name => 保存项目标记(项目对话框.directory, name === projectName(项目对话框.directory) ? "" : name)}
      remove={() => 从项目列表移除(项目对话框.directory)} />}
    {quitConfirmation && <QuitConfirmation labels={t} dismiss={() => setQuitConfirmation(false)} />}
  </div></上下文菜单区域></PlatformUX.Provider>;
}

observeInputComposition();
createRoot(document.getElementById("root")!).render(<App />);
