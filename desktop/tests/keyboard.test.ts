import { strict as assert } from "node:assert";
import { test } from "node:test";
import { formatShortcut, 会话输入按键 } from "../src/keyboard.ts";
import { isCompositionKey } from "../src/composition.ts";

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
    visible: "⇧↩", accessible: "Shift + Return",
  });
  assert.deepEqual(formatShortcut(["Enter"], "macos"), { visible: "↩", accessible: "Return" });
  assert.deepEqual(formatShortcut(["Ctrl", "Option", "Meta", "Tab"], "macos"), {
    visible: "⌃⌥⌘⇥", accessible: "Control + Option + Command + Tab",
  });
  assert.deepEqual(["Backspace", "Delete", "Escape"].map(key => formatShortcut([key], "macos").visible),
    ["⌫", "⌦", "⎋"]);
});

test("会话输入区只提交无修饰且已结束组字的非空回车", () => {
  const 回车 = { key: "Enter", shiftKey: false, ctrlKey: false, altKey: false, metaKey: false, repeat: false };
  assert.equal(会话输入按键(回车, false, true), "提交");
  assert.equal(会话输入按键({ ...回车, key: "Return" }, false, true), "提交");
  assert.equal(会话输入按键({ ...回车, shiftKey: true }, false, true), null);
  assert.equal(会话输入按键({ ...回车, metaKey: true }, false, true), null);
  assert.equal(会话输入按键(回车, false, false), "拦截回车");
  assert.equal(会话输入按键({ ...回车, repeat: true }, false, true), "拦截回车");
  for (const 组字事件 of [{ ...回车, isComposing: true }, { ...回车, keyCode: 229 }]) {
    assert.equal(会话输入按键(回车, isCompositionKey(组字事件 as KeyboardEvent), true), null);
  }
});
