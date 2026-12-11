import { invoke } from "@tauri-apps/api/core";
import { useEffect, useId, useRef, useState } from "react";
import { DialogActions, showConfirmation } from "./DialogActions";
import type messages from "./messages.json";

type Labels = typeof messages["en-US"]["nativeSudo"];
type State = keyof Labels["states"];

export function NativeSudoDiagnostics({ labels }: { labels: Labels }) {
  const [state, setState] = useState<State>("checking");
  const [configuring, setConfiguring] = useState(false);
  const [message, setMessage] = useState<"denied" | "unconfirmed" | "failed" | null>(null);
  const dialog = useRef<HTMLDialogElement>(null);
  const statusGeneration = useRef(0);
  const confirmationTitle = useId();
  useEffect(() => {
    let active = true;
    function refresh() {
      const request = ++statusGeneration.current;
      void invoke<State>("windows_sudo_status").then(value => {
        if (active && request === statusGeneration.current) setState(value);
      }, () => {
        if (active && request === statusGeneration.current) setState("unknown");
      });
    }
    refresh();
    window.addEventListener("focus", refresh);
    return () => { active = false; window.removeEventListener("focus", refresh); };
  }, []);
  const configurable = state === "disabled" || state === "newWindow" || state === "inputDisabled";
  async function configure() {
    setConfiguring(true);
    setMessage(null);
    try {
      const effective = await invoke<State>("configure_windows_sudo");
      ++statusGeneration.current;
      setState(effective);
      dialog.current?.close();
    } catch (error) {
      setMessage(error === "sudo_authorization_denied" ? "denied"
        : error === "sudo_configuration_unconfirmed" ? "unconfirmed" : "failed");
    } finally {
      setConfiguring(false);
    }
  }
  return <div className="setting-row">
    <div>
      <strong>{labels.title}</strong>
      <p className="settings-path">{labels.scope}</p>
    </div>
    <div className="setting-controls">
      <span role="status">{labels.states[state]}</span>
      {configurable && <button type="button" className="quiet-button" onClick={() => {
        setMessage(null);
        showConfirmation(dialog.current);
      }}>{labels.configure}</button>}
    </div>
    <dialog className="project-picker-dialog" ref={dialog} aria-labelledby={confirmationTitle}
      onCancel={event => { if (configuring) event.preventDefault(); }}>
      <h2 id={confirmationTitle}>{labels.configure}</h2>
      <p>{labels.confirmation}</p>
      {configuring && <p role="status">{labels.waiting}</p>}
      {message && <p role="alert">{labels[message]}</p>}
      <DialogActions dangerous
        confirm={{ label: labels.authorize, disabled: configuring, run: () => void configure() }}
        dismiss={{ label: labels.cancel, disabled: configuring, run: () => dialog.current?.close() }} />
    </dialog>
  </div>;
}
