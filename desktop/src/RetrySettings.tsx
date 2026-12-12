import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useId, useRef, useState } from "react";
import type messages from "./messages.json";
import { ResetSettingButton } from "./ResetSettingButton";
import { containsComposingInput } from "./composition";

type Field = "request" | "stream";
type Labels = (typeof messages)["en-US"]["retry"];
type Snapshot = {
  limit: number;
  defaults?: { requestMaxRetries: number | null; streamMaxRetries: number | null };
  request?: number | null;
  stream?: number | null;
  version?: string | null;
  atDefault: Record<Field, boolean>;
};

function RetryField({ label, description, value, inherited, limit, disabled, labels, save, reset }: {
  label: string; description: string; value: number | null; inherited: boolean;
  limit: number | undefined; disabled: boolean; labels: Labels;
  save: (count: number | null) => void; reset: () => void;
}) {
  const [input, setInput] = useState(inherited || value === null ? "" : String(value));
  const [invalid, setInvalid] = useState(false);
  const 数值输入框 = useRef<HTMLInputElement>(null);
  const field = useId();
  const hint = useId();
  const initial = inherited || value === null ? "" : String(value);
  function commit() {
    if (disabled) return;
    if (数值输入框.current?.validity.badInput) {
      setInvalid(true);
      return;
    }
    if (input === initial) return;
    if (input === "") { save(null); return; }
    const count = Number(input);
    if (limit !== undefined && Number.isSafeInteger(count) && count >= 0 && count <= limit) {
      save(count);
    } else {
      setInvalid(true);
    }
  }
  return <form className="setting-row" onSubmit={event => {
    event.preventDefault();
    if (!containsComposingInput(event.currentTarget)) commit();
  }}>
    <label htmlFor={field}>{label}<small id={hint} className="settings-path">
      {invalid ? labels.range.replace("{max}", String(limit)) : description}
    </small></label>
    <div className="setting-controls">
      <input ref={数值输入框} id={field} aria-describedby={hint} aria-invalid={invalid || undefined} type="number" min={0} max={limit} step={1}
        placeholder={labels.inherit} value={input} disabled={disabled}
        onChange={event => { setInput(event.target.value); setInvalid(false); }}
        onBlur={event => {
          if (!event.relatedTarget?.closest("[data-retry-reset]") && !containsComposingInput(event.currentTarget)) commit();
        }} />
      <span data-retry-reset>
        <ResetSettingButton label={labels.reset} setting={label} atDefault={inherited} disabled={disabled} onReset={reset} />
      </span>
    </div>
  </form>;
}

export function RetrySettings({ labels, provider }: { labels: Labels; provider?: string }) {
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [phase, setPhase] = useState<"loading" | "saving" | null>("loading");
  const [feedback, setFeedback] = useState<"saved" | "writeUnconfirmed" | "defaultsUnavailable" | "providerUnavailable" | null>(null);
  const [revision, setRevision] = useState(0);
  const active = useRef(false);
  const pending = useRef(false);

  const load = useCallback(async (operation: Record<string, unknown>, editing = false) => {
    if (pending.current) return;
    pending.current = true;
    setPhase(editing ? "saving" : "loading");
    setFeedback(null);
    try {
      const updated = await invoke<Snapshot>("retry_settings", { operation });
      if (active.current) {
        setSnapshot(updated);
        if (editing) setFeedback("saved");
      }
    } catch {
      if (active.current) setFeedback(editing ? "writeUnconfirmed" : provider ? "providerUnavailable" : "defaultsUnavailable");
    } finally {
      pending.current = false;
      if (active.current) {
        setPhase(null);
        setRevision(previous => previous + 1);
      }
    }
  }, [provider]);

  function read() {
    return provider ? { action: "readProvider", provider } : { action: "readDefaults" };
  }

  useEffect(() => {
    active.current = true;
    void load(provider ? { action: "readProvider", provider } : { action: "readDefaults" });
    return () => { active.current = false; };
  }, [load, provider]);

  function save(field: Field, count: number | null) {
    if (!provider) {
      void load({ action: "setDefault", field, count }, true);
    } else if (snapshot?.version) {
      void load(count === null ? { action: "resetProvider", provider, field, version: snapshot.version }
        : { action: "setProvider", provider, field, count, version: snapshot.version }, true);
    }
  }

  function resetGroup() {
    if (!provider) void load({ action: "resetDefaults" }, true);
    else if (snapshot?.version) void load({ action: "resetProvider", provider, version: snapshot.version }, true);
  }

  const disabled = !snapshot || phase !== null || (!!provider && !snapshot.version);
  const alert = feedback && feedback !== "saved";
  return <div className="retry-settings">
    <RetryField key={`request-${revision}`} label={labels.request} description={labels.requestDescription}
      value={snapshot?.defaults?.requestMaxRetries ?? snapshot?.request ?? null}
      inherited={snapshot?.atDefault.request ?? false} limit={snapshot?.limit} disabled={disabled}
      labels={labels} save={count => save("request", count)} reset={() => save("request", null)} />
    <RetryField key={`stream-${revision}`} label={labels.stream} description={labels.streamDescription}
      value={snapshot?.defaults?.streamMaxRetries ?? snapshot?.stream ?? null}
      inherited={snapshot?.atDefault.stream ?? false} limit={snapshot?.limit} disabled={disabled}
      labels={labels} save={count => save("stream", count)} reset={() => save("stream", null)} />
    <div data-retry-reset className="retry-group-actions">
      <ResetSettingButton label={labels.resetGroup} setting={labels.title} disabled={disabled} showLabel
        atDefault={!!snapshot && snapshot.atDefault.request && snapshot.atDefault.stream} onReset={resetGroup} />
    </div>
    <div className="settings-feedback">
      {phase && <span role="status">{phase === "saving" ? labels.saving : labels.loading}</span>}
      {feedback && <span role={alert ? "alert" : "status"}>{labels[feedback]}</span>}
      {alert && <button type="button" className="quiet-button" onClick={() => void load(read())}>{labels.retry}</button>}
      {provider && snapshot && !snapshot.version && !feedback && <span>{labels.readOnly}</span>}
    </div>
  </div>;
}
