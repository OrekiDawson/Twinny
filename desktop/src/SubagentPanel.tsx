import { useMemo } from "react";
import type messages from "./messages.json";
import type { SubagentEvent } from "./live";

type Labels = typeof messages["en-US"]["subagentPanel"];

export function SubagentPanel({ labels, history, live }: {
  labels: Labels; history: SubagentEvent[]; live: SubagentEvent[];
}) {
  const agents = useMemo(() => {
    const result = new Map<string, SubagentEvent>();
    for (const event of [...history, ...live]) {
      const previous = result.get(event.id);
      if (!event.spawn && !previous) continue;
      result.set(event.id, {
        ...event,
        name: event.name ?? previous?.name ?? null,
        task: event.task ?? previous?.task ?? null,
        status: event.status ?? previous?.status ?? null,
        progress: event.progress ?? previous?.progress ?? null,
      });
    }
    return [...result.values()];
  }, [history, live]);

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
