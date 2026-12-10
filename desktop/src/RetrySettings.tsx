import { invoke } from "@tauri-apps/api/core";
import { useId, useState } from "react";
import type { FormEvent } from "react";
import messages from "./messages.json";
import { ResetSettingButton } from "./ResetSettingButton";
import { containsComposingInput } from "./composition";

type Field = "request" | "stream";
type Defaults = {
  domain: string;
  limit: number;
  defaults: { requestMaxRetries: number | null; streamMaxRetries: number | null };
  atDefault: Record<Field, boolean>;
};
type Provider = {
  domain: string;
  provider: string;
  limit: number;
  request: number | null;
  stream: number | null;
  version: string | null;
  atDefault: Record<Field, boolean>;
};
type Labels = (typeof messages)["en-US"]["retry"];
type DefaultOperation =
  | { action: "readDefaults" | "resetDefaults" }
  | { action: "setDefault"; field: Field; count: number | null };
type ProviderEdit =
  | { action: "setProvider"; field: Field; count: number }
  | { action: "resetProvider"; field?: Field };

function RetryField({ label, groupLabel, value, limit, disabled, inherit, range, saveLabel, onSave, reset }: {
  label: string;
  groupLabel: string;
  value: number | null;
  limit: number;
  disabled: boolean;
  inherit?: string;
  range: string;
  saveLabel: string;
  onSave: (count: number | null) => void;
  reset?: { label: string; atDefault: boolean; onReset: () => void };
}) {
  const [input, setInput] = useState(value === null ? "" : String(value));
  const count = input === "" ? null : Number(input);
  const setting = [label, groupLabel].join(" · ");
  const inputId = useId();
  const rangeId = useId();
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (disabled || (count === null && !inherit) || containsComposingInput(event.currentTarget)) return;
    if (count !== null && (!Number.isSafeInteger(count) || count < 0 || count > limit)) return;
    onSave(count);
  }
  return (
    <form className="setting-row" onSubmit={submit}>
      <label htmlFor={inputId}>{label}</label>
      <div className="retry-field-controls">
        <div className="setting-number">
          <input id={inputId} aria-label={setting} aria-describedby={rangeId} type="number" min={0} max={limit} step={1}
            value={input} placeholder={inherit} disabled={disabled} onChange={event => setInput(event.target.value)} />
          <small id={rangeId}>{range.replace("{max}", String(limit))}</small>
        </div>
        <div className="settings-actions">
          <button aria-label={[saveLabel, setting].join(" · ")}
            disabled={disabled || count === value || (count === null && !inherit)}>{saveLabel}</button>
          {reset && <ResetSettingButton {...reset} setting={setting} disabled={disabled} />}
        </div>
      </div>
    </form>
  );
}

