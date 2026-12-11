export type DesktopPlatform = "windows" | "linux" | "macos" | "other";

export function desktopPlatform(value: string): DesktopPlatform {
  return value === "windows" || value === "linux" || value === "macos" ? value : "other";
}

export function orderConfirmation<T>(platform: DesktopPlatform, confirm: T, dismiss: T): [T, T] {
  return platform === "macos" ? [dismiss, confirm] : [confirm, dismiss];
}

/** The integrated title menu is used when the host has no native global menu. */
export function integratedMenuShortcut(event: Pick<KeyboardEvent, "key" | "altKey" | "ctrlKey" | "metaKey" | "shiftKey">) {
  const key = event.key.toLowerCase();
  if (event.metaKey || event.shiftKey) return null;
  if (event.altKey && !event.ctrlKey) {
    if (key === "f") return "file";
    if (key === "h") return "help";
  }
  if (event.ctrlKey && !event.altKey) {
    if (key === "o") return "openProject";
    if (key === "q") return "quit";
    if (key === ",") return "openSettings";
  }
  return null;
}
