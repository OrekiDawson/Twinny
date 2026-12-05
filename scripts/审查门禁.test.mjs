import { test } from "node:test";
import assert from "node:assert/strict";
import { 判定审查门禁, 纯文档变更, 初核退出码 } from "./审查门禁.mjs";

const 项 = (id, name, app, conclusion = "success", status = "completed") => ({ id, name, app: { id: app }, conclusion, status });
const 基础 = () => [
  项(1, "Socket Security: Project Report", 156372),
  项(2, "Socket Security: Pull Request Alerts", 156372),
  项(3, "Kody Code Review", 413034),
];
const 源码 = [{ filename: "crates/core.rs", status: "modified" }];
const 通过 = (检查, 文件 = 源码, 线程 = []) => 判定审查门禁({ 检查, 文件, 文件数量: 文件.length, 线程 }).初核通过;

test("初核不能作为完整合并门禁的成功结果", () => {
  assert.equal(初核退出码({ 初核通过: true }), 2);
  assert.equal(初核退出码({ 初核通过: false }), 1);
});

test("仅接受可信来源完成的审查和 Socket 检查", () => {
  assert.equal(通过(基础()), true);
  assert.equal(通过(基础().filter((项) => 项.id !== 2)), false);
  assert.equal(通过([...基础().filter((项) => 项.id !== 2), 项(9, "Socket Security: Pull Request Alerts", 123)]), false);
  assert.equal(通过([...基础(), 项(10, "Socket Security: Project Report", 156372, "neutral")]), false);
  assert.equal(通过([...基础(), 项(11, "Socket Security: Project Report", 156372, null, "in_progress")]), false);
});

test("最新 Kody 跳过或错误不会被旧成功覆盖", () => {
  assert.equal(通过([...基础(), 项(10, "Kody Code Review", 413034, "skipped")]), false);
  assert.equal(通过([...基础(), 项(10, "Kody Code Review", 413034, "failure")]), false);
  assert.equal(通过([...基础(), 项(10, "Kody Code Review", 123, "skipped")]), true);
});

test("可信检查的跳过原因可诊断但不自动放行", () => {
  const 跳过 = { ...项(10, "Kody Code Review", 413034, "skipped"), output: { summary: "PR is paused due to multiple pushes in a short time window." } };
  const 结果 = 判定审查门禁({ 检查: [...基础(), 跳过], 文件: 源码, 文件数量: 1, 线程: [] });
  assert.equal(结果.初核通过, false);
  assert.match(结果.原因.join(";"), /多次推送/);
  const 不明 = 判定审查门禁({ 检查: [...基础(), { ...跳过, output: { summary: "unexpected" } }], 文件: 源码, 文件数量: 1, 线程: [] });
  assert.match(不明.原因.join(";"), /无法确认/);
});

test("未解决的 Kody 线程需要人工核实，已解决的线程不阻止", () => {
  assert.equal(通过(基础(), 源码, [{ author: "kody-ai", isResolved: false, isOutdated: false }]), false);
  assert.equal(通过(基础(), 源码, [{ author: null, isResolved: false, isOutdated: false }]), false);
  assert.equal(通过(基础(), 源码, [{ author: "kody-ai", isResolved: false, isOutdated: true }]), false);
  assert.equal(通过(基础(), 源码, [{ author: "kody-ai", isResolved: true, isOutdated: false }]), true);
  assert.equal(通过(基础(), 源码, null), false);
});

test("文件扩展名只能作为文档候选，不能自动豁免 Kody", () => {
  const 文档 = [{ filename: "docs/目标.md", status: "modified" }];
  assert.equal(通过(基础().filter((项) => 项.id !== 3), 文档), false);
  assert.equal(通过(基础().filter((项) => 项.id !== 2), 文档), false);
  assert.equal(纯文档变更(文档, 2), false);
  assert.equal(纯文档变更([], 0), false);
  assert.equal(纯文档变更([{ filename: "docs/假文档.md", previous_filename: "src/code.rs", status: "renamed" }], 1), false);
  assert.equal(纯文档变更([{ filename: "docs/tool.js", status: "modified" }], 1), false);
});
