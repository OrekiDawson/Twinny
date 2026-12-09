import { invoke } from "@tauri-apps/api/core";
import { useState } from "react";
import type messages from "./messages.json";
import { ProviderPresets } from "./ProviderPresets";
import { ResetSettingButton } from "./ResetSettingButton";
import { RetrySettings } from "./RetrySettings";
import { useAppearance, useShowReadyWindow, type ThemePreference } from "./theme";

type Labels = typeof messages["en-US"];
type SettingsPage = "appearance" | "providers" | "retry";

export function SettingsWindow({ labels }: { labels: Labels }) {
  const { appearance, unavailable } = useAppearance();
  useShowReadyWindow(!!appearance || unavailable);
  const [page, setPage] = useState<SettingsPage>("appearance");
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState(false);
  const pages: { id: SettingsPage; label: string }[] = [
    { id: "appearance", label: labels.appearance.title },
    { id: "providers", label: labels.providers.title },
    { id: "retry", label: labels.retry.title },
  ];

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

  return <div className="settings-window">
    <nav className="settings-navigation" aria-label={labels.settings}>
      {pages.map(item => <button key={item.id} className="navigation-item"
        aria-current={page === item.id ? "page" : undefined} aria-controls={item.id}
        onClick={() => setPage(item.id)}>{item.label}</button>)}
    </nav>
    <main className="settings-content">
      <section id="appearance" hidden={page !== "appearance"}>
        <h1>{labels.appearance.title}</h1>
        {appearance && <div className="setting-row">
          <label htmlFor="appearance-theme">
            <strong>{labels.appearance.theme}</strong>
            <span>{labels.appearance.themeScope}</span>
          </label>
          <div className="settings-actions">
            <select id="appearance-theme" disabled={saving} value={appearance.preference}
              onChange={event => void setTheme(event.target.value as ThemePreference)}>
              <option value="system">{labels.appearance.system}</option>
              <option value="light">{labels.appearance.light}</option>
              <option value="dark">{labels.appearance.dark}</option>
            </select>
            <ResetSettingButton label={labels.appearance.reset} setting={labels.appearance.theme}
              atDefault={appearance.preference === appearance.defaultPreference} disabled={saving}
              onReset={() => void setTheme(appearance.defaultPreference)} />
          </div>
        </div>}
        {(failed || unavailable) && <p role="alert">{labels.appearance.unavailable}</p>}
      </section>
      <section id="providers" hidden={page !== "providers"}>
        <h1>{labels.providers.title}</h1>
        <ProviderPresets labels={labels.providers} />
      </section>
      <section id="retry" hidden={page !== "retry"}>
        <h1>{labels.retry.title}</h1>
        <RetrySettings labels={labels.retry} />
      </section>
    </main>
  </div>;
}
