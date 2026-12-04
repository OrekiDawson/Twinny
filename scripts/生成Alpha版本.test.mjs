import assert from "node:assert/strict";
import test from "node:test";
import { prereleaseVersion } from "./生成Alpha版本.mjs";

test("allocates a unique prerelease for each run and attempt", () => {
  assert.equal(prereleaseVersion("1.0.0", "alpha", "123", "1"), "1.0.0-alpha.1230001");
  assert.equal(prereleaseVersion("1.0.0", "beta", "123", "1"), "1.0.0-beta.1230001");
  assert.equal(prereleaseVersion("1.0.0", "rc", "123", "1"), "1.0.0-rc.1230001");
  assert.equal(prereleaseVersion("1.0.0+git.abc", "rc", "123", "1"), "1.0.0-rc.1230001+git.abc");
  assert.notEqual(prereleaseVersion("1.0.0", "alpha", "123", "1"), prereleaseVersion("1.0.0", "alpha", "123", "2"));
  assert.notEqual(prereleaseVersion("1.0.0", "alpha", "123", "9999"), prereleaseVersion("1.0.0", "alpha", "124", "1"));
});

test("rejects malformed base versions and run identifiers", () => {
  for (const args of [
    ["1.0.0-alpha.1", "alpha", "123", "1"], ["01.0.0", "alpha", "123", "1"],
    ["1.0.0", "invalid", "123", "1"], ["1.0.0", "alpha", "0", "1"],
    ["1.0.0", "alpha", "123", "01"], ["1.0.0", "rc", "123", "10000"]
  ]) assert.throws(() => prereleaseVersion(...args));
});
