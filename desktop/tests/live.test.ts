import { test } from "node:test";
import { strict as assert } from "node:assert";
import { updateLive, type LiveEvent } from "../src/live.ts";

test("renders incremental output and preserves failed and approval states", () => {
  const labels = { running: "running", approval: "approval not handled", completed: "completed", failed: "failed", interrupted: "interrupted" };
  const event: LiveEvent = { thread_id: "s", turn_id: "t", kind: "running", item_id: null, text: null };
  let state = updateLive({ status: "", items: {} }, event, labels);
  assert.equal(state.status, "running");
  state = updateLive(state, { ...event, kind: "delta", item_id: "i", text: "one" }, labels);
  state = updateLive(state, { ...event, kind: "delta", item_id: "i", text: " two" }, labels);
  assert.equal(state.items.i, "one two");
  assert.equal(updateLive(state, { ...event, kind: "terminal", text: "failed" }, labels).status, "failed");
  assert.equal(updateLive(state, { ...event, kind: "approval" }, labels).status, "approval not handled");
  assert.equal(updateLive(state, { ...event, kind: "terminal", text: "unexpected" }, labels).status, "running");
});

test("repeated reconnect events update one status and preserve pending approval", () => {
  const labels = { running: "running", approval: "approval", completed: "", failed: "failed", interrupted: "interrupted" };
  const event: LiveEvent = { thread_id: "s", turn_id: "t", kind: "retry_wait", item_id: null, text: null };
  const waiting = updateLive({ status: labels.running, items: { answer: "partial" } }, event, labels);
  assert.equal(waiting.status, "providerRetryWaiting");
  assert.deepEqual(updateLive(waiting, event, labels), waiting);
  const approval = { ...waiting, status: labels.approval };
  assert.equal(updateLive(approval, event, labels), approval);
  assert.equal(updateLive(waiting, { ...event, kind: "terminal", text: "interrupted" }, labels).status, labels.interrupted);
});
