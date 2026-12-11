import { test } from "node:test";
import { strict as assert } from "node:assert";
import { desktopPlatform, elevationPresentation, integratedMenuShortcut, orderConfirmation, sessionPermissionModes } from "../src/platformUx.ts";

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

test("权限选项使用执行设备的术语及授权路径", () => {
  const 文案 = { windows: "以管理员身份运行", linux: "以 root 身份运行",
    macos: "以管理员权限运行", other: "以提升的权限运行" };
  assert.deepEqual(sessionPermissionModes, ["readOnly", "workspaceWrite", "fullAccess", "administrator"]);
  assert.deepEqual(elevationPresentation("windows", 文案), { label: 文案.windows, setup: "windowsSudo" });
  assert.deepEqual(elevationPresentation("linux", 文案), { label: 文案.linux, setup: "unix" });
  assert.deepEqual(elevationPresentation("macos", 文案), { label: 文案.macos, setup: "unix" });
  assert.deepEqual(elevationPresentation(undefined, 文案), { label: 文案.other, setup: "unknown" });
});
