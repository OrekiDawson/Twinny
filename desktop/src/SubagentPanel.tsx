import type messages from "./messages.json";
import type { SubagentEvent } from "./live";

type Labels = typeof messages["en-US"]["subagentPanel"];

export function SubagentPanel({ labels, 状态 }: {
  labels: Labels; 状态: ReadonlyMap<string, SubagentEvent>;
}) {
  return <section className="subagent-panel" aria-label={labels.title}>
    <h2>{labels.title}</h2>
    <ul className="subagent-list">{[...状态.values()].map(agent => <li key={agent.id}>
      <strong>{agent.name ?? agent.id}</strong>
      <p>{labels.device} · <span role="status">{labels.statuses[agent.status as keyof Labels["statuses"]] ?? labels.unknown}</span></p>
      {agent.task && <p dir="auto">{agent.task}</p>}
      {agent.progress && <p dir="auto">{agent.progress}</p>}
    </li>)}</ul>
  </section>;
}
