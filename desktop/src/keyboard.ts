type KeyName = { label: string; mac?: string; spoken?: string };

const keyNames = new Map<string, KeyName>([
  ["Enter", { label: "Enter", mac: "↩" }],
  ["Backspace", { label: "Backspace", mac: "⌫" }],
  ["Delete", { label: "Delete", mac: "⌦" }],
  ["Escape", { label: "Esc", mac: "⎋", spoken: "Escape" }],
  ["Shift", { label: "Shift", mac: "⇧" }],
  ["Control", { label: "Ctrl", mac: "⌃", spoken: "Control" }],
  ["Alt", { label: "Alt", mac: "⌥" }],
  ["Meta", { label: "Meta", mac: "⌘" }],
  ["Tab", { label: "Tab", mac: "⇥" }],
  [" ", { label: "Space" }],
  ["ArrowUp", { label: "Up", mac: "↑" }],
  ["ArrowDown", { label: "Down", mac: "↓" }],
  ["ArrowLeft", { label: "Left", mac: "←" }],
  ["ArrowRight", { label: "Right", mac: "→" }],
]);

const aliases = new Map([
  ["Esc", "Escape"], ["Ctrl", "Control"], ["Return", "Enter"],
  ["Option", "Alt"], ["Command", "Meta"], ["Cmd", "Meta"], ["Space", " "],
]);

// 输入是绑定中的键值。格式化结果不再用作按键匹配或持久化。
export function formatShortcut(keys: readonly string[], platform: string) {
  const mac = platform === "macos";
  const formatted = keys.map(key => {
    const canonical = aliases.get(key) ?? key;
    const name = keyNames.get(canonical);
    const label = platform === "windows" && canonical === "Meta" ? "Win"
      : platform === "linux" && canonical === "Meta" ? "Super"
      : name?.label ?? (/^[a-z]$/.test(key) ? key.toUpperCase() : key);
    const spoken = mac && canonical === "Meta" ? "Command"
      : mac && canonical === "Alt" ? "Option" : name?.spoken ?? label;
    return { visible: mac ? name?.mac ?? label : label, spoken };
  });
  return {
    visible: formatted.map(key => key.visible).join(mac ? "" : " + "),
    accessible: formatted.map(key => key.spoken).join(" + "),
  };
}


export function 输入法处理按键(event: Pick<KeyboardEvent, "isComposing" | "key" | "keyCode">) {
  // WebKit 可能在确认键的 keydown 前结束组字。229 是本机输入法已经处理的标记。
  return event.isComposing || event.key === "Process" || event.keyCode === 229;
}
