import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { containsComposingInput, isCompositionKey, observeInputComposition } from "./composition";
import messages from "./messages.json";
import { updateLive, type LiveEvent, type LiveApproval } from "./live";
import { coverageForResults, reviewField, sameSnapshot } from "./review";
import { SettingsWindow } from "./SettingsWindow";
import { Icon } from "./Icon";
import { TitleBarButtons, TitleBarMenu, useTitleBarLayout } from "./TitleBar";
import { ComposerAdd } from "./ComposerAdd";
import { ComposerModel, type ModelCatalog, type ModelChoice } from "./ComposerModel";
import { SessionGoalBar, type GoalChange, type SessionGoal } from "./SessionGoal";
import { SessionPlan, type PlanProgress } from "./SessionPlan";
import { ProviderFailure, type ProviderProblem } from "./ProviderFailure";
import { ProjectPicker, projectName } from "./ProjectPicker";
import { ProjectActions } from "./ProjectActions";
import { AssistantWorkspace } from "./AssistantWorkspace";
import { useAppearance, useShowReadyWindow, type Locale } from "./theme";
import { DialogActions, PlatformUX, showConfirmation } from "./DialogActions";
import { desktopPlatform, type DesktopPlatform } from "./platformUx";
import "./style.css";

type Labels = typeof messages["en-US"];
type ChatScope = { mode: "personalAssistant" } | { mode: "project"; directory: string };
type ResumeTarget = { provider: string; model: string; receiver: string; binding: string; fork: boolean };
type ReconnectResult = { status: "confirm"; target: ResumeTarget } | { status: "connected"; history: History; branch_title: string | null };
type ChatSummary = { id: string; preview: string; status: string | null };
type ChatPage = { sessions: ChatSummary[]; next_cursor: string | null };
type DraftAttachment = { id: number; name: string; path: string };
type TurnDraft = { text: string; attachmentIds: number[]; model: ModelChoice | null; plan: boolean; executePlan: string | null };
type AttachmentError = "attachmentLimit" | "attachmentTooLarge" | "attachmentUnsupported" | "attachmentUnavailable";
type History = { id: string; status: string | null; recovered_turn_status: string | null; recovered_draft_matches: boolean;
  can_send: boolean; preserve_draft: boolean; model_settings: ModelChoice | null; model_selection_applied: boolean | null;
  planning: boolean; executable_plan: string | null;
  entries: { kind: string; text: string; plan_id?: string; problem?: ProviderProblem; attachments?: { name: string; text: string }[] }[] };
type ReviewRecord = { status?: string; reviewedCommitSha?: string | null; createdAt?: string | null };
type ReviewStatus = { repository: string; coverage: string; historyTruncated: boolean; localHeadSha: string; activeReview: ReviewRecord | null; recentReviews: ReviewRecord[]; currentEvidence: ReviewRecord | null; pullRequest: { number: number; headSha: string } };
type Finding = { id: string; kind?: string; threadId?: string | null; commitSha?: string | null; originalLine?: number | null; body?: string; bodyOmitted?: boolean; url?: string | null; author: string | null; path?: string | null; line?: number | null; status: string; severity: string };
type Findings = { repository: string; pullRequest: { number: number }; snapshot: string; headSha: string; findings: Finding[]; count: number; nextPage: string | null };
type ProjectRepositories = [remote: string, repository: string][];

function coverageLabel(coverage: ReturnType<typeof coverageForResults>, t: Labels): string {
  switch (coverage) {
    case "current": return t.reviewCoverageCurrent;
    case "running": return t.reviewCoverageRunning;
    case "failed": return t.reviewCoverageFailed;
    case "stale": return t.reviewCoverageStale;
    case "inconsistent": return t.reviewCoverageInconsistent;
    default: return t.reviewCoverageUnknown;
  }
}

