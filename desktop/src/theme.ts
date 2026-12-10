import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import messages from "./messages.json";
import { settingsTiming } from "./settingsTiming";

export type ThemePreference = "system" | "light" | "dark";
export type Locale = keyof typeof messages;
export type LanguagePreference = "system" | Locale;
export type ThemeState = {
  preference: ThemePreference;
  defaultPreference: ThemePreference;
  effective: "light" | "dark";
  language: LanguagePreference;
  defaultLanguage: LanguagePreference;
  locale: Locale;
  projectRoot: string | null;
  projectRootIsDefault: boolean;
};

export function useAppearance() {
  const [appearance, setAppearance] = useState<ThemeState | null>(null);
  const [unavailable, setUnavailable] = useState(false);
  useEffect(() => {
    let active = true;
    let generation = 0;

    const refresh = async () => {
      const request = ++generation;
      try {
        if (location.hash === "#settings") settingsTiming("appearance-request");
        const value = await invoke<ThemeState>("theme_state", { systemLocale: navigator.language });
        if (location.hash === "#settings") settingsTiming("appearance-ready");
        if (!active || request !== generation) return;
        document.documentElement.dataset.theme = value.effective;
        document.documentElement.lang = value.locale;
        setAppearance(value);
        setUnavailable(false);
      } catch {
        if (!active || request !== generation) return;
        setUnavailable(true);
      }
    };

    const subscription = listen("twinny:appearance-changed", () => void refresh());
    void subscription.then(refresh, refresh);
    window.addEventListener("languagechange", refresh);
    return () => {
      active = false;
      window.removeEventListener("languagechange", refresh);
      void subscription.then(unlisten => unlisten(), () => undefined);
    };
  }, []);
  const locale = appearance?.locale ?? (document.documentElement.lang === "zh-CN" ? "zh-CN" : "en-US");
  return { appearance, unavailable, locale, labels: messages[locale] };
}

export function useShowReadyWindow(ready: boolean) {
  useEffect(() => {
    if (!ready) return;
    // Start the selected local font before showing the native window. Keep a
    // deadline so a failed resource can never leave the application hidden.
    let active = true;
    const face = getComputedStyle(document.documentElement).getPropertyValue("--font-ui-primary").trim();
    const font = document.fonts.load(`400 1rem ${face}`).catch(() => undefined);
    let timer = 0;
    void Promise.race([font, new Promise<void>(resolve => { timer = window.setTimeout(resolve, 1500); })])
      .then(() => {
        if (!active) return;
        void invoke("show_ready_window").then(() => {
          if (location.hash !== "#settings") return invoke("prepare_settings", { locale: document.documentElement.lang });
        }).catch(() => undefined);
      })
      .finally(() => window.clearTimeout(timer));
    return () => { active = false; window.clearTimeout(timer); };
  }, [ready]);
}
