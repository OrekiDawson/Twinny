import { invoke } from "@tauri-apps/api/core";
import { useState } from "react";
import { Icon, type SymbolName } from "./Icon";
import { ProviderPresets } from "./ProviderPresets";
import { ResetSettingButton } from "./ResetSettingButton";
import { RetrySettings } from "./RetrySettings";
import { useAppearance, useShowReadyWindow, type LanguagePreference, type ThemePreference } from "./theme";

type SettingsPage = "appearance" | "providers" | "retry";

export function SettingsWindow() {
  const { appearance, unavailable, labels } = useAppearance();
  useShowReadyWindow(!!appearance || unavailable);
  const [page, setPage] = useState<SettingsPage>("appearance");
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState(false);
  const pages: { id: SettingsPage; label: string; icon: SymbolName }[] = [
    { id: "appearance", label: labels.appearance.title, icon: "appearance" },
    { id: "providers", label: labels.providers.title, icon: "providers" },
    { id: "retry", label: labels.retry.title, icon: "retry" },
  ];

  async function updateSettings(command: string, value: Record<string, string>) {
    setSaving(true);
    setFailed(false);
    try {
      await invoke(command, value);
    } catch {
      setFailed(true);
    } finally {
      setSaving(false);
    }
  }

  const setTheme = (preference: ThemePreference) => updateSettings("set_theme_preference", { preference });
  const setLanguage = (language: LanguagePreference) =>
    updateSettings("set_language_preference", { language, systemLocale: navigator.language });

  return <div className="settings-window">
    <nav className="settings-navigation" aria-label={labels.settings}>
      {pages.map(item => <button key={item.id} className="navigation-item icon-label"
        aria-current={page === item.id ? "page" : undefined} aria-controls={item.id}
        onClick={() => setPage(item.id)}><Icon name={item.icon} filled={page === item.id} />
        <span className="button-label">{item.label}</span></button>)}
    </nav>
    <main className="settings-content">
      <section id="appearance" hidden={page !== "appearance"}>
        <h1>{labels.appearance.title}</h1>
        {appearance && <div className="setting-row">
          <label htmlFor="appearance-theme">
            {labels.appearance.theme}
            <small>{labels.appearance.themeScope}</small>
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
        {appearance && <div className="setting-row">
          <label htmlFor="appearance-language">{labels.appearance.language}</label>
          <div className="settings-actions">
            <select id="appearance-language" disabled={saving} value={appearance.language}
              onChange={event => void setLanguage(event.target.value as LanguagePreference)}>
              <option value="system">{labels.appearance.systemLanguage}</option>
              <option value="zh-CN">{labels.appearance.chinese}</option>
              <option value="en-US">{labels.appearance.english}</option>
            </select>
            <ResetSettingButton label={labels.appearance.reset} setting={labels.appearance.language}
              atDefault={appearance.language === appearance.defaultLanguage} disabled={saving}
              onReset={() => void setLanguage(appearance.defaultLanguage)} />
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
