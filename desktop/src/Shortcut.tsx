import { useContext } from "react";
import { PlatformUX } from "./DialogActions";
import { formatShortcut } from "./keyboard";

export function Shortcut({ keys }: { keys: readonly string[] }) {
  const platform = useContext(PlatformUX);
  const { visible, accessible } = formatShortcut(keys, platform);
  return <>
    <kbd className="shortcut" aria-hidden="true" data-platform={platform}>{visible}</kbd>
    <span className="sr-only">{accessible}</span>
  </>;
}
