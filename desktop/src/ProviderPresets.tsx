import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import type { FormEvent } from "react";
import messages from "./messages.json";
import { ResetSettingButton } from "./ResetSettingButton";
import { containsComposingInput } from "./composition";
import { RetrySettings } from "./RetrySettings";
import { SettingsSelect } from "./SettingsSelect";

type Labels = (typeof messages)["en-US"]["providers"];
type RetryLabels = (typeof messages)["en-US"]["retry"];
type ConfiguredProvider = { id: string; name: string; protocol: "responses" | "chat" | "unknown" };
type Preset = {
  id: string;
  name: string;
  codexBaseUrl: string;
  keyEnvironmentVariable: string;
  verification: { inference: string; codexVersion?: string };
};

export function ProviderPresets({ labels, retryLabels }: { labels: Labels; retryLabels: RetryLabels }) {
  const [presets, setPresets] = useState<Preset[]>([]);
  const [selected, setSelected] = useState("");
  const [endpoint, setEndpoint] = useState("");
  const [model, setModel] = useState("");
  const [effort, setEffort] = useState("");
  const [preview, setPreview] = useState("");
  const [error, setError] = useState<"unavailable" | "invalid" | null>(null);
  const [busy, setBusy] = useState(false);
  const [configured, setConfigured] = useState<ConfiguredProvider[] | null>(null);
  const [configuredUnavailable, setConfiguredUnavailable] = useState(false);
  const [configuredRequest, setConfiguredRequest] = useState(0);
  const [advancedProvider, setAdvancedProvider] = useState<string | null>(null);
  const preset = presets.find(item => item.id === selected);

  useEffect(() => {
    let active = true;
    invoke<{ providers: Preset[] }>("provider_presets").then(
      catalog => { if (active) setPresets(catalog.providers); },
      () => { if (active) setError("unavailable"); },
    );
    return () => { active = false; };
  }, []);

  useEffect(() => {
    let active = true;
    invoke<ConfiguredProvider[]>("configured_providers").then(
      providers => { if (active) setConfigured(providers); },
      () => { if (active) setConfiguredUnavailable(true); },
    );
    return () => { active = false; };
  }, [configuredRequest]);

  function select(id: string) {
    const next = presets.find(item => item.id === id);
    setSelected(id);
    setEndpoint(next?.codexBaseUrl ?? "");
    setModel("");
    setEffort("");
    setPreview("");
    setError(null);
  }

  async function loadProfile(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!preset || busy || containsComposingInput(event.currentTarget)) return;
    setError(null);
    setPreview("");
    setBusy(true);
    try {
      const profile = await invoke<{ profile: string }>("preview_provider", {
        provider: preset.id, endpoint: endpoint.trim(), model: model.trim() || null, effort: effort || null,
      });
      setPreview(profile.profile);
    } catch {
      setError("invalid");
    } finally {
      setBusy(false);
    }
  }

  return <>
    <section aria-label={labels.configured}>
      <h2>{labels.configured}</h2>
      {configuredUnavailable ? <div className="settings-actions">
        <p role="status">{labels.configuredUnavailable}</p>
        <button type="button" className="quiet-button" onClick={() => {
          setConfiguredUnavailable(false);
          setConfiguredRequest(last => last + 1);
        }}>{retryLabels.retry}</button>
      </div>
        : configured === null ? <p role="status">{labels.configuredLoading}</p>
        : configured.length === 0 ? <p>{labels.configuredEmpty}</p>
        : configured.map(item => <details key={item.id} className="settings-disclosure"
          open={advancedProvider === item.id}
          onToggle={event => {
            if (event.currentTarget.open) setAdvancedProvider(item.id);
            else setAdvancedProvider(active => active === item.id ? null : active);
          }}>
          <summary>{item.name}</summary>
          <p className="settings-path">{labels.protocols[item.protocol]}</p>
          {advancedProvider === item.id && <RetrySettings key={item.id} labels={retryLabels} provider={item.id} />}
        </details>)}
    </section>
    <h2>{labels.title}</h2>
    <form className="provider-settings" onSubmit={loadProfile}>
      <div className="setting-row">
        <label htmlFor="preset-provider">{labels.provider}</label>
        <div className="setting-controls">
          <SettingsSelect id="preset-provider" label={labels.provider} value={selected} disabled={busy} onChange={select}
            options={[{ value: "", label: labels.select }, ...presets.map(item => ({ value: item.id, label: item.name }))]} />
        </div>
      </div>
      {preset && <>
        <div className="setting-row">
          <label htmlFor="preset-model">{labels.model}</label>
          <div className="setting-controls">
            <input id="preset-model" value={model} maxLength={256} disabled={busy}
              onChange={event => { setModel(event.target.value); setPreview(""); }} />
            <ResetSettingButton label={labels.reset} setting={labels.model} atDefault={!model}
              disabled={busy} onReset={() => { setModel(""); setPreview(""); }} />
          </div>
        </div>
        <div className="setting-row">
          <label htmlFor="preset-effort">{labels.effort}</label>
          <div className="setting-controls">
            <SettingsSelect id="preset-effort" label={labels.effort} value={effort} disabled={busy}
              onChange={value => { setEffort(value); setPreview(""); }}
              options={Object.entries(labels.efforts).map(([value, label]) => ({ value, label }))} />
            <ResetSettingButton label={labels.reset} setting={labels.effort} atDefault={!effort}
              disabled={busy} onReset={() => { setEffort(""); setPreview(""); }} />
          </div>
        </div>
        <details className="settings-disclosure">
          <summary>{labels.connection}</summary>
          <div className="provider-connection">
            <div className="setting-row">
              <label htmlFor="preset-endpoint">{labels.endpoint}</label>
              <div className="setting-controls">
                <input id="preset-endpoint" type="url" value={endpoint} maxLength={2048}
                  disabled={busy} onInvalid={event => {
                    const disclosure = event.currentTarget.closest("details");
                    if (disclosure) disclosure.open = true;
                  }}
                  onChange={event => { setEndpoint(event.target.value); setPreview(""); }} />
                <ResetSettingButton label={labels.reset} setting={labels.endpoint} atDefault={endpoint === preset.codexBaseUrl}
                  disabled={busy} onReset={() => { setEndpoint(preset.codexBaseUrl); setPreview(""); }} />
              </div>
            </div>
            <details className="settings-disclosure">
              <summary>{labels.connectionDetails}</summary>
              <p>{labels.keyVariable} <code>{preset.keyEnvironmentVariable}</code></p>
              <p>{preset.verification.inference === "verified" && preset.verification.codexVersion
                ? labels.verified.replace("{version}", preset.verification.codexVersion)
                : labels.unverified}</p>
            </details>
          </div>
        </details>
        <button type="submit" disabled={busy}>{labels.preview}</button>
      </>}
    </form>
    {error && <p role="alert">{labels[error]}</p>}
    {preview && <label>{labels.profile}<textarea readOnly value={preview} rows={8} /></label>}
  </>;
}
