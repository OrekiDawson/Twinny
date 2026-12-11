import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import type messages from "./messages.json";

type Labels = typeof messages["en-US"]["nativeSudo"];
type State = Exclude<keyof Labels, "title" | "scope">;

export function NativeSudoDiagnostics({ labels }: { labels: Labels }) {
  const [state, setState] = useState<State>("checking");
  useEffect(() => {
    let active = true;
    let generation = 0;
    function refresh() {
      const request = ++generation;
      void invoke<State>("windows_sudo_status").then(value => {
        if (active && request === generation) setState(value);
      }, () => {
        if (active && request === generation) setState("unknown");
      });
    }
    refresh();
    window.addEventListener("focus", refresh);
    return () => { active = false; window.removeEventListener("focus", refresh); };
  }, []);
  return <div className="setting-row">
    <div>
      <strong>{labels.title}</strong>
      <p className="settings-path">{labels.scope}</p>
    </div>
    <span role="status">{labels[state]}</span>
  </div>;
}
