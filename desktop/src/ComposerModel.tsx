import { useEffect, useId, useRef, useState } from "react";
import { Channel, invoke } from "@tauri-apps/api/core";
import { Icon } from "./Icon";
import { isCompositionKey } from "./composition";
import type messages from "./messages.json";

type Labels = (typeof messages)["en-US"]["composerModel"];
export type ModelChoice = { provider: string | null; model: string; effort: string | null };
export type ModelCatalog = { provider: string | null; configuredModel: string | null; configuredEffort: string | null;
  catalogUnconfirmed: boolean;
  models: { model: string; displayName: string; defaultReasoningEffort: string | null;
    supportedReasoningEfforts: { reasoningEffort: string }[] }[] };
type CatalogState = { status: "loading" } | { status: "error" } | { status: "ready"; catalog: ModelCatalog };

export async function 读取模型目录(参数: object, signal: AbortSignal): Promise<ModelCatalog> {
  const request = crypto.getRandomValues(new Uint32Array(1))[0];
  const started = new Channel<null>();
  const cancel = () => { void invoke("cancel_composer_models", { request }).catch(() => {}); };
  let finished = false;
  started.onmessage = () => {
    if (finished) return;
    if (signal.aborted) cancel();
    else signal.addEventListener("abort", cancel, { once: true });
  };
  try {
    return await invoke<ModelCatalog>("composer_models", { ...参数, request, started });
  } finally {
    finished = true;
    signal.removeEventListener("abort", cancel);
  }
}

export function 模型显示名称(编号: string) {
  return 编号.replace(/^gpt-(\d+(?:\.\d+)?)(?:-(sol|luna|terra))?$/i, (_, 版本: string, 变体?: string) =>
    `GPT-${版本}${变体 ? " " + 变体[0].toUpperCase() + 变体.slice(1) : ""}`);
}

