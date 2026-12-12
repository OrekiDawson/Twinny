import { invoke } from "@tauri-apps/api/core";

export function settingsTiming(stage: string) {
  void invoke("record_settings_timing", { stage, timestamp: performance.timeOrigin + performance.now() }).catch(() => undefined);
}

export function settingsPaint(stage: string) {
  requestAnimationFrame(() => requestAnimationFrame(() => settingsTiming(stage)));
}
