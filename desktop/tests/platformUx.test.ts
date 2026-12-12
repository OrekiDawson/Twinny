import { test } from "node:test";
import { strict as assert } from "node:assert";
import { absoluteProjectPath, desktopPlatform, elevationPresentation, integratedMenuShortcut, orderConfirmation, sessionPermissionModes, 去重项目路径, 项目路径显示 } from "../src/platformUx.ts";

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
  assert.deepEqual(sessionPermissionModes, ["workspaceWrite", "autoReview", "fullAccess", "administrator"]);
  assert.deepEqual(elevationPresentation("windows", 文案), { label: 文案.windows, setup: "windowsSudo" });
  assert.deepEqual(elevationPresentation("linux", 文案), { label: 文案.linux, setup: "unix" });
  assert.deepEqual(elevationPresentation("macos", 文案), { label: 文案.macos, setup: "unix" });
  assert.deepEqual(elevationPresentation(undefined, 文案), { label: 文案.other, setup: "unknown" });
});

test("最近项目只接纳真实路径格式", () => {
  assert.equal(absoluteProjectPath("navigation-local-repo", "windows"), false);
  assert.equal(absoluteProjectPath("C:/项目/WowType", "windows"), true);
  assert.equal(absoluteProjectPath(String.raw`\\?\C:\项目\WowType`, "windows"), true);
  assert.equal(absoluteProjectPath("/home/user/WowType", "linux"), true);
  assert.equal(absoluteProjectPath("new-project", "linux"), false);
});

test("最近项目合并同一 Windows 本地路径并保留当前项目的路径", () => {
  const 工作树 = "\\\\?\\C:\\项目\\WowType";
  const 别名 = "c:/项目/WowType";
  const 其他项目 = "C:/项目/wowtype";
  const 特殊路径 = "\\\\?\\C:\\项目\\WowType.";
  assert.deepEqual(去重项目路径([工作树, 别名, 其他项目, 特殊路径], "windows"), [工作树, 其他项目, 特殊路径]);
  assert.deepEqual(去重项目路径(["/项目/WowType", "/项目/wowtype", "/项目/WowType"], "linux"), ["/项目/WowType", "/项目/wowtype"]);
});


test("Windows 项目提示采用盘符及网络路径的原生显示格式", () => {
  assert.equal(项目路径显示(String.raw`\\?\C:\项目\WowType`, "windows"), String.raw`C:\项目\WowType`);
  assert.equal(项目路径显示(String.raw`\\?\unc\server\share\项目`, "windows"), String.raw`\\server\share\项目`);
  assert.equal(项目路径显示(String.raw`\\?\C:\项目\WowType`, "linux"), String.raw`\\?\C:\项目\WowType`);
  for (const 路径 of [String.raw`\\?\C:\project.\WowType`, String.raw`\\?\UNC\server\share\project `]) {
    assert.equal(项目路径显示(路径, "windows"), 路径);
  }
});
