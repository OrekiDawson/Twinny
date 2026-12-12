import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import type messages from "./messages.json";

type Labels = typeof messages["en-US"]["lanFirewall"];
type SettingsTarget = keyof Labels["systemSettings"];
type FirewallState = { status: keyof Labels["states"]; settingsTarget: SettingsTarget | null; showSetup: boolean };

function useFirewallState() {
  const [state, setState] = useState<FirewallState | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let active = true;
    let generation = 0;
    function update() {
      const request = ++generation;
      void invoke<FirewallState>("lan_firewall_state").then(result => {
        if (active && request === generation) {
          setState(result);
          setFailed(false);
        }
      }, () => {
        if (active && request === generation) setFailed(true);
      });
    }
    update();
    window.addEventListener("focus", update);
    return () => { active = false; window.removeEventListener("focus", update); };
  }, []);
  return { state, failed };
}

export function NetworkSettings({ labels }: { labels: Labels }) {
  const { state, failed } = useFirewallState();
  const [opening, setOpening] = useState(false);
  const [openError, setOpenError] = useState<SettingsTarget | null>(null);
  const target = failed ? null : state?.settingsTarget;
  async function openSystem(target: SettingsTarget) {
    setOpening(true);
    setOpenError(null);
    try {
      await invoke("open_lan_system_settings", { target });
    } catch {
      setOpenError(target);
    } finally {
      setOpening(false);
    }
  }
  return <>
    <div className="setting-row">
      <div>
        <strong>{labels.service}</strong>
        <p role="status">{failed ? labels.states.unverified : state ? labels.states[state.status] : labels.checking}</p>
      </div>
      {target && <button type="button" className="quiet-button" disabled={opening}
        onClick={() => void openSystem(target)}>{labels.systemSettings[target].open}</button>}
    </div>
    {openError === target && target && <p role="alert">{labels.systemSettings[target].failed}</p>}
    <details>
      <summary>{labels.diagnostics}</summary>
      <p>{labels.description}</p>
      <p>{labels.guidance}</p>
    </details>
  </>;
}

export function LanFirstUse({ labels, setup }: { labels: Labels; setup: () => void }) {
  const { state } = useFirewallState();
  const [dismissed, setDismissed] = useState(() => {
    try { return localStorage.getItem("twinny.lan-setup-dismissed") === "1"; }
    catch { return false; }
  });
  function dismiss() {
    setDismissed(true);
    try { localStorage.setItem("twinny.lan-setup-dismissed", "1"); }
    catch { /* The current window keeps the preference. */ }
  }
  if (dismissed || !state?.showSetup) return null;
  return <section className="lan-first-use" aria-label={labels.service}>
    <strong>{labels.service}</strong>
    <p>{labels.description}</p>
    <div className="settings-actions">
      <button type="button" className="quiet-button" onClick={setup}>{labels.setup}</button>
      <button type="button" className="quiet-button" onClick={dismiss}>{labels.later}</button>
    </div>
  </section>;
}
