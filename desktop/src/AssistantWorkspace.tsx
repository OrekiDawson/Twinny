import type { ReactNode } from "react";
import { Icon } from "./Icon";
import type messages from "./messages.json";

type Labels = typeof messages["en-US"];
type Session = { id: string; preview: string; status: string | null };

export function AssistantWorkspace({ labels, composer, sessions, busy, loading, onOpen, onHistory, onSettings }: {
  labels: Labels; composer: ReactNode; sessions: Session[] | null; busy: boolean; loading: boolean;
  onOpen: (id: string) => void; onHistory: () => void; onSettings: () => void;
}) {
  const active = sessions?.filter(session => session.status === "active") ?? [];
  const recent = sessions?.filter(session => session.status !== "active").slice(0, 5) ?? [];
  function historyRows(items: Session[]) {
    return <ul className="assistant-task-list">
      {items.map(({ id, preview }) => <li key={id}>
        <button type="button" className="quiet-button" title={preview || labels.sessionUntitled}
          disabled={busy} onClick={() => onOpen(id)}>{preview || labels.sessionUntitled}</button>
      </li>)}
    </ul>;
  }
  return <div className="assistant-workspace">
    <header className="assistant-workspace-header">
      <h1>{labels.personalAssistant}</h1>
      <button type="button" className="quiet-button icon-label" onClick={onSettings}>
        <Icon name="appearance" />{labels.nativeMenu.settings}
      </button>
    </header>
    {composer}
    {!!active.length && <section aria-label={labels.assistantRunningTasks}>
      <h2>{labels.assistantRunningTasks}</h2>
      {historyRows(active)}
    </section>}
    <section aria-label={labels.assistantRecentChats}>
      <div className="assistant-history-heading">
        <h2>{labels.assistantRecentChats}</h2>
        <button type="button" className="quiet-button icon-label" disabled={busy} onClick={onHistory}>
          <Icon name="search" />{labels.searchChats}
        </button>
      </div>
      {loading ? <p role="status">{labels.sessionLoading}</p>
        : recent.length ? historyRows(recent)
        : sessions?.length === 0 && <p>{labels.assistantNoHistory}</p>}
    </section>
  </div>;
}
