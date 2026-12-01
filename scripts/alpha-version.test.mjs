import assert from "node:assert/strict";
import test from "node:test";
import { alphaVersion } from "./alpha-version.mjs";

test("allocates a unique prerelease for each run and attempt", () => {
  assert.equal(alphaVersion("0.1.2", "123", "1"), "0.1.3-alpha.123.1");
  assert.notEqual(alphaVersion("0.1.2", "123", "1"), alphaVersion("0.1.2", "123", "2"));
  assert.notEqual(alphaVersion("0.1.2", "123", "1"), alphaVersion("0.1.2", "124", "1"));
  assert.equal(alphaVersion("1.2.99999999999999999999", "123", "1"), "1.2.100000000000000000000-alpha.123.1");
});

test("rejects malformed base versions and run identifiers", () => {
  for (const args of [
    ["0.1.2-alpha.1", "123", "1"], ["0.01.2", "123", "1"],
    ["0.1.2", "0", "1"], ["0.1.2", "123", "01"], ["0.1.2", "123;bad", "1"]
  ]) assert.throws(() => alphaVersion(...args));
});
