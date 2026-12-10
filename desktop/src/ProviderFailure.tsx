import { useState } from "react";
import type messages from "./messages.json";

type Labels = (typeof messages)["en-US"]["providerFailure"];
export type ProviderProblem = {
  reason: "authenticationOrAccessDenied" | "quotaExhausted" | "modelUnavailable" | "rateLimited"
    | "temporarilyUnavailable" | "connectionFailed" | "streamDisconnected" | "sessionLimit" | "policyDenied" | "unknown";
  httpStatusCode: number | null;
};
export function ProviderFailure({ problem, labels, settings }: {
  problem: ProviderProblem; labels: Labels; settings?: () => void;
}) {
  const [copy, setCopy] = useState<"copied" | "copyFailed" | null>(null);
  const guidance = problem.httpStatusCode === 401 ? labels.invalidCredential
    : problem.httpStatusCode === 403 ? labels.denied
    : labels[problem.reason];
  const canConfigure = ["authenticationOrAccessDenied", "modelUnavailable", "quotaExhausted"].includes(problem.reason);
  const diagnostic = [guidance, problem.httpStatusCode && "HTTP " + problem.httpStatusCode].filter(Boolean).join(" · ");
  async function copyDiagnostic() {
    try { await navigator.clipboard.writeText(diagnostic); setCopy("copied"); }
    catch { setCopy("copyFailed"); }
  }
  return <div className="provider-failure">
    <p className="provider-failure-title">{guidance}</p>
    {canConfigure && settings && <button type="button" className="quiet-button" onClick={settings}>{labels.settings}</button>}
    <details>
      <summary>{labels.details}</summary>
      <p>{diagnostic}</p>
      <button type="button" className="quiet-button" onClick={() => void copyDiagnostic()}>{labels.copy}</button>
      {copy && <span role="status">{labels[copy]}</span>}
    </details>
  </div>;
}
