import { useMemo } from "react";
import type messages from "./messages.json";
import { 合并子Agent状态, type SubagentEvent } from "./live";

type Labels = typeof messages["en-US"]["subagentPanel"];

export function SubagentPanel({ labels, history, live }: {
  labels: Labels; history: SubagentEvent[]; live?: ReadonlyMap<string, SubagentEvent>;
}) {
  const agents = useMemo(
    () => [...(live ?? 合并子Agent状态(new Map(), history)).values()],
    [history, live],
  );

  return <section className="subagent-panel" aria-label={labels.title}>
    <h2>{labels.title}</h2>
    {agents.length ? <ul className="subagent-list">{agents.map(agent => <li key={agent.id}>
      <strong>{agent.name ?? agent.id}</strong>
      <p>{labels.device} · <span role="status">{labels.statuses[agent.status as keyof Labels["statuses"]] ?? labels.unknown}</span></p>
      {agent.task && <p dir="auto">{agent.task}</p>}
      {agent.progress && <p dir="auto">{agent.progress}</p>}
    </li>)}</ul> : <p className="navigation-status">{labels.empty}</p>}
  </section>;
}
