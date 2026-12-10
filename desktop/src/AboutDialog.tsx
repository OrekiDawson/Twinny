/// <reference types="vite/client" />
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useId, useRef, useState } from "react";
import { DialogActions, showConfirmation } from "./DialogActions";
import type messages from "./messages.json";
import logo from "../src-tauri/icons/128x128.png";

type Labels = typeof messages["en-US"]["about"];
type Build = { version: string; commit: string | null; profile: string; os: string; arch: string; tauri: string; codex: string | null };
type Update = { status: "available"; version: string; url: string; prerelease: boolean }
  | { status: "current"; version: string } | { status: "noDesktopRelease" };

const repository = "https://github.com/OrekiDawson/Twinny";
const miSansLicense = "https://hyperos.mi.com/font-download/MiSans%E5%AD%97%E4%BD%93%E7%9F%A5%E8%AF%86%E4%BA%A7%E6%9D%83%E8%AE%B8%E5%8F%AF%E5%8D%8F%E8%AE%AE.pdf";

export function AboutDialog({ labels: t, close }: { labels: Labels; close: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const title = useId();
  const [build, setBuild] = useState<Build | null>(null);
  const [buildFailed, setBuildFailed] = useState(false);
  const [update, setUpdate] = useState<Update | "checking" | "failed" | null>(null);
  const [feedback, setFeedback] = useState("");
  const mounted = useRef(true);

  useEffect(() => {
    mounted.current = true;
    showConfirmation(dialog.current);
    void invoke<Build>("about_info").then(value => { if (mounted.current) setBuild(value); },
      () => { if (mounted.current) setBuildFailed(true); });
    return () => { mounted.current = false; };
  }, []);

  function open(url: string) {
    setFeedback("");
    void invoke("open_review_link", { address: url }).catch(() => { if (mounted.current) setFeedback(t.linkFailed); });
  }

  async function check() {
    setUpdate("checking");
    try {
      const result = await invoke<Update>("check_desktop_update");
      if (mounted.current) setUpdate(result);
    } catch {
      if (mounted.current) setUpdate("failed");
    }
  }

  const details = build ? [
    [t.version, build.version],
    [t.commit, build.commit ?? t.unavailable],
    [t.profile, build.profile],
    [t.system, build.os + " · " + build.arch],
    ["Tauri", build.tauri],
    ["Codex CLI", build.codex ?? t.unavailable],
  ] : [];
  const revision = build?.commit ?? "main";
  const result = typeof update === "object" ? update : null;

  return <dialog className="project-picker-dialog about-dialog" ref={dialog} aria-labelledby={title} onClose={close}>
    <header className="about-heading">
      <img src={logo} width={58} height={58} alt="" />
      <div><h2 id={title}>Twinny</h2>{build && <p>{build.version}</p>}</div>
    </header>
    <p>{t.description}</p>
    <p className="about-credit">{t.developer} · OrekiDawson</p>
    <div className="about-links">
      <button type="button" className="quiet-button" onClick={() => open(repository)}>GitHub</button>
      <button type="button" className="quiet-button" onClick={() => void check()} disabled={update === "checking"}>
        {update === "checking" ? t.checking : t.check}
      </button>
    </div>
    {update === "failed" && <p role="alert">{t.updateFailed}</p>}
    {update === "checking" && <p className="sr-only" role="status">{t.checking}</p>}
    {result?.status === "current" && <p role="status">{t.current.replace("{version}", result.version)}</p>}
    {result?.status === "noDesktopRelease" && <p role="status">{t.noDesktopRelease}</p>}
    {result?.status === "available" && <p role="status">
      {t.updateAvailable.replace("{version}", result.version)}
      {" "}<button type="button" className="quiet-button" onClick={() => open(result.url)}>{t.release}</button>
    </p>}
    <details className="about-details">
      <summary>{t.licenses}</summary>
      <div className="about-links">
        <button type="button" className="quiet-button" onClick={() => open(repository + "/blob/" + revision + "/LICENSE")}>MIT</button>
        <button type="button" className="quiet-button" onClick={() => open(repository + "/blob/" + revision + "/docs/policies/gui-fonts.md")}>{t.fontCredits}</button>
        <button type="button" className="quiet-button" onClick={() => open(miSansLicense)}>{t.miSans}</button>
        <button type="button" className="quiet-button" onClick={() => open(repository + "/blob/" + revision + "/desktop/package-lock.json")}>{t.frontendDependencies}</button>
        <button type="button" className="quiet-button" onClick={() => open(repository + "/blob/" + revision + "/desktop/src-tauri/Cargo.lock")}>{t.nativeDependencies}</button>
      </div>
    </details>
    <details className="about-details">
      <summary>{t.diagnostics}</summary>
      {buildFailed ? <p role="alert">{t.unavailable}</p> : !build ? <p role="status">{t.loading}</p> :
        <><dl>{details.map(([label, value]) => <div key={label}><dt>{label}</dt><dd dir="auto">{value}</dd></div>)}</dl>
          <button type="button" className="quiet-button" onClick={() => {
            const report = ["Twinny", ...details.map(([label, value]) => label + ": " + value)].join("\n");
            void navigator.clipboard?.writeText(report).then(() => setFeedback(t.copied), () => setFeedback(t.copyFailed));
            if (!navigator.clipboard) setFeedback(t.copyFailed);
          }}>{t.copy}</button></>}
    </details>
    {feedback && <p role="status">{feedback}</p>}
    <DialogActions dismiss={{ label: t.close, run: () => dialog.current?.close() }} />
  </dialog>;
}
