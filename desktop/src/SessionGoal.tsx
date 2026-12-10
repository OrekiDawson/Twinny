import { useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { containsComposingInput } from "./composition";
import { Icon } from "./Icon";
import { reviewField } from "./review";
import type messages from "./messages.json";
import type { Locale } from "./theme";

type Labels = typeof messages["en-US"];

export type SessionGoal = {
  objective: string; status: string; time_used_seconds: number | null; created_at: number | null;
};
export type GoalChange = { kind: "create"; objective: string }
  | { kind: "edit"; expected: SessionGoal; objective: string }
  | { kind: "pause" | "clear"; expected: SessionGoal };

function goalDuration(seconds: number, locale: Locale) {
  const units = [["hour", Math.floor(seconds / 3600)], ["minute", Math.floor(seconds / 60) % 60],
    ["second", seconds % 60]] as const;
  return units.filter(([unit, value]) => value > 0 || (unit === "second" && seconds === 0))
    .map(([unit, value]) => new Intl.NumberFormat(locale, { style: "unit", unit, unitDisplay: "short" }).format(value))
    .join(" ");
}

export function SessionGoalBar({ goal, labels: t, locale, disabled, readOnly, stale, refresh, change }: {
  goal: SessionGoal; labels: Labels; locale: Locale; disabled: boolean; readOnly: boolean; stale: boolean;
  refresh: () => void; change: (request: GoalChange) => void;
}) {
  const labels = t.goalControl;
  const dialog = useRef<HTMLDialogElement>(null);
  const dialogTitle = useId();
  const focusReturn = useRef<HTMLElement | null>(null);
  const [draft, setDraft] = useState<{ kind: "edit" | "clear"; snapshot: SessionGoal; objective: string } | null>(null);
  const showing = draft !== null;
  useEffect(() => {
    if (showing) dialog.current?.showModal();
  }, [showing]);

  function open(kind: "edit" | "clear", button: HTMLButtonElement) {
    focusReturn.current = button;
    setDraft({ kind, snapshot: goal, objective: goal.objective });
  }

  return <details className="chat-goal">
    <summary>
      <Icon name="expand" />
      <span className="goal-heading">{t.goal}</span>
      <span className="goal-preview" dir="auto">{goal.objective}</span>
      <span className="goal-status">{stale ? t.goalFailed : reviewField(goal.status, locale)}</span>
      {goal.time_used_seconds != null && <time className="goal-time">{goalDuration(goal.time_used_seconds, locale)}</time>}
    </summary>
    <div className="goal-details">
      <p className="message" dir="auto">{goal.objective}</p>
      {readOnly && !stale && <p>{goal.status === "active" ? labels.pauseInOwner : labels.writerUnavailable}</p>}
      <div className="settings-actions">
        {stale && <button type="button" className="quiet-button" disabled={disabled} onClick={refresh}>{t.goalRefresh}</button>}
        {!stale && !readOnly && goal.created_at != null && goal.status === "active" && <button type="button" className="quiet-button"
          disabled={disabled} onClick={() => change({ kind: "pause", expected: goal })}>{labels.pause}</button>}
        {!stale && !readOnly && goal.created_at != null && goal.status === "paused" && <button type="button" className="quiet-button"
          disabled={disabled} onClick={event => open("edit", event.currentTarget)}>{labels.edit}</button>}
        {!stale && !readOnly && goal.created_at != null && ["paused", "blocked", "complete", "budgetLimited", "usageLimited"].includes(goal.status) &&
          <button type="button" className="quiet-button" disabled={disabled}
            onClick={event => open("clear", event.currentTarget)}>{labels.clear}</button>}
      </div>
    </div>
    {draft && createPortal(<dialog className="project-picker-dialog" ref={dialog} aria-labelledby={dialogTitle}
      onCancel={event => { if (containsComposingInput(event.currentTarget)) event.preventDefault(); }}
      onClose={() => { setDraft(null); focusReturn.current?.focus(); }}>
      <form onSubmit={event => {
        event.preventDefault();
        if (containsComposingInput(event.currentTarget) || disabled || readOnly || stale) return;
        if (draft.kind === "edit" && !draft.objective.trim()) return;
        change(draft.kind === "edit" ? { kind: "edit", expected: draft.snapshot, objective: draft.objective }
          : { kind: "clear", expected: draft.snapshot });
        dialog.current?.close();
      }}>
        <h2 id={dialogTitle}>{draft.kind === "edit" ? labels.edit : labels.clear}</h2>
        {draft.kind === "edit" ? <textarea rows={4} maxLength={4000} autoFocus value={draft.objective} aria-label={t.goal}
          onChange={event => setDraft({ ...draft, objective: event.target.value })} />
          : <p>{labels.clearHint}</p>}
        <div className="settings-actions">
          <button type="button" className="quiet-button" autoFocus={draft.kind === "clear"}
            onClick={() => dialog.current?.close()}>{labels.cancel}</button>
          <button type="submit" className="primary-button" disabled={disabled || readOnly || stale || draft.kind === "edit" && !draft.objective.trim()}>
            {draft.kind === "edit" ? labels.save : labels.clear}
          </button>
        </div>
      </form>
    </dialog>, document.body)}
  </details>;
}
