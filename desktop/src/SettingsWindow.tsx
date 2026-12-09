import { invoke } from "@tauri-apps/api/core";
import { useState } from "react";
import type messages from "./messages.json";
import { ProviderPresets } from "./ProviderPresets";
import { ResetSettingButton } from "./ResetSettingButton";
import { RetrySettings } from "./RetrySettings";
import { useAppearance, useShowReadyWindow, type ThemePreference } from "./theme";

type Labels = typeof messages["en-US"];

export function SettingsWindow({ labels }: { labels: Labels }) {
  const { appearance, unavailable } = useAppearance();
  useShowReadyWindow(!!appearance || unavailable);
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState(false);

  async function setTheme(preference: ThemePreference) {
    setSaving(true);
    setFailed(false);
    try {
      await invoke("set_theme_preference", { preference });
    } catch {
      setFailed(true);
    } finally {
      setSaving(false);
    }
  }

  return <main className="settings-window">
    <h1>{labels.settings}</h1>
    <section aria-labelledby="appearance-title">
      <h2 id="appearance-title">{labels.appearance.title}</h2>
      {appearance && <div className="settings-actions">
        <label>{labels.appearance.theme}
          <select disabled={saving} value={appearance.preference}
            onChange={event => void setTheme(event.target.value as ThemePreference)}>
            <option value="system">{labels.appearance.system}</option>
            <option value="light">{labels.appearance.light}</option>
            <option value="dark">{labels.appearance.dark}</option>
          </select>
        </label>
        <ResetSettingButton label={labels.appearance.reset} setting={labels.appearance.theme}
          atDefault={appearance.preference === appearance.defaultPreference} disabled={saving}
          onReset={() => void setTheme(appearance.defaultPreference)} />
      </div>}
      {(failed || unavailable) && <p role="alert">{labels.appearance.unavailable}</p>}
    </section>
    <section>
      <ProviderPresets labels={labels.providers} />
      <RetrySettings labels={labels.retry} />
    </section>
  </main>;
}
