import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import messages from "./messages.json";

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
        const value = await invoke<ThemeState>("theme_state", { systemLocale: navigator.language });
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
  const locale = appearance?.locale ?? "en-US";
  return { appearance, unavailable, locale, labels: messages[locale] };
}

export function useShowReadyWindow(ready: boolean) {
  useEffect(() => {
    if (!ready) return;
    // React has committed the first frame and applied the theme sheet before the host shows it.
    const readyTimer = window.setTimeout(() => void invoke("show_ready_window").catch(() => undefined), 0);
    return () => window.clearTimeout(readyTimer);
  }, [ready]);
}
