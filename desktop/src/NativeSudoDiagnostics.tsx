import { invoke } from "@tauri-apps/api/core";
import { useEffect, useId, useRef, useState } from "react";
import { DialogActions, showConfirmation } from "./DialogActions";
import type messages from "./messages.json";
import type { elevationPresentation } from "./platformUx";

type Labels = typeof messages["en-US"]["nativeSudo"];
type State = keyof Labels["states"];

export function NativeSudoDiagnostics({ labels, readOnly = false }: { labels: Labels; readOnly?: boolean }) {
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
      {configurable && !readOnly && <button type="button" className="quiet-button" onClick={() => {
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

type ElevationLabels = typeof messages["en-US"]["sessionPermission"]["elevation"];

export function ElevationSetupDialog({ presentation, labels, sudoLabels, dismiss }: {
  presentation: ReturnType<typeof elevationPresentation>; labels: ElevationLabels;
  sudoLabels: Labels; dismiss: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const title = useId();
  const [tools, setTools] = useState<"checking" | "available" | "missing" | "failed">("checking");
  useEffect(() => showConfirmation(dialog.current), []);
  useEffect(() => {
    if (presentation.setup !== "unix") return;
    let current = true;
    void invoke<boolean>("unix_elevation_tools_available").then(
      available => { if (current) setTools(available ? "available" : "missing"); },
      () => { if (current) setTools("failed"); },
    );
    return () => { current = false; };
  }, [presentation.setup]);
  return <dialog className="project-picker-dialog" ref={dialog} aria-labelledby={title} onClose={dismiss}>
    <h2 id={title}>{presentation.label}</h2>
    <p>{labels.selectedPermission}</p>
    {presentation.setup === "windowsSudo" ? <>
      <NativeSudoDiagnostics labels={sudoLabels} readOnly />
      <p>{labels.bridgeMissing}</p>
    </> : <p role="status">{presentation.setup === "unknown" ? labels.unknownHost
      : tools === "checking" ? labels.checking : tools === "available" ? labels.bridgeMissing
        : tools === "failed" ? labels.detectionFailed : labels.toolsMissing}</p>}
    <DialogActions dangerous focusDismiss dismiss={{ label: labels.close, run: () => dialog.current?.close() }} />
  </dialog>;
}
