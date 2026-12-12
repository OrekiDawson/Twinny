import { useEffect, useId, useRef, useState } from "react";
import { isCompositionKey } from "./composition";
import { Icon } from "./Icon";

export function ProjectActions({ label, reviewLabel, reviewVisible, onReview }: {
  label: string; reviewLabel: string; reviewVisible: boolean; onReview: () => void;
}) {
  const [open, setOpen] = useState(false);
  const host = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const review = useRef<HTMLButtonElement>(null);
  const panelId = useId();
  function close() {
    setOpen(false);
    trigger.current?.focus();
  }

  useEffect(() => {
    if (!open) return;
    review.current?.focus();
    function outside(event: PointerEvent) {
      if (event.target instanceof Node && !host.current?.contains(event.target)) setOpen(false);
    }
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  }, [open]);

  return <div className="project-actions" ref={host}
    onBlur={event => { if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget)) setOpen(false); }}
    onKeyDown={event => {
      if (isCompositionKey(event.nativeEvent)) return;
      if (open && event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        close();
      }
      if (!open && event.key === "ArrowDown") {
        event.preventDefault();
        setOpen(true);
      }
    }}>
    <button ref={trigger} type="button" className="quiet-button workbench-icon"
      aria-label={label} title={label} aria-expanded={open} aria-controls={open ? panelId : undefined}
      onClick={() => setOpen(!open)}><Icon name="more" /></button>
    {open && <div id={panelId} className="workbench-menu-panel project-actions-panel">
      <button ref={review} type="button" className="quiet-button"
        aria-controls="kody-panel" aria-pressed={reviewVisible} onClick={() => { close(); onReview(); }}>
        {reviewLabel}
      </button>
    </div>}
  </div>;
}
