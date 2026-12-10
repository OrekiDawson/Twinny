import { useId, useState } from "react";
import { Icon } from "./Icon";
import type messages from "./messages.json";

type Labels = (typeof messages)["en-US"]["providerFailure"];
export type ProviderProblem = {
  reason: "authenticationOrAccessDenied" | "quotaExhausted" | "modelUnavailable" | "rateLimited"
    | "temporarilyUnavailable" | "connectionFailed" | "streamDisconnected" | "sessionLimit" | "policyDenied" | "unknown";
  httpStatusCode: number | null;
  impact: "unfinished" | "toolsMayHaveRun";
  canRetryDraft: boolean;
  recovered: boolean;
  responseRetryLimitReached: boolean;
};
export function ProviderFailure({ problem, labels, settings, retry, chooseModel, reconnect, disabled }: {
  problem: ProviderProblem; labels: Labels; settings?: () => void; retry?: () => void;
  chooseModel?: () => void; reconnect?: () => void; disabled: boolean;
}) {
  const [copy, setCopy] = useState<"copied" | "copyFailed" | null>(null);
  const title = useId();
  const heading = labels.titles[problem.reason];
  const guidance = problem.httpStatusCode === 401 ? labels.invalidCredential
    : problem.httpStatusCode === 403 ? labels.denied
    : labels[problem.reason];
  const canConfigure = ["authenticationOrAccessDenied", "modelUnavailable", "quotaExhausted"].includes(problem.reason);
  const canChooseModel = ["modelUnavailable", "temporarilyUnavailable", "rateLimited", "sessionLimit"].includes(problem.reason);
  const details = [problem.httpStatusCode && `HTTP ${problem.httpStatusCode}`, labels.source,
    problem.responseRetryLimitReached && labels.retryLimit].filter(Boolean);
  async function copyDiagnostic() {
    try { await navigator.clipboard.writeText([heading, ...details].join("\n")); setCopy("copied"); }
    catch { setCopy("copyFailed"); }
  }
  return <section className="provider-failure" data-recovered={problem.recovered || undefined} aria-labelledby={title}>
    <Icon name={problem.recovered ? "checkCircle" : "cloudOff"} />
    <div className="provider-failure-content">
      <div className="provider-failure-heading">
        <h2 id={title}>{heading}</h2>
        {problem.recovered && <span className="provider-failure-restored">{labels.recovered}</span>}
      </div>
      {!problem.recovered && <p>{guidance}</p>}
      <p>{labels[problem.impact]}</p>
      {!problem.recovered && (retry || reconnect || canChooseModel && chooseModel || canConfigure && settings) && <div className="provider-failure-actions">
        {retry && <button type="button" className="quiet-button" onClick={retry} disabled={disabled}>{labels.retry}</button>}
        {reconnect && <button type="button" className="quiet-button" onClick={reconnect} disabled={disabled}>{labels.reconnect}</button>}
        {canChooseModel && chooseModel && <button type="button" className="quiet-button" onClick={chooseModel} disabled={disabled}>{labels.chooseModel}</button>}
        {canConfigure && settings && <button type="button" className="quiet-button" onClick={settings} disabled={disabled}>{labels.settings}</button>}
      </div>}
      <details>
        <summary><Icon name="expand" />{labels.details}</summary>
        <ul className="provider-diagnostics">{details.map(item => <li key={String(item)}>{item}</li>)}</ul>
        <button type="button" className="quiet-button" onClick={() => void copyDiagnostic()}>{labels.copy}</button>
        {copy && <span role="status">{labels[copy]}</span>}
      </details>
    </div>
  </section>;
}
