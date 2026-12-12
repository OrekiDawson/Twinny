import { test } from "node:test";
import { strict as assert } from "node:assert";
import { coverageForResults, coverageKey, reviewField, sameSnapshot } from "../src/review.ts";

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

test("review metadata is localized without inventing unknown states", () => {
  assert.equal(reviewField("critical", "zh-CN"), "严重");
  assert.equal(reviewField("unresolved", "zh-CN"), "未解决");
  assert.equal(reviewField("root-comment", "zh-CN"), "PR 评论");
  assert.equal(reviewField("new-state", "zh-CN"), "未知");
  assert.equal(reviewField("toString", "zh-CN"), "未知");
  assert.equal(reviewField("new-state", "zh-CN", true), "未知（new-state）");
  assert.equal(reviewField(null, "zh-CN"), "未知");
  assert.equal(reviewField("critical", "en-US"), "Critical");
  assert.equal(reviewField("changes_requested", "en-US"), "Changes requested");
  assert.equal(reviewField("new-state", "en-US"), "Unknown");
  assert.equal(reviewField("new-state", "en-US", true), "Unknown (new-state)");
});

test("coverage cannot remain current when the findings target differs", () => {
  const status = { repository: "owner/repo", pullRequest: { number: 1, headSha: "a" } };
  const findings = { repository: "owner/repo", pullRequest: { number: 1 }, headSha: "a" };
  assert.equal(coverageForResults("current", status, findings), "current");
  assert.equal(coverageForResults("current", status, { ...findings, headSha: "b" }), "inconsistent");
  assert.equal(coverageForResults("current", status, { ...findings, repository: "other/repo" }), "inconsistent");
  assert.equal(coverageForResults("current", status, { ...findings, pullRequest: { number: 2 } }), "inconsistent");
  assert.equal(coverageForResults("failed", status, null), "failed");
});
