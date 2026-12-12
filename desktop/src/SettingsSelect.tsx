import { useEffect, useId, useRef, useState } from "react";
import { Icon, type SymbolName } from "./Icon";
import { isCompositionKey } from "./composition";

export type SettingsOption = { value: string; label: string; disabled?: boolean; summary?: string;
  icon?: SymbolName; tone?: "caution" | "danger" };

export function SettingsSelect({ id, label, value, options, disabled, description, currentLabel, menuTitle, onChange }: {
  id: string; label: string; value: string; options: SettingsOption[]; disabled?: boolean;
  description?: string; currentLabel?: string; menuTitle?: string; onChange: (value: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const root = useRef<HTMLDivElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const menuId = useId();
  const selected = options.find(option => option.value === value);
  const text = selected?.label ?? (value ? currentLabel : undefined);

  useEffect(() => {
    if (!open) return;
    const panel = menu.current;
    (panel?.querySelector<HTMLButtonElement>('[aria-selected="true"]') ??
      panel?.querySelector<HTMLButtonElement>("button:not(:disabled)"))?.focus({ preventScroll: true });
    function outside(event: PointerEvent) {
      if (event.target instanceof Node && !root.current?.contains(event.target)) setOpen(false);
    }
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  }, [open]);

  function close() {
    trigger.current?.focus({ preventScroll: true });
    setOpen(false);
  }

  return <div ref={root} className="settings-select" onBlur={event => {
    if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget)) setOpen(false);
  }}
    onKeyDown={event => {
      if (isCompositionKey(event.nativeEvent)) return;
      if (!open) {
        if (!disabled && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
          event.preventDefault();
          setOpen(true);
        }
        return;
      }
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        close();
        return;
      }
      const choices = [...(menu.current?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)") ?? [])];
      if (!choices.length) return;
      const active = choices.findIndex(choice => choice === document.activeElement);
      const next = event.key === "Home" ? 0 : event.key === "End" ? choices.length - 1
        : event.key === "ArrowDown" ? Math.min(choices.length - 1, active + 1)
        : event.key === "ArrowUp" ? Math.max(0, active - 1) : -1;
      if (next >= 0) {
        event.preventDefault();
        choices[next].focus();
      }
    }}>
    <button ref={trigger} id={id} className="settings-select-trigger" type="button" disabled={disabled}
      aria-haspopup="listbox" aria-expanded={open} aria-controls={open ? menuId : undefined}
      aria-label={[label, text].filter(Boolean).join(" · ")} aria-describedby={description}
      onClick={() => setOpen(!open)}>
      <span className="button-label">{text}</span><Icon name="expand" />
    </button>
    {open && !disabled && <div ref={menu} id={menuId} role="listbox" aria-label={menuTitle ?? label} className="settings-select-list" data-described={menuTitle ? true : undefined}>
      {menuTitle && <div className="settings-select-heading" aria-hidden="true">{menuTitle}</div>}
      {options.map(option => <button key={option.value} type="button" role="option" tabIndex={-1}
        aria-selected={option.value === value} disabled={option.disabled} className="quiet-button"
        data-tone={option.tone}
        onClick={() => { close(); if (option.value !== value) onChange(option.value); }}>
        {option.icon && <Icon name={option.icon} />}
        <span className="settings-option-label">{option.label}{option.summary && <small>{option.summary}</small>}</span>
        {option.icon && option.value === value && <Icon name="checkCircle" />}
      </button>)}
    </div>}
  </div>;
}