function ReviewPanel({ workspace, locale, repositories, close }: { workspace: string; locale: Locale; repositories: ProjectRepositories; close: () => void }) {
  const t = messages[locale];
  const [repository, setRepository] = useState(repositories.length === 1 ? repositories[0][1] : "");
  const [pr, setPr] = useState("");
  const [status, setStatus] = useState<ReviewStatus | null>(null);
  const [findings, setFindings] = useState<Findings | null>(null);
  const [statusError, setStatusError] = useState(false);
  const [findingsError, setFindingsError] = useState(false);
  const [loading, setLoading] = useState(false);
  const [target, setTarget] = useState<{workspace: string; repository: string; pr: number} | null>(null);
  async function refresh(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (containsComposingInput(event.currentTarget)) return;
    const number = Number(pr);
    if (!repository || !Number.isSafeInteger(number) || number < 1) return;
    const selected = { workspace, repository, pr: number };
    setTarget(selected); setStatus(null); setFindings(null); setStatusError(false); setFindingsError(false); setLoading(true);
    const [review, opinions] = await Promise.allSettled([
      invoke<ReviewStatus>("read_kody", { ...selected, kind: "status", next: null }),
      invoke<Findings>("read_kody", { ...selected, kind: "findings", next: null })
    ]);
    if (review.status === "fulfilled") setStatus(review.value); else setStatusError(true);
    if (opinions.status === "fulfilled") setFindings(opinions.value); else setFindingsError(true);
    setLoading(false);
  }
  async function more() {
    if (!target || !findings?.nextPage) return;
    setLoading(true); setFindingsError(false);
    try {
      const page = await invoke<Findings>("read_kody", { ...target, kind: "findings", next: findings.nextPage });
      if (!sameSnapshot(page, findings)) throw new Error("snapshot changed");
      setFindings({ ...page, findings: [...findings.findings, ...page.findings] });
    } catch { setFindingsError(true); }
    finally { setLoading(false); }
  }
  return <><div className="review-heading"><h2>{t.review}</h2>
    <button type="button" className="quiet-button workbench-icon" aria-label={t.closeReview} title={t.closeReview} onClick={close}>
      <Icon name="close" />
    </button>
  </div>
    <form onSubmit={refresh}>
      <label>{t.reviewRepository}
        <select value={repository} disabled={loading} onChange={event => {
          setRepository(event.target.value);
          setStatus(null); setFindings(null); setTarget(null); setStatusError(false); setFindingsError(false);
        }}>
          <option value="">{t.reviewRepositoryChoose}</option>
          {repositories.map(([remote, name]) => <option key={remote} value={name}>{remote} · {name}</option>)}
        </select>
      </label>
      <label htmlFor="review-pr">{t.reviewPr}</label>
      <input id="review-pr" type="number" min="1" step="1" value={pr} disabled={loading} required
        onChange={event => { setPr(event.target.value); setTarget(null); setStatus(null); setFindings(null); }} />
      <button disabled={loading || !repository || !pr}>{t.reviewRefresh}</button>
    </form>
    {loading && <p role="status">{t.reviewLoading}</p>}
    {statusError && <p role="alert">{t.reviewStatusUnavailable}</p>}
    {status && <section className="review-summary">
      <h3>{status.repository} #{status.pullRequest.number}</h3>
      <p>{coverageLabel(coverageForResults(status.coverage, status, findings), t)}</p>
      <details>
        <summary>{t.reviewEvidence}</summary>
        <p>{t.reviewCoverageNotice}</p>
        <dl>
          <dt>{t.reviewHead}</dt><dd><code>{status.pullRequest.headSha}</code></dd>
          <dt>{t.reviewLocalHead}</dt><dd><code>{status.localHeadSha}</code></dd>
          <dt>{t.reviewReviewedHead}</dt><dd><code>{status.currentEvidence?.reviewedCommitSha || t.reviewUnknown}</code></dd>
          {status.activeReview && <><dt>{t.reviewActive}</dt><dd>{reviewField(status.activeReview.status, locale)} · {status.activeReview.reviewedCommitSha || t.reviewUnknown}</dd></>}
        </dl>
        {status.recentReviews?.length > 0 && <><p>{t.reviewRecent}</p><ul>{status.recentReviews.map((record, index) => <li key={index}><small>{reviewField(record.status, locale)} · {record.reviewedCommitSha || t.reviewUnknown}{record.createdAt ? " · " + record.createdAt : ""}</small></li>)}</ul></>}
        {status.historyTruncated && <p role="status">{t.reviewHistoryTruncated}</p>}
      </details>
    </section>}
    {findingsError && <p role="alert">{t.reviewFindingsUnavailable}</p>}
    {findings && <><p>{t.reviewFindings}: {findings.findings.length} / {findings.count}</p><p>{findings.repository} #{findings.pullRequest.number}</p><p>{t.reviewHead}: {findings.headSha}</p>{status && (status.repository !== findings.repository || status.pullRequest.number !== findings.pullRequest.number || status.pullRequest.headSha !== findings.headSha) && <p role="alert">{t.reviewHeadChanged}</p>}<ul>{findings.findings.map(item => <li key={item.id}><span className="review-author">{item.author || t.reviewUnknown}</span><small>{reviewField(item.kind, locale)} · {reviewField(item.status, locale)} · {reviewField(item.severity, locale)}{item.path ? ` · ${item.path}${item.line != null ? `:${item.line}` : item.originalLine != null ? `:${item.originalLine}` : ""}` : ""}</small><p className="message">{t.reviewFindingId}: {item.id}</p>{item.threadId && <p className="message">{t.reviewThreadId}: {item.threadId}</p>}<p className="message">{t.reviewFindingCommit}: {item.commitSha || t.reviewUnknown}</p><p className="message">{item.bodyOmitted ? t.reviewBodyOmitted : item.body}</p>{item.url && <p className="message">{item.url}</p>}</li>)}</ul>{findings.nextPage && <button disabled={loading} onClick={more}>{t.reviewMore}</button>}</>}
  </>;
}

function recentProjects(): string[] {
  try {
    const value: unknown = JSON.parse(localStorage.getItem("twinny.projects") ?? "[]");
    return Array.isArray(value) ? value.filter(path => typeof path === "string" && path.length > 0) : [];
  } catch { return []; }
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
  reconnect?: { run: () => void; message: string; action: string; cancel?: () => void };
}) {
  const 可以发送 = 支持发送 && !操作中 && !发送受限 && !!草稿.trim() && (!goalMode || [...草稿.trim()].length <= 4000);
  const 主操作名称 = 停止 ? (等待停止 ? t.stoppingTurn : t.stopTurn) : goalMode ? t.goalControl.saveGoal : t.send;
  return <form className="composer" onSubmit={event => {
    event.preventDefault();
    if (!containsComposingInput(event.currentTarget) && !停止 && 可以发送) 发送();
  }}>
    <div className="composer-surface" ref={attachments.surface}>
      <textarea ref={输入框} value={草稿} onChange={event => 更新草稿(event.target.value)} disabled={正在打开}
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
        <button className="primary-button composer-action" type={停止 ? "button" : "submit"}
          disabled={停止 ? 等待停止 : !可以发送} aria-label={主操作名称} title={主操作名称} onClick={停止}>
          <Icon name={停止 ? "stop" : goalMode ? "goal" : "send"} />
        </button>
      </div>
    </div>
    {!支持发送 && <div className="composer-status" id="composer-availability">
      <span role="status">{reconnect?.message ?? t.sendUnavailable}</span>
      {reconnect && <div className="composer-resume-actions">
        {reconnect.cancel ? <DialogActions dangerous focusDismiss
          confirm={{ label: reconnect.action, disabled: 操作中, run: reconnect.run }}
          dismiss={{ label: t.cancelResumeChat, disabled: 操作中, run: reconnect.cancel }} />
          : <button type="button" className="quiet-button" disabled={操作中} onClick={reconnect.run}>{reconnect.action}</button>}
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
  const [quitConfirmation, setQuitConfirmation] = useState(false);
  const [hostReady, setHostReady] = useState(false);
  const [integratedTitleBar, setIntegratedTitleBar] = useState(false);
  const [workbenchMenu, setWorkbenchMenu] = useState(false);
  const titleBar = useTitleBarLayout(integratedTitleBar);
  const [menuError, setMenuError] = useState<"nativeMenuUnavailable" | "hostUnavailable" | "menuFailed" | null>(null);
  const [窄窗口, 设置窄窗口] = useState(() => window.matchMedia("(max-width: 720px)").matches);
  const [navigationVisible, setNavigationVisible] = useState(!窄窗口);
  const [reviewVisible, setReviewVisible] = useState(() => window.matchMedia("(min-width: 1000px)").matches);
  useEffect(() => {
    const 导航断点 = window.matchMedia("(max-width: 720px)");
    const 审查断点 = window.matchMedia("(min-width: 1000px)");
    function 同步侧栏(event: MediaQueryListEvent) {
      设置窄窗口(event.matches);
      setNavigationVisible(!event.matches);
    }
    function 收起窄窗审查(event: MediaQueryListEvent) {
      if (!event.matches) setReviewVisible(false);
    }
    导航断点.addEventListener("change", 同步侧栏);
    审查断点.addEventListener("change", 收起窄窗审查);
    return () => {
      导航断点.removeEventListener("change", 同步侧栏);
      审查断点.removeEventListener("change", 收起窄窗审查);
    };
  }, []);
  const { appearance, unavailable, locale, labels: t } = useAppearance();
  useShowReadyWindow(hostReady && (!!appearance || unavailable));
  async function openSettings() {
    setMenuError(null);
    try {
      await invoke("open_settings", { locale });
    } catch {
      setMenuError("nativeMenuUnavailable");
    }
  }
  const [sessions, setSessions] = useState<ChatSummary[] | null>(null);
  const [loadingSessions, setLoadingSessions] = useState(false);
  const [sessionError, setSessionError] = useState<"assistantPermissionUnavailable" | "assistantSandboxNotReady" | "directoryMissing" | "directoryDenied" | "directoryInvalid" | "directoryUnavailable" | "directoryExists" | "projectDefaultUnavailable" | "sessionFailed" | "openProjectFailed" | "createChatFailed" | null>(null);
  const [projects, setProjects] = useState(recentProjects);
  const [picking, setPicking] = useState(false);
  const [等待打开启动目标, 设置等待打开启动目标] = useState(false);
  const 启动目标正在打开 = useRef(false);
  const 启动队列查询 = useRef(0);
  const [destination, setDestination] = useState("new");
  const [draftProjectName, setDraftProjectName] = useState("");
  const [draftProjectRoot, setDraftProjectRoot] = useState<string | null>(null);
  const [searchVisible, setSearchVisible] = useState(false);
  const [search, setSearch] = useState("");
  const searchInput = useRef<HTMLInputElement>(null);
  useEffect(() => { if (searchVisible) searchInput.current?.focus(); }, [searchVisible]);
  const [query, setQuery] = useState("");
  const [archived, setArchived] = useState(false);
  const [scope, setScope] = useState<ChatScope | null>(null);
  const project = scope?.mode === "project" ? scope.directory : null;
  const [reviewTarget, setReviewTarget] = useState<{ project: string; repositories: ProjectRepositories } | null>(null);
  const repositories = reviewTarget && reviewTarget.project === project ? reviewTarget.repositories : null;
  const [reviewLookupFailed, setReviewLookupFailed] = useState<string | null>(null);
  const [nextCursor, setNextCursor] = useState<string | null>(null);
  const [history, setHistory] = useState<History | null>(null);
  const [modelOverride, setModelOverride] = useState<{ context: string; choice: ModelChoice } | null>(null);
  const [modelProblem, setModelProblem] = useState<"changed" | "unavailable" | "unconfirmed" | null>(null);
  const modelContext = JSON.stringify([history?.id, scope, destination, draftProjectRoot, appearance?.projectRoot]);
  const modelSelection = modelOverride?.context === modelContext ? modelOverride.choice : null;
  const [historyError, setHistoryError] = useState(false);
  const [opening, setOpening] = useState(false);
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
  const promptInput = useRef<HTMLTextAreaElement>(null);
  const modelTrigger = useRef<HTMLButtonElement>(null);
  const 待核验发送 = useRef<{ 聊天: string; draft: TurnDraft } | null>(null);
  const [draftAttachments, setDraftAttachments] = useState<DraftAttachment[]>([]);
  const [attachmentError, setAttachmentError] = useState<AttachmentError | null>(null);
  const [attaching, setAttaching] = useState(false);
  const pendingAttachment = useRef(false);
  const composerSurface = useRef<HTMLDivElement>(null);
  const [turnError, setTurnError] = useState<"sendUnavailable" | "assistantPermissionChanged" | "approvalUnhandled" | "turnUnknown" | "turnBusy" | "turnFailed" | null>(null);
  const 活动轮次引用 = useRef<string | null>(null);
  const [活动轮次, 设置活动轮次] = useState<string | null>(null);
  const [停止已请求, 设置停止已请求] = useState(false);
  const [停止失败, 设置停止失败] = useState(false);
  const [停止不可重试, 设置停止不可重试] = useState(false);
  const [待审批, 设置待审批] = useState<LiveApproval | null>(null);
  const [提交审批中, 设置提交审批中] = useState(false);
  const [审批失败, 设置审批失败] = useState(false);
  const 审批区 = useRef<HTMLElement>(null);

  useEffect(() => {
    if (待审批) 审批区.current?.scrollIntoView({ block: "nearest" });
  }, [待审批]);
  const [live, setLive] = useState<{status: string; items: Record<string, string>}>({ status: "", items: {} });
  const [goal, setGoal] = useState<SessionGoal | null>(null);
  const [goalState, setGoalState] = useState<"idle" | "loading" | "loaded" | "error">("idle");
  const [goalMode, setGoalMode] = useState(false);
  const [planMode, setPlanMode] = useState(false);
  const [planProgress, setPlanProgress] = useState<PlanProgress | null>(null);
  const [planProblem, setPlanProblem] = useState<"unavailable" | "changed" | null>(null);
  const [goalSaving, setGoalSaving] = useState(false);
  const [goalProblem, setGoalProblem] = useState<"changed" | "unconfirmed" | "attachments" | "readTimedOut" | "writerUnavailable" | null>(null);
  const goalSavingRef = useRef(false);
  const goalRequest = useRef(0);
  const busy = opening || loadingSessions || picking || attaching || goalSaving;
  function reportAttachmentError(error: unknown) {
    setAttachmentError(error === "attachmentLimit" || error === "attachmentTooLarge" ||
      error === "attachmentUnsupported" ? error : "attachmentUnavailable");
  }
  function addDraftAttachments(files: DraftAttachment[]) {
    setDraftAttachments(current => [...current, ...files.filter(file => !current.some(existing => existing.id === file.id))]);
  }
  async function editAttachments(action: () => Promise<void>) {
    if (busy || pendingAttachment.current) return;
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
  function discardDraftAttachments(ids: number[]) {
    if (!ids.length) return;
    setDraftAttachments(current => current.filter(file => !ids.includes(file.id)));
    void invoke("remove_attachments", { ids }).catch(reportAttachmentError);
  }
  const attachmentControls = {
    files: draftAttachments, error: attachmentError, surface: composerSurface,
    pick: () => void editAttachments(async () => {
      addDraftAttachments(await invoke<DraftAttachment[]>("pick_attachments", { title: t.attachFiles }));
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
      addDraftAttachments(await invoke<DraftAttachment[]>("attach_drop", { id }));
    });
  };
  useEffect(() => {
    const subscription = listen<{ id: number; x: number; y: number }>("twinny:attachment-drop", event => acceptDrop.current(event.payload));
    return () => { void subscription.then(unlisten => unlisten(), () => undefined); };
  }, []);
  async function refreshGoal(id: string) {
    const request = ++goalRequest.current;
    setGoalState("loading");
    try {
      const value = await invoke<SessionGoal | null>("read_goal", { id });
      if (request === goalRequest.current) { setGoal(value); setGoalState("loaded"); }
    } catch { if (request === goalRequest.current) setGoalState("error"); }
  }
  const goalChat = history?.id;
  useEffect(() => {
    if (goalChat && !goalSavingRef.current) void refreshGoal(goalChat);
    return () => { goalRequest.current++; };
  }, [goalChat]);
  async function changeGoal(id: string, change: GoalChange) {
    if (goalSavingRef.current) return false;
    goalSavingRef.current = true;
    setGoalSaving(true);
    setGoalProblem(null);
    ++goalRequest.current;
    try {
      const result = await invoke<SessionGoal | null>("manage_goal", { id, change });
      setGoal(result);
      setGoalState("loaded");
      return true;
    } catch (error) {
      setGoalProblem(error === "goal_changed" ? "changed" : error === "goal_read_timed_out" ? "readTimedOut"
        : error === "goal_writer_unavailable" ? "writerUnavailable" : "unconfirmed");
      if (error === "goal_connection_lost" || error === "goal_read_timed_out" || error === "goal_writer_unavailable") {
        setHistory(current => current?.id === id ? { ...current, can_send: false } : current);
      }
      await refreshGoal(id);
      return false;
    } finally {
      goalSavingRef.current = false;
      setGoalSaving(false);
    }
  }
  async function saveDraftGoal(id: string, objective: string) {
    if (draftAttachments.length) {
      setGoalProblem("attachments");
      return;
    }
    if (await changeGoal(id, { kind: "create", objective })) {
      setPrompt(current => current === objective ? "" : current);
      setGoalMode(false);
      promptInput.current?.focus();
    }
  }
  function chooseGoalMode() {
    setPlanMode(false);
    setGoalMode(true);
    setGoalProblem(null);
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
  async function recoverTurn() {
    if (!history || opening) return;
    setOpening(true);
    try {
      const 发送 = 待核验发送.current;
      const draft = 发送?.聊天 === history.id ? 发送.draft : null;
      const 已核验 = await invoke<History>("recover_turn", { id: history.id, draft });
      if (draft && 已核验.recovered_draft_matches) {
        setPrompt(草稿 => 草稿 === draft.text ? "" : 草稿);
        discardDraftAttachments(draft.attachmentIds);
      }
      待核验发送.current = null;
      setHistory(已核验);
      setTurnError(null);
    }
    catch { setTurnError("turnUnknown"); }
    finally { setOpening(false); }
  }
  function 设置可停止轮次(轮次: string | null) {
    活动轮次引用.current = 轮次;
    设置活动轮次(轮次);
  }

  async function 停止当前轮次(聊天: string, 轮次: string) {
    if (活动轮次引用.current !== 轮次 || 停止已请求) return;
    设置停止失败(false);
    设置停止已请求(true);
    try {
      await invoke("interrupt_turn", { id: 聊天, turnId: 轮次 });
    } catch {
      if (活动轮次引用.current === 轮次) {
        设置停止已请求(false);
        设置停止失败(true);
      }
    }
  }

  async function 提交审批(决定: "accept" | "decline" | "cancel") {
    if (!history || !活动轮次 || !待审批 || 提交审批中) return;
    const 目标轮次 = 活动轮次;
    设置审批失败(false);
    设置提交审批中(true);
    try {
      await invoke("respond_to_approval", {
        id: history.id, turnId: 目标轮次, requestId: 待审批.request_id, decision: 决定,
      });
    } catch {
      if (活动轮次引用.current === 目标轮次) {
        设置审批失败(true);
        设置提交审批中(false);
      }
    }
  }

  async function sendTurn(chat: History, text: string, 新聊天范围?: ChatScope, executePlan: string | null = null) {
    if (!chat.can_send || !text.trim() || opening || pendingAttachment.current) return;
    const draft: TurnDraft = { text, attachmentIds: executePlan ? [] : draftAttachments.map(file => file.id), model: 新聊天范围 ? null : modelSelection,
      plan: !executePlan && planMode, executePlan };
    setPlanProgress(null);
    setPlanProblem(null);
    setOpening(true);
    setModelProblem(null);
    setTurnError(null);
    setLive({ status: "", items: {} });
    设置停止已请求(false);
    设置停止失败(false);
    设置停止不可重试(false);
    设置待审批(null);
    设置提交审批中(false);
    设置审批失败(false);
    const onEvent = new Channel<LiveEvent>();
    let activeTurn = "";
    onEvent.onmessage = (event) => {
      if (event.thread_id !== chat.id) return;
      if (event.kind === "running") {
        activeTurn = event.turn_id;
        设置可停止轮次(activeTurn);
        if (executePlan) setPlanMode(false);
      }
      if (!activeTurn || event.turn_id !== activeTurn) return;
      if (event.kind === "plan_progress" && event.plan) setPlanProgress(event.plan);
      if (event.kind === "approval" && event.approval) {
        设置待审批(event.approval);
        设置审批失败(false);
      }
      if (event.kind === "terminal" || event.kind === "approval_resolved") {
        设置待审批(null);
        设置提交审批中(false);
        设置审批失败(false);
      }
      if (event.kind === "terminal") {
        设置可停止轮次(null);
        设置停止已请求(false);
        设置停止失败(false);
      } else if (event.kind === "interrupt_rejected") {
        设置停止不可重试(true);
        设置停止已请求(false);
        设置停止失败(true);
      }
      setLive(previous => updateLive(previous, event, { running: "turnRunning", approval: "approvalPending", completed: "", failed: "turnExecutionFailed", interrupted: "turnInterrupted" }));
    };
    try {
      const updated = await invoke<History>("send_turn", { id: chat.id, draft, onEvent });
      setHistory(updated);
      setPlanMode(updated.planning);
      if (updated.executable_plan) setPlanProgress(null);
      if (updated.model_selection_applied === false) setModelProblem("unconfirmed");
      if (draft.model && updated.model_settings) setModelOverride(null);
      void refreshGoal(chat.id);
      if (!updated.preserve_draft && !executePlan) {
        setPrompt(current => current === text ? "" : current);
        discardDraftAttachments(draft.attachmentIds);
      }
      setLive(previous => ({ ...previous, items: {},
        status: previous.status === "turnExecutionFailed" && updated.entries.at(-1)?.problem ? "" : previous.status,
      }));
      if (新聊天范围) void refreshSessions(新聊天范围, null, "", false);
      else if (scope && !archived) void refreshSessions(scope);
    } catch (error) {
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
      const 状态 = error === "resume_guard_unavailable" ? "sendUnavailable" : error === "assistant_permission_changed" ? "assistantPermissionChanged" : error === "turn_busy" ? "turnBusy" : error === "approval_unhandled" ? "approvalUnhandled" : error === "result_unknown" || error === "cleanup_failed" ? "turnUnknown" : "turnFailed";
      if (状态 === "approvalUnhandled" || 状态 === "turnUnknown") 待核验发送.current = { 聊天: chat.id, draft };
      setLive(previous => ({ ...previous, status: "" }));
      setTurnError(状态);
    }
    finally {
      设置可停止轮次(null);
      设置停止已请求(false);
      设置待审批(null);
      设置提交审批中(false);
      setOpening(false);
    }
  }
  async function openSession(id: string) {
    setPlanMode(false); setPlanProgress(null); setPlanProblem(null);
    setResumeProblem(null);
    setResumeTarget(null);
    setGoalMode(false);
    setGoalProblem(null);
    setModelProblem(null);
    goalRequest.current++; setGoal(null); setGoalState("idle");
    if (history?.id !== id) {
      setPrompt("");
      discardDraftAttachments(draftAttachments.map(file => file.id));
      setAttachmentError(null);
      待核验发送.current = null;
    }
    setHistory(null);
    setHistoryError(false);
    setTurnError(null);
    设置停止失败(false);
    setLive({ status: "", items: {} });
    setOpening(true);
    try {
      const state = await invoke<string>("turn_state", { id });
      if (state === "ready") setHistory(await invoke<History>("resume_session", { id }));
      else {
        setHistory({ id, status: null, recovered_turn_status: null, recovered_draft_matches: false, can_send: false,
          preserve_draft: false, model_settings: null, model_selection_applied: null, planning: false, executable_plan: null, entries: [] });
        setTurnError(state === "unknown" ? "turnUnknown" : "turnBusy");
      }
    }
    catch { setHistoryError(true); }
    finally { setOpening(false); }
  }
  async function reconnectChat() {
    if (!history || !scope || busy || history.can_send) return;
    const id = history.id;
    const confirmed = resumeTarget;
    setResumeProblem(null);
    setResumeTarget(null);
    setOpening(true);
    try {
      const reconnected = await invoke<ReconnectResult>("reconnect_session", { id, scope, confirmed, locale });
      if (reconnected.status === "confirm") {
        setResumeTarget(reconnected.target);
        return;
      }
      setHistory(current => current?.id === id ? reconnected.history : current);
      setPlanMode(reconnected.history.planning);
      if (reconnected.branch_title) {
        const branch = reconnected.history;
        const preview = reconnected.branch_title;
        setSessions(current => [{ id: branch.id, preview, status: branch.status },
          ...(current ?? []).filter(chat => chat.id !== branch.id)]);
        setForkedChat(branch.id);
      }
      setTurnError(null);
      requestAnimationFrame(() => promptInput.current?.focus());
    } catch (error) {
      if (error === "result_unknown" || error === "cleanup_failed") setTurnError("turnUnknown");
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
      setOpening(false);
    }
  }
  function clearChat(保留草稿 = false) {
    if (!保留草稿) setPlanMode(false);
    setPlanProgress(null); setPlanProblem(null);
    setResumeProblem(null);
    setResumeTarget(null);
    if (!保留草稿) setGoalMode(false);
    setGoalProblem(null);
    setModelProblem(null);
    ++goalRequest.current;
    待核验发送.current = null;
    setHistory(null);
    setHistoryError(false);
    if (!保留草稿) {
      setPrompt("");
      discardDraftAttachments(draftAttachments.map(file => file.id));
      setAttachmentError(null);
    }
    setTurnError(null);
    设置停止失败(false);
    setLive({ status: "", items: {} });
    setGoal(null);
    setGoalState("idle");
  }

  function chatError(error: unknown, fallback: "sessionFailed" | "openProjectFailed" | "createChatFailed") {
    switch (error) {
      case "assistant_permission_unavailable": return "assistantPermissionUnavailable";
      case "assistant_sandbox_not_ready": return "assistantSandboxNotReady";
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
    if (loadingSessions || opening) return;
    setLoadingSessions(true);
    setSessionError(null);
    if (!cursor) { setSessions(null); setNextCursor(null); }
    try {
      const page = await invoke<ChatPage>("scoped_chats", { scope: target, cursor, search: term || null, archived: fromArchive });
      setSessions(previous => cursor ? [...(previous ?? []), ...page.sessions.filter(item => !previous?.some(existing => existing.id === item.id))] : page.sessions);
      setNextCursor(page.next_cursor === cursor ? null : page.next_cursor);
    } catch (error) {
      setSessionError(chatError(error, "sessionFailed"));
    } finally {
      setLoadingSessions(false);
    }
  }

  function openScope(target: ChatScope, 保留草稿 = false, 读取列表 = true) {
    clearChat(保留草稿);
    setSearchVisible(false);
    setSearch("");
    setQuery("");
    setArchived(false);
    setScope(target);
    if (读取列表) void refreshSessions(target, null, "", false);
  }

  function rememberProject(directory: string) {
    const next = [directory, ...projects.filter(path => path !== directory)];
    setProjects(next);
    try { localStorage.setItem("twinny.projects", JSON.stringify(next)); } catch { /* 当前窗口仍保留项目。 */ }
  }

  function showNewChat() {
    if (busy) return;
    clearChat();
    setScope(null);
    setSessionError(null);
    setDestination("new");
    setSearchVisible(false);
    setDraftProjectName("");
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
    setOpening(true);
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
      const chat = await invoke<History>("new_chat", { scope: target, model: modelSelection });
      openScope(target, true, false);
      setHistory(chat);
      if (goalMode) {
        await saveDraftGoal(chat.id, prompt);
        void refreshSessions(target, null, "", false);
      } else await sendTurn(chat, prompt, target);
    } catch (error) {
      if (error === "modelListUnavailable" || error === "modelSelectionChanged") {
        setModelProblem(error === "modelListUnavailable" ? "unavailable" : "changed");
      } else setSessionError(chatError(error, "createChatFailed"));
    } finally {
      setOpening(false);
    }
  }

  async function pickProject(forDraft = false) {
    if (busy) return;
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
    if (busy || 活动轮次引用.current || 启动目标正在打开.current) return;
    启动目标正在打开.current = true;
    setPicking(true);
    try {
      const target = await invoke<{ directory: string; attachments: DraftAttachment[]; attachment_error: AttachmentError | null } | null>("open_launch_target");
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
    if (等待打开启动目标 && !busy && !活动轮次 && !prompt && !draftAttachments.length) void openLaunchTarget();
  }, [等待打开启动目标, busy, 活动轮次, prompt, draftAttachments.length]);

  useEffect(() => {
    setReviewLookupFailed(null);
    if (!project) { setReviewTarget(null); return; }
    let active = true;
    invoke<ProjectRepositories>("project_repositories", { workspace: project }).then(items => {
      if (active) setReviewTarget({ project, repositories: items });
    }, () => {
      if (!active) return;
      setReviewTarget(null);
      setReviewLookupFailed(project);
    });
    return () => { active = false; };
  }, [project, scope]);

  useEffect(() => {
    let active = true;
    void invoke<{ can_send: boolean; integrated_title_bar: boolean; workbench_menu: boolean; platform: string }>("desktop_info").then(
      value => {
        if (!active) return;
        setCanSend(value.can_send);
        setIntegratedTitleBar(value.integrated_title_bar);
        setWorkbenchMenu(value.workbench_menu);
        setPlatform(desktopPlatform(value.platform));
      },
      () => { if (active) setMenuError("hostUnavailable"); },
    ).finally(() => { if (active) setHostReady(true); });
    return () => { active = false; };
  }, []);

  const menuActions = useRef({ openSettings, pickProject, showNewChat, showAssistant: () => {}, showRunning: () => {} });
  useEffect(() => {
    menuActions.current = {
      openSettings, pickProject, showNewChat,
      showAssistant: () => { if (!busy) openScope({ mode: "personalAssistant" }); },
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
      if (event.payload === "settings") void menuActions.current.openSettings();
      if (event.payload === "tray-quit-confirm") setQuitConfirmation(true);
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
  const reviewPanel = useRef<HTMLElement>(null);
  function toggleProjectReview() {
    if (reviewVisible) {
      setReviewVisible(false);
      return;
    }
    if (窄窗口) setNavigationVisible(false);
    setReviewVisible(true);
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
    setSessionError(null);
    setDestination(value);
  };
  const destinationControl = scope?.mode !== "personalAssistant" && <ProjectPicker labels={t}
    value={draftTarget} projects={projects} busy={busy} select={chooseDestination} browse={() => void pickProject(true)}
    name={draftProjectName} root={draftProjectRoot} defaultRoot={appearance?.projectRoot ?? null}
    chooseRoot={chooseProjectRoot} save={(name, root) => {
      setDraftProjectName(name);
      setDraftProjectRoot(root);
      chooseDestination("new");
    }} />;
  const modelScope = scope ?? (destination.startsWith("project:") ?
    { mode: "project" as const, directory: destination.slice("project:".length) } : null);
  const modelControl = (history ? history.can_send : canSend) && <ComposerModel key={modelContext}
    labels={t.composerModel} disabled={busy} active={!!history} selection={modelSelection} triggerRef={modelTrigger}
    effective={history?.model_settings ?? null}
    load={() => invoke<ModelCatalog>("composer_models", { id: history?.id ?? null, scope: modelScope, parent: draftProjectRoot })}
    select={choice => {
      setModelOverride(choice ? { context: modelContext, choice } : null);
      setModelProblem(null);
    }} />;

  const firstComposer = <Composer 文案={t} 草稿={prompt} 更新草稿={setPrompt} 操作中={busy} 正在打开={opening} 支持发送={canSend}
    attachments={attachmentControls} goalMode={goalMode} selectGoal={chooseGoalMode} cancelGoal={cancelGoalMode}
    planMode={planMode} selectPlan={choosePlanMode} cancelPlan={() => setPlanMode(false)}
    发送受限={false} 新聊天 首条提示={assistantHome ? t.assistantTaskPrompt : undefined}
    输入框={promptInput} 发送={() => void startNewChat()}>
    {destinationControl}
    {modelControl}
  </Composer>;

  return <PlatformUX.Provider value={platform}><div className="app" onKeyDown={event => {
    if (!isCompositionKey(event.nativeEvent) && event.key === "Escape" && 窄窗口 && navigationVisible) setNavigationVisible(false);
  }}>
    <header className={integratedTitleBar ? "workbench-toolbar integrated-title-bar" : "workbench-toolbar"}>
      <button type="button" ref={navigationTrigger} className="quiet-button workbench-icon" aria-label={t.sidebar} title={t.sidebar}
        aria-controls="workspace-navigation" aria-expanded={navigationVisible}
        onClick={() => {
          if (窄窗口 && !navigationVisible) setReviewVisible(false);
          setNavigationVisible(!navigationVisible);
        }}>
        <Icon name={navigationVisible ? "sidebarClose" : "sidebarOpen"} />
      </button>
      {workbenchMenu && <TitleBarMenu labels={t.nativeMenu} openProject={() => void pickProject()}
        openSettings={() => void openSettings()} about={() => {
          void invoke("show_about", { locale }).catch(() => setMenuError("menuFailed"));
        }} />}
      {integratedTitleBar && <span className="workbench-title" ref={titleBar.drag}>Twinny</span>}
      {integratedTitleBar && <TitleBarButtons labels={t.titleBar}
        maximize={titleBar.maximize} onError={() => setMenuError("menuFailed")} />}
    </header>
    {menuError && <p className="workbench-alert" role="alert">{t[menuError]}</p>}
    {sessionError && <p className="workbench-alert" role="alert">{t[sessionError]}</p>}
    {modelProblem && <p className="workbench-alert" role="status">{t.composerModel[modelProblem]}</p>}
    {goalProblem && <p className="workbench-alert" role="status">{t.goalControl[goalProblem]}</p>}
    {project && reviewLookupFailed === project && <p className="workbench-alert" role="alert">{t.reviewRepositoryUnavailable}</p>}
    <main className="workbench">
      <aside id="workspace-navigation" className="workspace-navigation" hidden={!navigationVisible}>
        <nav aria-label={t.workspace}>
          <button className="navigation-item icon-label" disabled={busy} onClick={() => {
            showNewChat();
            if (窄窗口) setNavigationVisible(false);
          }}><Icon name="newChat" /><span className="button-label">{t.newChat}</span></button>
          <button className="navigation-item icon-label" aria-current={scope?.mode === "personalAssistant" ? "page" : undefined} disabled={busy}
            onClick={() => openScope({ mode: "personalAssistant" })}>
            <Icon name="assistant" filled={scope?.mode === "personalAssistant"} />
            <span className="button-label">{t.personalAssistant}</span>
          </button>
          <div className="workspace-heading">
            <h2>{t.projects}</h2>
            <button className="quiet-button workbench-icon" aria-label={t.addProject} title={t.addProject}
              disabled={busy} onClick={() => void pickProject()}><Icon name="addProject" /></button>
          </div>
          {等待打开启动目标 && <button type="button" className="navigation-item icon-label"
            disabled={busy || !!活动轮次} onClick={() => void openLaunchTarget()}>
            <Icon name="openProject" /><span className="button-label">{t.openLaunchTarget}</span>
          </button>}
          {projects.length > 0 && <ul className="project-list">{projects.map(directory => <li key={directory}>
            <button type="button" className="project-row icon-label" title={directory} aria-current={project === directory ? "true" : undefined}
              disabled={busy} onClick={() => openScope({ mode: "project", directory })}>
              <Icon name="project" filled={project === directory} /><span className="button-label">{projectName(directory)}</span>
            </button>
            {project === directory && !!repositories?.length &&
              <ProjectActions label={t.projectActions.replace("{project}", projectName(directory))}
                reviewLabel={t.review} reviewVisible={reviewVisible} onReview={toggleProjectReview} />}
          </li>)}</ul>}
        </nav>
        {scope && (!assistantHome || searchVisible || archived) && <div className="chat-navigation">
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
          <form id="chat-search" role="search" className="chat-search" hidden={!searchVisible} onSubmit={event => {
            event.preventDefault();
            if (busy || containsComposingInput(event.currentTarget)) return;
            setQuery(search.trim());
            void refreshSessions(scope, null, search.trim());
          }}>
            <input ref={searchInput} type="search" value={search} maxLength={512} aria-label={t.searchChats}
              placeholder={t.searchChats} onChange={event => setSearch(event.target.value)} />
            <button className="quiet-button workbench-icon" title={t.search} aria-label={t.search} disabled={busy}><Icon name="search" /></button>
          </form>
          {sessions?.length === 0 && (!history || archived || query) && <p className="navigation-status">{query ? t.noSearchResults : archived ? t.noArchivedChats : t.sessionEmpty}</p>}
          {sessions && sessions.length > 0 && <ul className="chat-list">{sessions.map(chat => <li key={chat.id}>
            <button className="session" aria-current={history?.id === chat.id ? "true" : undefined}
              title={chat.preview || t.sessionUntitled}
              disabled={busy} onClick={() => {
                if (窄窗口) setNavigationVisible(false);
                void openSession(chat.id);
              }}>{chat.preview || t.sessionUntitled}</button>
          </li>)}</ul>}
          {loadingSessions && <p className="navigation-status" role="status">{t.sessionLoading}</p>}
          {sessionError && <button className="quiet-button icon-label" disabled={busy} onClick={() => void refreshSessions(scope)}><Icon name="refresh" />{t.refresh}</button>}
          {nextCursor && <button className="quiet-button" disabled={busy} onClick={() => void refreshSessions(scope, nextCursor)}>{t.loadMore}</button>}
        </div>}
      </aside>
      <section className="conversation" aria-label={t.sessions} inert={窄窗口 && navigationVisible}>
        {trayStatus && !活动轮次 && <p className="conversation-progress" role="status">{t.runningEmpty}</p>}
        {assistantHome ? <AssistantWorkspace labels={t} composer={firstComposer}
          sessions={query || archived ? null : sessions} loading={loadingSessions} busy={busy}
          onOpen={id => void openSession(id)} onSettings={() => void openSettings()}
          onHistory={() => { setNavigationVisible(true); setSearchVisible(true); }} />
          : !history && !historyError && <div className="workspace-empty">
            <h1>{t.welcome}</h1>
            {firstComposer}
            {opening && <p className="conversation-progress" role="status">{t.historyLoading}</p>}
          </div>}
        {historyError && <div className="workspace-empty">
          <p role="alert">{t.historyFailed}</p>
          <button className="quiet-button" onClick={showNewChat}>{t.newChat}</button>
        </div>}
        {history && <div className="conversation-content">
          <div className="conversation-stream" ref={conversationStream} tabIndex={-1}>
            <h1 className="conversation-title" title={chatTitle}>{chatTitle}</h1>
            {forkedChat === history.id && <p className="conversation-live" role="status">{t.resumedBranchStatus}</p>}
            {history.recovered_turn_status && <p role="status">{t.recoveredStatus} · {reviewField(history.recovered_turn_status, locale)}</p>}
            {history.entries.length > 0 ? <ol className="messages">{history.entries.map((entry, index) => <li key={index} data-kind={entry.kind}>
              {!entry.problem && entry.kind !== "plan" && <span className="sr-only">{entry.kind === "userMessage" ? t.user : t.assistant}</span>}
              {entry.kind !== "plan" && entry.text && <p className="message">{entry.text}</p>}
              {entry.kind === "plan" && <SessionPlan labels={t.planControl} text={entry.text}
                revise={entry.plan_id === history.executable_plan && history.can_send && !busy && !turnError ? choosePlanMode : undefined}
                execute={entry.plan_id === history.executable_plan && history.can_send && !busy && !turnError && !goalMode && goal?.status !== "active"
                  ? () => void sendTurn(history, t.planControl.executionPrompt, undefined, entry.plan_id) : undefined} />}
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
            </li>)}</ol> : !goal && <p>{t.historyEmpty}</p>}
            {停止失败 && <p role="alert">{t.stopTurnFailed}</p>}
            {live.status && <p className="conversation-live" role="status">{t[live.status as "turnRunning" | "approvalPending" | "turnExecutionFailed" | "turnInterrupted" | "providerRetryWaiting"]}</p>}
            {待审批 && <section className="approval-card" aria-labelledby="approval-title" ref={审批区}>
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
            {Object.entries(live.items).map(([id, value]) => <p className="message" key={id}>{value}</p>)}
            {planProgress && <SessionPlan labels={t.planControl} progress={planProgress} running={!!活动轮次} />}
            {planProblem && <p role="alert">{t.planControl[planProblem]}</p>}
            {turnError && <p role="alert">{t[turnError]}</p>}
            {(turnError === "turnUnknown" || turnError === "approvalUnhandled") &&
              <button className="quiet-button" onClick={() => void recoverTurn()} disabled={opening}>{t.checkTurn}</button>}
          </div>
          {goal && <SessionGoalBar key={history.id} goal={goal} labels={t} locale={locale}
            disabled={busy || !!turnError} readOnly={!history.can_send} stale={goalState === "error"}
            refresh={() => void refreshGoal(history.id)}
            change={change => void changeGoal(history.id, change)} />}
          {!goal && goalState === "error" && <div className="goal-load-error">
            <span role="status">{t.goalFailed}</span>
            <button type="button" className="quiet-button" onClick={() => void refreshGoal(history.id)}>{t.goalRefresh}</button>
          </div>}
          <Composer 文案={t} 草稿={prompt} 更新草稿={setPrompt} 操作中={busy} 正在打开={opening} 支持发送={history.can_send} attachments={attachmentControls}
            reconnect={scope && !archived && !history.can_send && !turnError && (resumeTarget || resumeProblem || opening || !history.entries.at(-1)?.problem || history.entries.at(-1)?.problem?.recovered) ? {
              run: () => void reconnectChat(),
              action: resumeTarget?.fork ? t.confirmForkChat : resumeTarget ? t.confirmResumeChat : t.reconnectChat,
              cancel: resumeTarget ? () => { setResumeTarget(null); promptInput.current?.focus(); } : undefined,
              message: resumeTarget ? (resumeTarget.fork ? t.resumeForkContext : t.resumeContext).replace("{provider}", resumeTarget.provider).replace("{model}", resumeTarget.model).replace("{receiver}", resumeTarget.receiver)
                : opening ? t.reconnectingChat : resumeProblem ? t[resumeProblem] : t.historyReadOnly,
            } : undefined}
            goalMode={goalMode} selectGoal={goalState === "loaded" && !goal && !turnError ? chooseGoalMode : undefined} cancelGoal={cancelGoalMode}
            planMode={planMode} selectPlan={!turnError && goal?.status !== "active" ? choosePlanMode : undefined} cancelPlan={() => setPlanMode(false)}
            发送受限={!!turnError || (goalMode && (!!goal || goalState !== "loaded"))} 新聊天={false} 输入框={promptInput}
            发送={() => void (goalMode ? saveDraftGoal(history.id, prompt) : sendTurn(history, prompt))}
            停止={活动轮次 && !停止不可重试 ? () => void 停止当前轮次(history.id, 活动轮次) : undefined} 等待停止={停止已请求}>
            {modelControl}
          </Composer>
        </div>}
      </section>
      {project && !!repositories?.length && <aside className="kody-panel" id="kody-panel" ref={reviewPanel}
        aria-label={t.review} tabIndex={-1} hidden={!reviewVisible}>
        <ReviewPanel key={project} workspace={project} locale={locale} repositories={repositories} close={() => {
          setReviewVisible(false);
          navigationTrigger.current?.focus();
        }} />
      </aside>}
    </main>
    {quitConfirmation && <QuitConfirmation labels={t} dismiss={() => setQuitConfirmation(false)} />}
  </div></PlatformUX.Provider>;
}

observeInputComposition();
createRoot(document.getElementById("root")!).render(
  location.hash === "#settings" ? <SettingsWindow /> : <App />,
);
