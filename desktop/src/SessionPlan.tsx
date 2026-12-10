import { useId } from "react";
import { Icon } from "./Icon";
import type messages from "./messages.json";

type Labels = (typeof messages)["en-US"]["planControl"];
export type PlanProgress = { explanation: string | null; plan: { step: string; status: "pending" | "inProgress" | "completed" }[] };

export function SessionPlan({ labels, text, progress, running, revise, execute }: {
  labels: Labels; text?: string; progress?: PlanProgress; running?: boolean; revise?: () => void; execute?: () => void;
}) {
  const title = useId();
  return <section className="session-plan" aria-labelledby={title}>
    <div className="plan-heading"><Icon name="plan" /><h2 id={title}>{text ? labels.proposal : running ? labels.progress : labels.lastProgress}</h2></div>
    {text && <p className="plan-text" dir="auto">{text}</p>}
    {progress?.explanation && <p className="plan-text" dir="auto">{progress.explanation}</p>}
    {progress && <ol className="plan-steps">{progress.plan.map(({ step, status }, index) => <li key={index}>
      <span className="plan-step-status" data-status={running ? status : undefined}>{labels.steps[status]}</span>
      <span dir="auto">{step}</span>
    </li>)}</ol>}
    {(revise || execute) && <div className="plan-actions">
      {revise && <button type="button" className="quiet-button" onClick={revise}>{labels.revise}</button>}
      {execute && <button type="button" className="primary-button" onClick={execute}>{labels.execute}</button>}
    </div>}
  </section>;
}
