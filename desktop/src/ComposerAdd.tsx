import { useId, useEffect, useRef, useState } from "react";
import { isCompositionKey } from "./composition";
import { Icon } from "./Icon";

export function ComposerAdd({ label, attachmentLabel, disabled, pickAttachment }: {
  label: string; attachmentLabel: string; disabled: boolean; pickAttachment: () => void;
}) {
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const item = useRef<HTMLButtonElement>(null);
  const host = useRef<HTMLDivElement>(null);
  const panelId = useId();
  function close() {
    trigger.current?.focus();
    setOpen(false);
  }
  useEffect(() => {
    if (!open) return;
    item.current?.focus();
    const outside = (event: PointerEvent) => {
      if (event.target instanceof Node && !host.current?.contains(event.target)) setOpen(false);
    };
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  }, [open]);
  return <div className="composer-add" ref={host}
    onBlur={event => { if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget)) setOpen(false); }}
    onKeyDown={event => {
      if (!open || isCompositionKey(event.nativeEvent)) return;
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        close();
      } else if (event.key === "ArrowUp" || event.key === "ArrowDown") {
        event.preventDefault();
        item.current?.focus();
      }
    }}>
    <button type="button" className="quiet-button workbench-icon composer-add-trigger" ref={trigger}
      aria-label={label} title={label} aria-expanded={open} aria-controls={open ? panelId : undefined}
      disabled={disabled} onClick={() => setOpen(!open)}
      onKeyDown={event => { if (!open && event.key === "ArrowDown") { event.preventDefault(); setOpen(true); } }}>
      <Icon name="add" />
    </button>
    {open && <div className="project-picker-menu composer-add-menu" id={panelId}>
      <button type="button" className="quiet-button icon-label" ref={item} disabled={disabled}
        onClick={() => { close(); pickAttachment(); }}>
        <Icon name="attachFile" />{attachmentLabel}
      </button>
    </div>}
  </div>;
}
