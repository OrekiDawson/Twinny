import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import type { FormEvent } from "react";
import messages from "./messages.json";
import { ResetSettingButton } from "./ResetSettingButton";

type Labels = (typeof messages)["en-US"]["providers"];
type Preset = {
  id: string;
  name: string;
  codexBaseUrl: string;
  keyEnvironmentVariable: string;
  verification: { inference: string; codexVersion?: string };
};

export function ProviderPresets({ labels }: { labels: Labels }) {
  const [presets, setPresets] = useState<Preset[]>([]);
  const [selected, setSelected] = useState("");
  const [endpoint, setEndpoint] = useState("");
  const [model, setModel] = useState("");
  const [effort, setEffort] = useState("");
  const [preview, setPreview] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const preset = presets.find(item => item.id === selected);

  useEffect(() => {
    let active = true;
    invoke<{ providers: Preset[] }>("provider_presets").then(
      catalog => { if (active) setPresets(catalog.providers); },
      () => { if (active) setError(labels.unavailable); },
    );
    return () => { active = false; };
  }, [labels.unavailable]);

  function select(id: string) {
    const next = presets.find(item => item.id === id);
    setSelected(id);
    setEndpoint(next?.codexBaseUrl ?? "");
    setModel("");
    setEffort("");
    setPreview("");
    setError("");
  }

  async function loadProfile(event: FormEvent) {
    event.preventDefault();
    if (!preset || busy) return;
    setError("");
    setPreview("");
    setBusy(true);
    try {
      const profile = await invoke<{ profile: string }>("preview_provider", {
        provider: preset.id, endpoint: endpoint.trim(), model: model.trim() || null, effort: effort || null,
      });
      setPreview(profile.profile);
    } catch {
      setError(labels.invalid);
    } finally {
      setBusy(false);
    }
  }

  return <details>
    <summary>{labels.title}</summary>
    <form onSubmit={loadProfile}>
      <label>{labels.provider}
        <select value={selected} disabled={busy} onChange={event => select(event.target.value)}>
          <option value="">{labels.select}</option>
          {presets.map(item => <option key={item.id} value={item.id}>{item.name}</option>)}
        </select>
      </label>
      {preset && <>
        <p>{preset.verification.inference === "verified" && preset.verification.codexVersion
          ? labels.verified.replace("{version}", preset.verification.codexVersion)
          : labels.unverified}</p>
        <label>{labels.endpoint}<input type="url" value={endpoint} maxLength={2048} required
          disabled={busy} onChange={event => { setEndpoint(event.target.value); setPreview(""); }} /></label>
        <ResetSettingButton label={labels.reset} setting={labels.endpoint} atDefault={endpoint === preset.codexBaseUrl}
          disabled={busy} onReset={() => { setEndpoint(preset.codexBaseUrl); setPreview(""); }} />
        <label>{labels.model}<input value={model} maxLength={256} disabled={busy}
          onChange={event => { setModel(event.target.value); setPreview(""); }} /></label>
        <ResetSettingButton label={labels.reset} setting={labels.model} atDefault={!model}
          disabled={busy} onReset={() => { setModel(""); setPreview(""); }} />
        <label>{labels.effort}
          <select value={effort} disabled={busy} onChange={event => { setEffort(event.target.value); setPreview(""); }}>
            {Object.entries(labels.efforts).map(([value, text]) => <option key={value} value={value}>{text}</option>)}
          </select>
        </label>
        <ResetSettingButton label={labels.reset} setting={labels.effort} atDefault={!effort}
          disabled={busy} onReset={() => { setEffort(""); setPreview(""); }} />
        <p>{labels.keyVariable} <code>{preset.keyEnvironmentVariable}</code></p>
        <button type="submit" disabled={busy}>{labels.preview}</button>
      </>}
    </form>
    {error && <p role="alert">{error}</p>}
    {preview && <label>{labels.profile}<textarea readOnly value={preview} rows={8} /></label>}
  </details>;
}
