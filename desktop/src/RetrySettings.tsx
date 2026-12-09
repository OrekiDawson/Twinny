import { invoke } from "@tauri-apps/api/core";
import { useState } from "react";
import type { FormEvent } from "react";
import messages from "./messages.json";

type Field = "request" | "stream";
type Defaults = {
  domain: string;
  limit: number;
  defaults: { requestMaxRetries: number | null; streamMaxRetries: number | null };
};
type Provider = {
  domain: string;
  provider: string;
  limit: number;
  request: number | null;
  stream: number | null;
  version: string | null;
};
type Labels = (typeof messages)["en-US"]["retry"];

function RetryField({ label, value, limit, disabled, inherit, saveLabel, onSave }: {
  label: string;
  value: number | null;
  limit: number;
  disabled: boolean;
  inherit?: string;
  saveLabel: string;
  onSave: (count: number | null) => void;
}) {
  const [input, setInput] = useState(value === null ? "" : String(value));
  const count = input === "" ? null : Number(input);
  function submit(event: FormEvent) {
    event.preventDefault();
    if (disabled || (count === null && !inherit)) return;
    if (count !== null && (!Number.isSafeInteger(count) || count < 0 || count > limit)) return;
    onSave(count);
  }
  return (
    <form onSubmit={submit}>
      <label>
        {label}
        <input type="number" min={0} max={limit} step={1} value={input}
          placeholder={inherit} disabled={disabled} onChange={event => setInput(event.target.value)} />
      </label>
      <button disabled={disabled || count === value || (count === null && !inherit)}>{saveLabel}</button>
    </form>
  );
}

export function RetrySettings({ labels }: { labels: Labels }) {
  const [defaults, setDefaults] = useState<Defaults | null>(null);
  const [provider, setProvider] = useState<Provider | null>(null);
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<{ text: string; error: boolean } | null>(null);

  async function loadDefaults(edit?: { field: Field; count: number | null }) {
    setBusy(true);
    setFeedback(null);
    try {
      const operation = edit ? { action: "setDefault", ...edit } : { action: "readDefaults" };
      setDefaults(await invoke<Defaults>("retry_settings", { operation }));
      if (edit) setFeedback({ text: labels.saved, error: false });
    } catch {
      setDefaults(null);
      setFeedback({ text: edit ? labels.writeUnconfirmed : labels.defaultsUnavailable, error: true });
    } finally {
      setBusy(false);
    }
  }

  async function loadProvider(edit?: { field: Field; count: number }) {
    const providerName = name.trim();
    if (!providerName || (edit && !provider?.version)) return;
    setBusy(true);
    setFeedback(null);
    try {
      const operation = edit
        ? { action: "setProvider", provider: providerName, version: provider?.version, ...edit }
        : { action: "readProvider", provider: providerName };
      setProvider(await invoke<Provider>("retry_settings", { operation }));
      if (edit) setFeedback({ text: labels.saved, error: false });
    } catch {
      setProvider(null);
      setFeedback({ text: edit ? labels.writeUnconfirmed : labels.providerUnavailable, error: true });
    } finally {
      setBusy(false);
    }
  }

  return (
    <details className="retry-settings">
      <summary>{labels.title}</summary>
      <p>{labels.effect}</p>
      {(defaults || provider) && <p className="message">{labels.domain} {(defaults || provider)?.domain}</p>}
      <h2>{labels.defaults}</h2>
      <button disabled={busy} onClick={() => void loadDefaults()}>{labels.readDefaults}</button>
      {defaults && (
        <>
          <RetryField key={String(defaults.defaults.requestMaxRetries)} label={labels.request}
            value={defaults.defaults.requestMaxRetries} limit={defaults.limit} disabled={busy} inherit={labels.inherit}
            saveLabel={labels.save} onSave={count => void loadDefaults({ field: "request", count })} />
          <RetryField key={`stream-${defaults.defaults.streamMaxRetries}`} label={labels.stream}
            value={defaults.defaults.streamMaxRetries} limit={defaults.limit} disabled={busy} inherit={labels.inherit}
            saveLabel={labels.save} onSave={count => void loadDefaults({ field: "stream", count })} />
        </>
      )}
      <h2>{labels.provider}</h2>
      <form onSubmit={event => { event.preventDefault(); void loadProvider(); }}>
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
          <RetryField key={`provider-request-${provider.request}`} label={labels.request}
            value={provider.request} limit={provider.limit} disabled={busy || !provider.version}
            saveLabel={labels.save} onSave={count => { if (count !== null) void loadProvider({ field: "request", count }); }} />
          <RetryField key={`provider-stream-${provider.stream}`} label={labels.stream}
            value={provider.stream} limit={provider.limit} disabled={busy || !provider.version}
            saveLabel={labels.save} onSave={count => { if (count !== null) void loadProvider({ field: "stream", count }); }} />
        </>
      )}
      {busy && <p role="status">{labels.loading}</p>}
      {feedback && <p role={feedback.error ? "alert" : "status"}>{feedback.text}</p>}
    </details>
  );
}
