import { useContext, useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { containsComposingInput, isCompositionKey } from "./composition";
import { Icon } from "./Icon";
import { DialogActions, PlatformUX, showConfirmation } from "./DialogActions";
import { 项目路径显示 } from "./platformUx";
import type messages from "./messages.json";

type Labels = typeof messages["en-US"];

export function projectName(directory: string) {
  return directory.split(/[\\/]/).filter(Boolean).at(-1) ?? directory;
}

export function ProjectPicker({
  labels, value, projects, projectLabel = projectName, busy, select, browse, name, root, defaultRoot, chooseRoot, save,
}: {
  labels: Labels; value: string; projects: string[]; projectLabel?: (directory: string) => string; busy: boolean;
  select: (value: string) => void; browse: () => void;
  name: string; root: string | null; defaultRoot: string | null;
  chooseRoot: () => Promise<string | null>; save: (name: string, root: string | null) => void;
}) {
  const 平台 = useContext(PlatformUX);
  const [open, setOpen] = useState(false);
  const [custom, setCustom] = useState<{ name: string; root: string | null } | null>(null);
  const [choosing, setChoosing] = useState(false);
  const [locationError, setLocationError] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const holder = useRef<HTMLDivElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const panelId = useId();
  const nameId = useId();
  const dialogTitleId = useId();
  const dialog = useRef<HTMLDialogElement>(null);
  const selectedPath = value === "new" ? null : value.slice("project:".length);
  const customLocation = custom?.root ?? defaultRoot;

  useEffect(() => {
    if (!open) return;
    panel.current?.querySelector("button")?.focus();
    function dismiss(event: PointerEvent) {
      if (event.target instanceof Node && !holder.current?.contains(event.target)) setOpen(false);
    }
    document.addEventListener("pointerdown", dismiss);
    return () => document.removeEventListener("pointerdown", dismiss);
  }, [open]);

  const editing = custom !== null;
  useEffect(() => {
    if (editing) showConfirmation(dialog.current);
  }, [editing]);

  async function chooseLocation() {
    setChoosing(true);
    setLocationError(false);
    try {
      const value = await chooseRoot();
      if (value) setCustom(current => current && { ...current, root: value });
    } catch {
      setLocationError(true);
    } finally {
      setChoosing(false);
    }
  }

  function close() {
    button.current?.focus();
    setOpen(false);
  }

  function pick(next: string) {
    close();
    select(next);
  }

  return <div className="project-picker" ref={holder}
    onBlur={event => {
      if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget)) setOpen(false);
    }}
    onKeyDown={event => {
      if (isCompositionKey(event.nativeEvent)) return;
      if (event.key === "Escape" && open) {
        event.stopPropagation();
        close();
      } else if (open && ["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) {
        const items = Array.from(panel.current?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)") ?? []);
        if (!items.length) return;
        const index = items.indexOf(document.activeElement as HTMLButtonElement);
        const next = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1
          : (index + (event.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
        event.preventDefault();
        items[next]?.focus();
      }
    }}>
    <button type="button" ref={button} className="quiet-button icon-label project-picker-trigger"
      aria-label={labels.chatDestination + " · " + (selectedPath ? projectLabel(selectedPath) : labels.newProject)}
      aria-expanded={open} aria-controls={open ? panelId : undefined} title={selectedPath ? 项目路径显示(selectedPath, 平台) : labels.chatDestination}
      disabled={busy} onClick={() => setOpen(!open)}
      onKeyDown={event => { if (!open && event.key === "ArrowDown") { event.preventDefault(); setOpen(true); } }}>
      <Icon name="project" /><span className="button-label">{selectedPath ? projectLabel(selectedPath) : labels.newProject}</span>
      <Icon name="expand" />
    </button>
    {open && <div className="project-picker-menu" id={panelId} ref={panel}>
      <button type="button" className="quiet-button icon-label" disabled={busy}
        aria-current={value === "new" ? "true" : undefined}
        onClick={() => pick("new")}><Icon name="addProject" />{labels.newProject}</button>
      <button type="button" className="quiet-button icon-label" disabled={busy}
        onClick={() => { close(); browse(); }}><Icon name="openProject" />{labels.openProject}</button>
      <button type="button" className="quiet-button icon-label" disabled={busy}
        onClick={() => { close(); setLocationError(false); setCustom({ name, root }); }}>
        <Icon name="edit" />{labels.projectNameAndLocation}
      </button>
      {!!projects.length && <div className="project-picker-recents" role="group" aria-label={labels.recentProjects}>
        <p>{labels.recentProjects}</p>
        {projects.map(directory => <button type="button" className="quiet-button icon-label"
          key={directory} disabled={busy} aria-current={directory === selectedPath ? "true" : undefined}
          title={项目路径显示(directory, 平台)} onClick={() => pick("project:" + directory)}>
          <Icon name="project" /><span className="button-label">{projectLabel(directory)}</span>
        </button>)}
      </div>}
    </div>}
    {custom && createPortal(<dialog ref={dialog} className="project-picker-dialog" aria-labelledby={dialogTitleId}
      onCancel={event => { if (choosing || containsComposingInput(event.currentTarget)) event.preventDefault(); }}
      onClose={() => { setCustom(null); button.current?.focus(); }}>
      <form onSubmit={event => {
        event.preventDefault();
        if (choosing || !dialog.current || containsComposingInput(event.currentTarget)) return;
        save(custom.name, custom.root);
        dialog.current.close();
      }}>
        <h2 id={dialogTitleId}>{labels.projectNameAndLocation}</h2>
        <label htmlFor={nameId}>{labels.projectName}</label>
        <input id={nameId} value={custom.name} disabled={choosing} maxLength={120} autoFocus
          onChange={event => setCustom({ ...custom, name: event.target.value })} />
        <div className="project-picker-location">
          <span>{labels.projectLocation}</span>
          <small className="settings-path" title={customLocation ? 项目路径显示(customLocation, 平台) : undefined}>
            {customLocation ? projectName(customLocation) : labels.projectStorage.unavailable}
          </small>
        </div>
        <div className="project-picker-location-actions">
          <button type="button" className="quiet-button" disabled={choosing} onClick={() => void chooseLocation()}>{labels.projectStorage.choose}</button>
          {custom.root && <button type="button" className="quiet-button" disabled={choosing}
            onClick={() => setCustom({ ...custom, root: null })}>{labels.useDefaultProjectLocation}</button>}
        </div>
        {locationError && <p role="alert">{labels.openProjectFailed}</p>}
        <DialogActions confirm={{ label: labels.projectConfirm, disabled: choosing }}
          dismiss={{ label: labels.projectCancel, disabled: choosing, run: () => dialog.current?.close() }} />
      </form>
    </dialog>, document.body)}
  </div>;
}