export function RetrySettings({ labels }: { labels: Labels }) {
  const [defaults, setDefaults] = useState<Defaults | null>(null);
  const [provider, setProvider] = useState<Provider | null>(null);
  const [name, setName] = useState("");
  const providerGroup = provider ? [labels.provider, provider.provider].join(" · ") : labels.provider;
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<{ text: "saved" | "writeUnconfirmed" | "defaultsUnavailable" | "providerUnavailable"; error: boolean } | null>(null);

  async function loadDefaults(operation: DefaultOperation = { action: "readDefaults" }) {
    const edit = operation.action !== "readDefaults";
    setBusy(true);
    setFeedback(null);
    try {
      setDefaults(await invoke<Defaults>("retry_settings", { operation }));
      if (edit) setFeedback({ text: "saved", error: false });
    } catch {
      setDefaults(null);
      setFeedback({ text: edit ? "writeUnconfirmed" : "defaultsUnavailable", error: true });
    } finally {
      setBusy(false);
    }
  }

  async function loadProvider(edit?: ProviderEdit) {
    const providerName = name.trim();
    if (!providerName || (edit && !provider?.version)) return;
    setBusy(true);
    setFeedback(null);
    try {
      const operation = edit
        ? { ...edit, provider: providerName, version: provider?.version }
        : { action: "readProvider", provider: providerName };
      setProvider(await invoke<Provider>("retry_settings", { operation }));
      if (edit) setFeedback({ text: "saved", error: false });
    } catch {
      setProvider(null);
      setFeedback({ text: edit ? "writeUnconfirmed" : "providerUnavailable", error: true });
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="retry-settings">
      <p>{labels.effect}</p>
      {(defaults || provider) && <p className="message">{labels.domain} {(defaults || provider)?.domain}</p>}
      <h2>{labels.defaults}</h2>
      <button disabled={busy} onClick={() => void loadDefaults()}>{labels.readDefaults}</button>
      {defaults && (
        <>
          <RetryField key={String(defaults.defaults.requestMaxRetries)} label={labels.request}
            groupLabel={labels.defaults} value={defaults.defaults.requestMaxRetries} limit={defaults.limit} disabled={busy} inherit={labels.inherit}
            range={labels.range} saveLabel={labels.save} onSave={count => void loadDefaults({ action: "setDefault", field: "request", count })}
            reset={{ label: labels.reset, atDefault: defaults.atDefault.request, onReset: () =>
              void loadDefaults({ action: "setDefault", field: "request", count: null }) }} />
          <RetryField key={`stream-${defaults.defaults.streamMaxRetries}`} label={labels.stream}
            groupLabel={labels.defaults} value={defaults.defaults.streamMaxRetries} limit={defaults.limit} disabled={busy} inherit={labels.inherit}
            range={labels.range} saveLabel={labels.save} onSave={count => void loadDefaults({ action: "setDefault", field: "stream", count })}
            reset={{ label: labels.reset, atDefault: defaults.atDefault.stream, onReset: () =>
              void loadDefaults({ action: "setDefault", field: "stream", count: null }) }} />
          <ResetSettingButton label={labels.resetGroup} setting={labels.defaults} disabled={busy} showLabel
            atDefault={defaults.atDefault.request && defaults.atDefault.stream}
            onReset={() => void loadDefaults({ action: "resetDefaults" })} />
        </>
      )}
      <h2>{labels.provider}</h2>
      <form onSubmit={event => {
        event.preventDefault();
        if (!containsComposingInput(event.currentTarget)) void loadProvider();
      }}>
        <label>
          {labels.providerId}
          <input value={name} required disabled={busy} maxLength={256}
            onChange={event => { setName(event.target.value); setProvider(null); }} />
        </label>
        <button disabled={busy || !name.trim()}>{labels.readProvider}</button>
      </form>
      {provider && (
        <>
          {!provider.version && <p>{labels.readOnly}</p>}
          <RetryField key={`provider-request-${provider.request}-${provider.atDefault.request}`} label={labels.request}
            groupLabel={providerGroup} value={provider.request} limit={provider.limit} disabled={busy || !provider.version}
            range={labels.range} saveLabel={labels.save} onSave={count => { if (count !== null) void loadProvider({ action: "setProvider", field: "request", count }); }}
            reset={{ label: labels.reset, atDefault: provider.atDefault.request, onReset: () =>
              void loadProvider({ action: "resetProvider", field: "request" }) }} />
          <RetryField key={`provider-stream-${provider.stream}-${provider.atDefault.stream}`} label={labels.stream}
            groupLabel={providerGroup} value={provider.stream} limit={provider.limit} disabled={busy || !provider.version}
            range={labels.range} saveLabel={labels.save} onSave={count => { if (count !== null) void loadProvider({ action: "setProvider", field: "stream", count }); }}
            reset={{ label: labels.reset, atDefault: provider.atDefault.stream, onReset: () =>
              void loadProvider({ action: "resetProvider", field: "stream" }) }} />
          <ResetSettingButton label={labels.resetGroup} setting={providerGroup} disabled={busy || !provider.version} showLabel
            atDefault={provider.atDefault.request && provider.atDefault.stream}
            onReset={() => void loadProvider({ action: "resetProvider" })} />
        </>
      )}
      {busy && <p role="status">{labels.loading}</p>}
      {feedback && <p role={feedback.error ? "alert" : "status"}>{labels[feedback.text]}</p>}
    </div>
  );
}
