import { useContext } from "react";
import { PlatformUX } from "./DialogActions";
import { formatShortcut } from "./keyboard";

export function 快捷键({ 按键 }: { 按键: readonly string[] }) {
  const 平台 = useContext(PlatformUX);
  const { visible: 显示, accessible: 文本 } = formatShortcut(按键, 平台);
  return <>
    <kbd className="快捷键" aria-hidden="true" data-platform={平台}>{显示}</kbd>
    <span className="sr-only">{文本}</span>
  </>;
}
