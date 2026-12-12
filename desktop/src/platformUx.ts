export type DesktopPlatform = "windows" | "linux" | "macos" | "other";

export function desktopPlatform(value: string): DesktopPlatform {
  return value === "windows" || value === "linux" || value === "macos" ? value : "other";
}

export const sessionPermissionModes = ["readOnly", "workspaceWrite", "fullAccess", "administrator"] as const;
export type SessionPermissionMode = typeof sessionPermissionModes[number];

export function elevationPresentation(
  target: string | undefined,
  labels: Record<DesktopPlatform, string>,
) {
  const platform = desktopPlatform(target ?? "");
  const setup = platform === "windows" ? "windowsSudo"
    : platform === "linux" || platform === "macos" ? "unix" : "unknown";
  return { label: labels[platform], setup } as const;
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

export function 项目路径显示(路径: string, 平台: DesktopPlatform): string {
  if (平台 !== "windows") return 路径;
  // 末尾的点或空格需要保留原始格式，否则普通 Windows 路径可能指向其他目录。
  if (路径.startsWith("\\\\?\\") && /[. ](?:[\\/]|$)/.test(路径.slice(4))) return 路径;
  const 网络前缀 = "\\\\?\\UNC\\";
  if (路径.slice(0, 网络前缀.length).toUpperCase() === 网络前缀) {
    return "\\\\" + 路径.slice(网络前缀.length);
  }
  return /^\\\\\?\\[a-z]:\\/i.test(路径) ? 路径.slice(4) : 路径;
}

export function absoluteProjectPath(项目路径: string, 目标平台: DesktopPlatform): boolean {
  return 目标平台 === "windows"
    ? /^(?:[a-z]:[\\/]|\\\\[^\\/])/i.test(项目路径)
    : 项目路径.startsWith("/");
}

export function 项目路径标识(路径: string, 平台: DesktopPlatform): string {
  if (平台 !== "windows") return 路径;
  const 盘符路径 = /^(?:\\\\\?\\)?([a-z]):[\\/](.*)$/i.exec(路径);
  if (!盘符路径 || /[. ](?:[\\/]|$)/.test(盘符路径[2])) return 路径;
  return 盘符路径[1].toUpperCase() + ":\\" + 盘符路径[2].replaceAll("/", "\\");
}

export function 去重项目路径(项目: string[], 平台: DesktopPlatform): string[] {
  const 已知路径 = new Set<string>();
  return 项目.filter(路径 => {
    const 标识 = 项目路径标识(路径, 平台);
    if (已知路径.has(标识)) return false;
    已知路径.add(标识);
    return true;
  });
}
