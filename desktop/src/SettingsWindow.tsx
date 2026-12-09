import { invoke } from "@tauri-apps/api/core";
import { useState } from "react";
import { Icon, type SymbolName } from "./Icon";
import { ProviderPresets } from "./ProviderPresets";
import { ResetSettingButton } from "./ResetSettingButton";
import { RetrySettings } from "./RetrySettings";
import { useAppearance, useShowReadyWindow, type LanguagePreference, type ThemePreference } from "./theme";

type SettingsPage = "appearance" | "models" | "advanced";

export function SettingsWindow() {
  const { appearance, unavailable, labels } = useAppearance();
  useShowReadyWindow(!!appearance || unavailable);
  const [page, setPage] = useState<SettingsPage>("appearance");
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState(false);
  const pages: { id: SettingsPage; label: string; icon: SymbolName }[] = [
    { id: "appearance", label: labels.appearance.title, icon: "appearance" },
    { id: "models", label: labels.settingsPages.models, icon: "providers" },
    { id: "advanced", label: labels.settingsPages.advanced, icon: "retry" },
  ];

  async function updateSettings(command: string, value: Record<string, string | null>) {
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
  const setProjectRoot = (choose: boolean) =>
    updateSettings("set_project_root", { title: choose ? labels.projectStorage.choose : null });

  return <div className="settings-window">
    <nav className="settings-navigation" aria-label={labels.settings}>
      {pages.map(item => <button key={item.id} className="navigation-item icon-label"
        aria-current={page === item.id ? "page" : undefined} aria-controls={item.id}
        onClick={() => setPage(item.id)}><Icon name={item.icon} filled={page === item.id} />
        <span className="button-label">{item.label}</span></button>)}
    </nav>
    <main className="settings-content">
      <section id="appearance" aria-label={labels.appearance.title} hidden={page !== "appearance"}>
        {appearance && <div className="setting-row">
          <label htmlFor="appearance-theme">{labels.appearance.theme}</label>
          <div className="setting-controls">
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
          <div className="setting-controls">
            <select id="appearance-language" disabled={saving} value={appearance.language}
              onChange={event => void setLanguage(event.target.value as LanguagePreference)}>
              <option value="system">{labels.appearance.system}</option>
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
      <section id="models" aria-label={labels.settingsPages.models} hidden={page !== "models"}>
        <h2>{labels.providers.title}</h2>
        <ProviderPresets labels={labels.providers} />
      </section>
      <section id="advanced" aria-label={labels.settingsPages.advanced} hidden={page !== "advanced"}>
        {appearance && <div className="setting-row">
          <div>
            {labels.projectStorage.root}
            <small className="settings-path">{appearance.projectRoot ?? labels.projectStorage.unavailable}</small>
          </div>
          <div className="setting-controls">
            <button disabled={saving} onClick={() => void setProjectRoot(true)}>{labels.projectStorage.choose}</button>
            <ResetSettingButton label={labels.appearance.reset} setting={labels.projectStorage.root}
              atDefault={appearance.projectRootIsDefault} disabled={saving} onReset={() => void setProjectRoot(false)} />
          </div>
        </div>}
        {failed && <p role="alert">{labels.appearance.unavailable}</p>}
        <h2>{labels.retry.title}</h2>
        <RetrySettings labels={labels.retry} />
      </section>
    </main>
  </div>;
}
