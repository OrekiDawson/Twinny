import { test } from "node:test";
import { strict as assert } from "node:assert";
import { desktopPlatform, integratedMenuShortcut, orderConfirmation } from "../src/platformUx.ts";

test("confirmation order matches the host policy in DOM order", () => {
  for (const os of ["windows", "linux"]) {
    assert.deepEqual(orderConfirmation(desktopPlatform(os), "confirm", "cancel"), ["confirm", "cancel"]);
  }
  assert.deepEqual(orderConfirmation(desktopPlatform("macos"), "confirm", "cancel"), ["cancel", "confirm"]);
});

test("integrated menu shortcuts preserve composition-related modifier combinations", () => {
  const plain = { key: "o", ctrlKey: true, altKey: false, metaKey: false, shiftKey: false };
  assert.equal(integratedMenuShortcut(plain), "openProject");
  assert.equal(integratedMenuShortcut({ ...plain, key: "q" }), "quit");
  assert.equal(integratedMenuShortcut({ ...plain, key: "q", shiftKey: true }), null);
  assert.equal(integratedMenuShortcut({ ...plain, altKey: true }), null);
  assert.equal(integratedMenuShortcut({ ...plain, key: "f", ctrlKey: false, altKey: true }), "file");
  assert.equal(integratedMenuShortcut({ ...plain, key: "f", ctrlKey: false, altKey: true, shiftKey: true }), null);
});
