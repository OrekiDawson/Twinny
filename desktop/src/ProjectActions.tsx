import { useEffect, useId, useRef, useState } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { containsComposingInput } from "./composition";
import { DialogActions, showConfirmation } from "./DialogActions";
import { Icon } from "./Icon";
import { use上下文菜单, 复制上下文文本 } from "./上下文菜单";
import type messages from "./messages.json";

type Labels = typeof messages["en-US"]["projectMenu"];

export function ProjectActions({ name, directory, selected, labels, actionLabel, blocked, canEdit,
  open, newChat, openFolder, openTerminal, edit, remove, review }: {
  name: string; directory: string; selected: boolean; labels: Labels; actionLabel: string; blocked: boolean;
  canEdit: boolean; open: () => void; newChat: () => void;
  openFolder: () => Promise<void>; openTerminal: () => Promise<void>; edit: (details: boolean) => void;
  remove: () => void; review?: { label: string; toggle: () => void };
}) {
  const row = useRef<HTMLButtonElement>(null);
  const more = useRef<HTMLButtonElement>(null);
  const press = useRef<{ id: number; x: number; y: number; timer: number } | null>(null);
  const held = useRef(false);
  function cancelPress() {
    if (press.current) window.clearTimeout(press.current.timer);
    press.current = null;
  }
  useEffect(() => cancelPress, []);
  const menu = use上下文菜单<HTMLButtonElement>((_, text) => [
    { label: labels.newChat, run: newChat, disabled: blocked },
    ...(isTauri() ? [{ label: labels.openFolder, run: openFolder }, { label: labels.openTerminal, run: openTerminal }]
      : "clipboard" in navigator ? [{ label: text.copyPath, run: () => 复制上下文文本(directory) }] : []),
    { label: labels.rename, run: () => edit(false), disabled: !canEdit },
    { label: labels.settings, run: () => edit(true), disabled: !canEdit },
    ...(review ? [{ label: review.label, run: review.toggle }] : []),
    { label: labels.remove, run: remove, disabled: !canEdit },
  ]);

  return <li onContextMenu={event => {
    // 项目名称与更多按钮之间的空隙同样属于项目条目。
    if (event.target === event.currentTarget && row.current &&
      menu.openAt(row.current, { x: event.clientX, y: event.clientY })) event.preventDefault();
  }}>
    <button ref={row} type="button" className="project-row icon-label" title={directory}
      aria-current={selected ? "true" : undefined} aria-haspopup="menu"
      aria-expanded={!!menu.origin && menu.origin === row.current}
      aria-disabled={blocked || undefined}
      onClick={event => {
        if (!held.current && !blocked) open();
        else if (held.current) event.preventDefault();
        held.current = false;
      }}
      onContextMenu={event => {
        const fromPress = press.current !== null ||
          ("pointerType" in event.nativeEvent && event.nativeEvent.pointerType === "touch");
        cancelPress();
        if (held.current && fromPress) { event.preventDefault(); return; }
        menu.onContextMenu(event);
        if (fromPress && event.defaultPrevented) held.current = true;
      }}
      onKeyDown={event => { held.current = false; menu.onKeyDown(event); }}
      onPointerDown={event => {
        cancelPress();
        held.current = false;
        if (event.pointerType !== "touch" || !event.isPrimary) return;
        const { pointerId, clientX: x, clientY: y, currentTarget } = event;
        press.current = { id: pointerId, x, y, timer: window.setTimeout(() => {
          held.current = menu.openAt(currentTarget, { x, y });
          press.current = null;
        }, 550) };
      }}
      onPointerMove={event => {
        const pending = press.current;
        if (pending?.id === event.pointerId && Math.hypot(event.clientX - pending.x, event.clientY - pending.y) > 8) cancelPress();
      }}
      onPointerUp={cancelPress} onPointerCancel={cancelPress} onLostPointerCapture={cancelPress}>
      <Icon name="project" filled={selected} /><span className="button-label">{name}</span>
    </button>
    <button ref={more} type="button" className="quiet-button workbench-icon project-actions"
      aria-label={actionLabel} title={actionLabel}
      aria-haspopup="menu" aria-expanded={!!menu.origin && menu.origin === more.current}
      onClick={event => menu.openAt(event.currentTarget)}
      onContextMenu={menu.onContextMenu} onKeyDown={event => {
        if (event.key === "ArrowDown" && !containsComposingInput(event.currentTarget)) {
          event.preventDefault();
          menu.openAt(event.currentTarget);
        } else menu.onKeyDown(event);
      }}><Icon name="more" /></button>
  </li>;
}

export function ProjectMenuDialog({ name, directory, mode, labels, dismiss, save, remove }: {
  name: string; directory: string; mode: "rename" | "settings" | "remove"; labels: Labels;
  dismiss: () => void; save: (next: string) => void; remove: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const titleId = useId();
  const nameId = useId();
  const [draft, setDraft] = useState(name);
  const [failed, setFailed] = useState(false);
  useEffect(() => { showConfirmation(dialog.current); }, []);
  return <dialog className="project-picker-dialog" ref={dialog} aria-labelledby={titleId} onCancel={dismiss}>
    <form onSubmit={event => {
      event.preventDefault();
      if (containsComposingInput(event.currentTarget)) return;
      try {
        if (mode === "remove") remove();
        else save(draft.trim());
        dismiss();
      } catch { setFailed(true); }
    }}>
      <h2 id={titleId}>{labels[mode]}</h2>
      {mode === "remove" ? <p>{labels.removeDescription.replace("{project}", name)}</p> : <>
        <label htmlFor={nameId}>{labels.name}</label>
        <input id={nameId} value={draft} onChange={event => setDraft(event.target.value)}
          maxLength={80} autoComplete="off" />
        {mode === "settings" && <p className="settings-path" dir="auto">{directory}</p>}
      </>}
      {failed && <p role="alert">{labels.saveFailed}</p>}
      <DialogActions dangerous={mode === "remove"} confirm={{ label: mode === "remove" ? labels.remove : labels.save,
        disabled: mode !== "remove" && !draft.trim() }} dismiss={{ label: labels.cancel, run: dismiss }} />
    </form>
  </dialog>;
}
