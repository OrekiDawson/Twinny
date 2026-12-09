import { strict as assert } from "node:assert";
import { test } from "node:test";
import { formatShortcut } from "../src/keyboard.ts";

test("Windows 与 Linux 使用英文键名及组合键分隔符", () => {
  const keys = Object.freeze(["Shift", "Enter"]);
  for (const platform of ["windows", "linux"]) {
    assert.deepEqual(formatShortcut(keys, platform), {
      visible: "Shift + Enter", accessible: "Shift + Enter",
    });
    assert.equal(formatShortcut(["Escape"], platform).visible, "Esc");
    assert.equal(formatShortcut(["Backspace"], platform).visible, "Backspace");
  }
  assert.deepEqual(keys, ["Shift", "Enter"]);
});

test("macOS 显示原生符号并保留可读按键名称", () => {
  assert.deepEqual(formatShortcut(["Shift", "Enter"], "macos"), {
    visible: "⇧↩", accessible: "Shift + Enter",
  });
  assert.deepEqual(formatShortcut(["Ctrl", "Option", "Meta", "Tab"], "macos"), {
    visible: "⌃⌥⌘⇥", accessible: "Control + Option + Command + Tab",
  });
  assert.deepEqual(["Backspace", "Delete", "Escape"].map(key => formatShortcut([key], "macos").visible),
    ["⌫", "⌦", "⎋"]);
});