export function ComposerModel({ labels, disabled, active, selection, effective, load, select, openSettings, triggerRef }: {
  labels: Labels; disabled: boolean; active: boolean; selection: ModelChoice | null; effective: ModelChoice | null;
  load: (signal: AbortSignal) => Promise<ModelCatalog>; select: (selection: ModelChoice | null) => void;
  openSettings: () => void;
  triggerRef?: React.RefObject<HTMLButtonElement | null>;
}) {
  const [open, setOpen] = useState(false);
  const [state, setState] = useState<CatalogState | null>(null);
  const target = useRef<HTMLDivElement>(null);
  const internalTrigger = useRef<HTMLButtonElement>(null);
  const trigger = triggerRef ?? internalTrigger;
  const panel = useRef<HTMLDivElement>(null);
  const pending = useRef<AbortController | null>(null);
  const panelId = useId();
  const [catalog, setCatalog] = useState<ModelCatalog | null>(null);
  const 读取目录 = useRef(load);
  读取目录.current = load;
  const modelId = selection?.model ?? effective?.model ?? catalog?.configuredModel ?? null;
  const chosen = catalog?.models.find(item => item.model === modelId);
  const effortText = (effort: string) => labels.efforts[effort as keyof Labels["efforts"]] ?? effort;

  async function refresh() {
    pending.current?.abort();
    const request = new AbortController();
    pending.current = request;
    setState({ status: "loading" });
    try {
      const catalog = await 读取目录.current(request.signal);
      if (!request.signal.aborted) {
        setCatalog(catalog);
        setState({ status: "ready", catalog });
      }
    } catch {
      if (!request.signal.aborted) setState({ status: "error" });
    } finally {
      if (pending.current === request) pending.current = null;
    }
  }
  function close() {
    pending.current?.abort();
    setOpen(false);
  }
  useEffect(() => () => pending.current?.abort(), []);
  useEffect(() => {
    if (!open) return;
    function outside(event: PointerEvent) {
      if (event.target instanceof Node && !target.current?.contains(event.target)) close();
    }
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  }, [open]);

  function toggle() {
    if (open) close();
    else {
      setOpen(true);
      void refresh();
    }
  }

  const 实际模型 = active ? effective?.model : modelId;
  const 显示名称 = catalog?.models.find(item => item.model === 实际模型)?.displayName;
  const name = 显示名称 || (实际模型 ? 模型显示名称(实际模型) : labels.choose);
  const selectedEffort = active ? effective?.effort
    : selection ? selection.effort ?? chosen?.defaultReasoningEffort : effective?.effort ?? catalog?.configuredEffort;
  const effort = selectedEffort ? effortText(selectedEffort) : "";
  const 配置选择 = catalog?.catalogUnconfirmed && catalog.configuredModel
    ? { provider: catalog.provider, model: catalog.configuredModel, effort: catalog.configuredEffort } : null;
  const 配置名称 = 配置选择
    ? [模型显示名称(配置选择.model), 配置选择.effort && effortText(配置选择.effort)].filter(Boolean).join(" · ") : "";
  return <div className="composer-model" ref={target}
    onBlur={event => { if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget)) close(); }}
    onKeyDown={event => {
      if (!open || isCompositionKey(event.nativeEvent)) return;
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        close();
        trigger.current?.focus();
      } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        const items = Array.from(panel.current?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)") ?? []);
        if (!items.length) return;
        event.preventDefault();
        const index = items.indexOf(document.activeElement as HTMLButtonElement);
        const nextIndex = index < 0 ? (event.key === "ArrowDown" ? 0 : items.length - 1)
          : (index + (event.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
        items[nextIndex].focus();
      }
    }}>
    <button type="button" className="quiet-button icon-label composer-model-trigger" ref={trigger}
      aria-label={name === labels.choose ? name : [labels.label, name, effort].filter(Boolean).join(" · ")}
      aria-expanded={open} aria-controls={open ? panelId : undefined} title={[name, effort].filter(Boolean).join(" · ")}
      onClick={toggle}
      onKeyDown={event => {
        if (event.key === "ArrowDown" && !open && !isCompositionKey(event.nativeEvent)) {
          event.preventDefault();
          toggle();
        }
      }}>
      <span className="button-label">{name}</span>
      {effort && <span className="model-effort-current">{effort}</span>}
      <Icon name="expand" />
    </button>
    {open && <div className="project-picker-menu composer-model-menu" ref={panel} id={panelId}>
      {state?.status === "loading" && <p role="status">{labels.loading}</p>}
      {state?.status === "error" && <>
        <p role="status">{labels.unavailable}</p>
        <button type="button" className="quiet-button" disabled={disabled} onClick={() => void refresh()}>{labels.retry}</button>
      </>}
      {state?.status === "ready" && catalog && <>
        <button type="button" className="quiet-button icon-label" aria-current={!selection ? "true" : undefined}
          disabled={disabled} onClick={() => select(null)}>
          <span className="button-label">{active ? labels.inheritSession : labels.inheritConfig}</span>
        </button>
        {catalog.models.length === 0 && <p role="status">{catalog.catalogUnconfirmed ? labels.configOnly : labels.empty}</p>}
        {active && 配置选择 && <button type="button" className="quiet-button icon-label" disabled={disabled}
          aria-current={selection?.model === 配置选择.model && selection.effort === 配置选择.effort ? "true" : undefined}
          onClick={() => select(配置选择)}>{labels.useProviderConfig} · {配置名称}</button>}
        <div className="composer-model-options" role="group" aria-label={labels.label}>
          {catalog.models.map(item => <button type="button" key={item.model} className="quiet-button icon-label"
            disabled={disabled} aria-current={item.model === selection?.model ? "true" : undefined}
            title={item.displayName} onClick={() => select({ provider: catalog.provider, model: item.model, effort: null })}>
            <span className="button-label">{item.displayName}</span>
          </button>)}
        </div>
        {chosen && chosen.supportedReasoningEfforts.length > 0 && <div className="composer-effort">
          <span>{labels.reasoning}</span>
          <div className="composer-effort-options" role="group" aria-label={labels.reasoning}>
            <button type="button" className="quiet-button" aria-pressed={selection?.effort == null}
              disabled={disabled}
              onClick={() => select({ provider: catalog.provider, model: chosen.model, effort: null })}>{labels.defaultEffort}</button>
            {chosen.supportedReasoningEfforts.map(({ reasoningEffort }) =>
              <button type="button" className="quiet-button" key={reasoningEffort}
                aria-pressed={selection?.effort === reasoningEffort} disabled={disabled}
                onClick={() => select({ provider: catalog.provider, model: chosen.model, effort: reasoningEffort })}>
                {effortText(reasoningEffort)}
              </button>
            )}
          </div>
        </div>}
      </>}
      <div className="composer-model-settings">
        <button type="button" className="quiet-button icon-label" onClick={() => {
          trigger.current?.focus({ preventScroll: true });
          close();
          openSettings();
        }}>
          <Icon name="providers" />
          <span className="button-label">{labels.settings}</span>
        </button>
      </div>
    </div>}
  </div>;
}
