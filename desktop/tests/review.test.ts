import { test } from "node:test";
import { strict as assert } from "node:assert";
import { coverageKey, sameSnapshot } from "../src/review.ts";

test("coverage preserves recorded, running and failure states without treating unknown values as current", () => {
  assert.equal(coverageKey("current"), "current");
  assert.equal(coverageKey("running-or-queued"), "running");
  assert.equal(coverageKey("failed"), "failed");
  assert.equal(coverageKey("stale"), "stale");
  assert.equal(coverageKey("skipped"), "unknown");
  assert.equal(coverageKey("success"), "unknown");
});

test("pagination only joins pages from the same snapshot and target", () => {
  const page = { repository: "owner/repo", pullRequest: { number: 1 }, snapshot: "token", headSha: "abc" };
  assert.equal(sameSnapshot(page, { ...page }), true);
  assert.equal(sameSnapshot(page, { ...page, snapshot: "other" }), false);
  assert.equal(sameSnapshot(page, { ...page, repository: "other/repo" }), false);
  assert.equal(sameSnapshot(page, { ...page, pullRequest: { number: 2 } }), false);
  assert.equal(sameSnapshot(page, { ...page, headSha: "def" }), false);
  assert.equal(sameSnapshot({ ...page, snapshot: "" }, { ...page, snapshot: "" }), false);
});
