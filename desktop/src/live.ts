export type LiveEvent = { thread_id: string; turn_id: string; kind: string; item_id: string | null; text: string | null };
export type LiveState = { status: string; items: Record<string, string> };

export function updateLive(previous: LiveState, event: LiveEvent, labels: { running: string; approval: string; completed: string; failed: string; interrupted: string }): LiveState {
  if (event.kind === "delta" && event.item_id && event.text !== null) return { ...previous, items: { ...previous.items, [event.item_id]: (previous.items[event.item_id] || "") + event.text } };
  if (event.kind === "running") return { ...previous, status: labels.running };
  if (event.kind === "approval") return { ...previous, status: labels.approval };
  if (event.kind === "terminal") {
    const status = event.text === "completed" ? labels.completed : event.text === "failed" ? labels.failed : event.text === "interrupted" ? labels.interrupted : previous.status;
    return { ...previous, status };
  }
  return previous;
}
