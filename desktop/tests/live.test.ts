import { test } from "node:test";
import { strict as assert } from "node:assert";
import { 合并子Agent状态, updateLive, 合并远端会话页, 合并远端活动, 读取远端任务记录, 远端任务重试键, 远端访问被拒绝, 远端工作区权限,
  type LiveEvent, type 执行活动, type 远端活动记录, type 远端活动页, type 远端任务页 } from "../src/live.ts";

test("远端权限只在新版执行端确认当前轮次启动后标为已确认", () => {
  const 预设 = { plannedExecutionPermission: "workspaceWrite" };
  const 旧端 = { executionPermission: "workspaceWrite" };
  const 活动 = { requestId: "task", turnId: "active-turn", state: "running", turnStatus: null, outputAvailable: false };
  assert.equal(远端工作区权限(预设, undefined), "planned");
  assert.equal(远端工作区权限(预设, { ...活动, state: "accepted" }), "planned");
  assert.equal(远端工作区权限(预设, { ...活动, turnId: null }), "planned");
  assert.equal(远端工作区权限(预设, 活动), "confirmed");
  assert.equal(远端工作区权限(预设, { ...活动, state: "completed" }), "planned");
  assert.equal(远端工作区权限(旧端, 活动), "planned");
  assert.equal(远端工作区权限({ ...旧端, plannedExecutionPermission: null }, 活动), "unknown");
});

test("renders incremental output and preserves failed and approval states", () => {
  const labels = { running: "running", approval: "approval not handled", completed: "completed", failed: "failed", interrupted: "interrupted" };
  const event: LiveEvent = { thread_id: "s", turn_id: "t", kind: "running", item_id: null, text: null };
  let state = updateLive({ status: "", items: {} }, event, labels);
  assert.equal(state.status, "running");
  state = updateLive(state, { ...event, kind: "delta", item_id: "i", text: "one" }, labels);
  state = updateLive(state, { ...event, kind: "delta", item_id: "i", text: " two" }, labels);
  assert.equal(state.items.i, "one two");
  assert.equal(updateLive(state, { ...event, kind: "terminal", text: "failed" }, labels).status, "failed");
  assert.equal(updateLive(state, { ...event, kind: "approval" }, labels).status, "approval not handled");
  assert.equal(updateLive(state, { ...event, kind: "terminal", text: "unexpected" }, labels).status, "running");
});

test("repeated reconnect events update one status and preserve pending approval", () => {
  const labels = { running: "running", approval: "approval", completed: "", failed: "failed", interrupted: "interrupted" };
  const event: LiveEvent = { thread_id: "s", turn_id: "t", kind: "retry_wait", item_id: null, text: null };
  const waiting = updateLive({ status: labels.running, items: { answer: "partial" } }, event, labels);
  assert.equal(waiting.status, "providerRetryWaiting");
  assert.deepEqual(updateLive(waiting, event, labels), waiting);
  const approval = { ...waiting, status: labels.approval };
  assert.equal(updateLive(approval, event, labels), approval);
  assert.equal(updateLive(waiting, { ...event, kind: "terminal", text: "interrupted" }, labels).status, labels.interrupted);
});

test("真实命令输出在其条目累积并以最终快照为准", () => {
  const 文案 = { running: "running", approval: "approval", completed: "", failed: "failed", interrupted: "interrupted" };
  const 命令: 执行活动 = { kind: "command", status: "running", label: "echo hello", output: null,
    exitCode: null, files: [], truncated: false };
  const 通知: LiveEvent = { thread_id: "s", turn_id: "t", kind: "activity", item_id: "c", text: null, activity: 命令 };
  let 状态 = updateLive({ status: "", items: {} }, 通知, 文案);
  const 增量: LiveEvent = { thread_id:"s", turn_id:"t", kind:"command_output", item_id:"c", text:"一段" };
  状态 = updateLive(状态, 增量, 文案);
  状态 = updateLive(状态, { ...增量, text: "输出" }, 文案);
  assert.deepEqual(状态.items["activity:item:c"], { ...命令, output: "一段输出" });
  const 完成: 执行活动 = { ...命令, status:"completed", exitCode:0, output:"完整输出" };
  状态 = updateLive(状态, { ...通知, activity: 完成 }, 文案);
  assert.deepEqual(Object.values(状态.items), [完成]);
  assert.equal(updateLive(状态, 增量, 文案), 状态);
  const 差异: 执行活动 = { ...命令, kind:"diff", output:"+行" };
  状态 = updateLive(状态, { ...通知, item_id:null, activity: 差异 }, 文案);
  状态 = updateLive(状态, { ...通知, item_id:null, activity: { ...差异, output:null } }, 文案);
  assert.deepEqual(Object.values(状态.items), [完成]);
});

test("轮询重新读取远端任务首页并更新第九轮", async () => {
  const 请求: (string | null)[] = [];
  const 首批 = Array.from({ length: 8 }, (_, 索引) => ({
    requestId: String(索引 + 1), state: "completed", turnId: String(索引 + 1), turnStatus: "completed", outputAvailable: true,
  }));
  let 已完成 = false;
  async function 读页(游标: string | null): Promise<远端任务页> {
    请求.push(游标);
    if (游标 === null) return { sessionId: "远端", tasks: 首批, nextCursor: "8" };
    assert.equal(游标, "8");
    return { sessionId: "远端", tasks: [{
      requestId: "9", state: 已完成 ? "completed" : "running", turnId: "当前轮次",
      turnStatus: 已完成 ? "completed" : null, outputAvailable: 已完成,
    }], nextCursor: null };
  }
  const 首次结果 = await 读取远端任务记录(null, 读页, () => true);
  assert.deepEqual(请求, [null, "8"]);
  assert.equal(首次结果?.任务.find(任务 => 任务.state === "running")?.turnId, "当前轮次");

  已完成 = true;
  const 后续结果 = await 读取远端任务记录(首次结果, 读页, () => true);
  assert.deepEqual(请求, [null, "8", null, "8"]);
  assert.equal(后续结果?.任务.length, 9);
  assert.equal(后续结果?.任务.at(-1)?.turnStatus, "completed");
});

test("宿主淘汰历史回执后重新查询首页，只有首页拒绝才报告撤权", async () => {
  const 请求: Array<string | null> = [];
  const 读页 = async (游标: string | null): Promise<远端任务页> => {
    请求.push(游标);
    if (游标 === "已淘汰") throw "accessDenied";
    return { sessionId: "远端", tasks: [], nextCursor: 请求.length === 1 ? "已淘汰" : null };
  };
  assert.deepEqual((await 读取远端任务记录(null, 读页, () => true))?.任务, []);
  assert.deepEqual(请求, [null, "已淘汰", null]);

  const 首页拒绝 = async (): Promise<远端任务页> => { throw "accessDenied"; };
  await assert.rejects(读取远端任务记录(null, 首页拒绝, () => true), 故障 => 故障 === "accessDenied");

  const 历史持续变化 = async (游标: string | null): Promise<远端任务页> => {
    if (游标) throw "accessDenied";
    return { sessionId: "远端", tasks: [], nextCursor: "已淘汰" };
  };
  await assert.rejects(读取远端任务记录(null, 历史持续变化, () => true), 故障 => 故障 === "runtimeUnavailable");
});

test("离开远端会话时停止分页，循环游标也会结束查询", async () => {
  let 正在观察 = true;
  const 读页 = async (): Promise<远端任务页> => {
    正在观察 = false;
    return { sessionId: "远端", tasks: [], nextCursor: "不前进" };
  };
  assert.equal(await 读取远端任务记录(null, 读页, () => 正在观察), null);
  await assert.rejects(
    读取远端任务记录(null, 读页, () => true),
    错误 => 错误 === "unexpected",
  );
});

test("首页的排队和撤回结果始终重新读取", async () => {
  const 请求: (string | null)[] = [];
  let 状态 = "queued";
  async function 读页(游标: string | null): Promise<远端任务页> {
    请求.push(游标);
    if (游标 === null) return { sessionId: "远端", tasks: [{
      requestId: "排队任务", state: 状态, turnId: null, turnStatus: null, outputAvailable: false,
    }], nextCursor: "排队任务" };
    return { sessionId: "远端", tasks: [], nextCursor: null };
  }
  const 排队时 = await 读取远端任务记录(null, 读页, () => true);
  状态 = "cancelled";
  const 撤回后 = await 读取远端任务记录(排队时, 读页, () => true);
  const 后续 = await 读取远端任务记录(撤回后, 读页, () => true);
  assert.deepEqual(请求, [null, "排队任务", null, "排队任务", null, "排队任务"]);
  assert.equal(后续?.任务[0]?.state, "cancelled");
});

test("远程普通任务重试不受活动轮次或提交按钮变化影响", () => {
  const 目标 = ["已配对设备", "项目", "会话"];
  const 内容 = "执行同一任务";
  assert.equal(远端任务重试键(目标, "queue", 内容, "原轮次"), 远端任务重试键(目标, "run", 内容, null));
  assert.notEqual(远端任务重试键(目标, "queue", 内容, "原轮次"), 远端任务重试键(目标, "steer", 内容, "原轮次"));
  assert.notEqual(远端任务重试键(目标, "steer", 内容, "原轮次"), 远端任务重试键(目标, "steer", 内容, "新轮次"));
});

test("只在真正的授权拒绝或解绑时视为无权访问", () => {
  assert.equal(远端访问被拒绝("accessDenied"), true);
  assert.equal(远端访问被拒绝("device_not_paired"), true);
  for (const 状态 of ["peer_unavailable", "timedOut", "runtimeUnavailable", "resultUnavailable"]) {
    assert.equal(远端访问被拒绝(状态), false);
  }
});

test("远程活动重连忽略已读增量，保留此前内容并标记断档", () => {
  const 初始: 远端活动记录 = { 范围: "设备、会话与任务", 游标: 0, 缺失: false, 条目: new Map(), 待衔接: new Set() };
  const 首条 = { cursor: 1, text: "第一段", kind: "messageDelta", itemId: "消息", truncated: false } as const;
  const 原文 = 合并远端活动(初始, { events: [首条], nextCursor: 1, hasMore: false, lost: false });
  const 断档页 = 合并远端活动(原文, {
    events: [首条, { ...首条, cursor: 4, itemId: "另一条消息", text: "其他输出" }], nextCursor: 4, hasMore: true, lost: true,
  });
  const 补读 = 合并远端活动(断档页, {
    events: [{ ...首条, cursor: 5, text: "恢复后的输出" }], nextCursor: 5, hasMore: false, lost: false,
  });
  assert.equal(补读.条目.get("item:消息")?.text, "第一段\n…\n恢复后的输出");
  assert.equal(补读.游标, 5);
  assert.equal(补读.缺失, true);
  const 完成页: 远端活动页 = { events: [{
    ...首条, cursor: 6, kind: "messageFinal", text: "截短的最终摘要", truncated: true,
  }], nextCursor: 6, hasMore: false, lost: false };
  const 完成 = 合并远端活动(补读, 完成页);
  assert.equal(完成.条目.get("item:消息")?.text, "第一段\n…\n恢复后的输出");
  assert.equal(完成.条目.get("item:消息")?.truncated, true);
  assert.equal(完成.游标, 6);
  assert.deepEqual(合并远端活动(完成, 完成页), 完成);

  const 截短片段 = 合并远端活动(原文, {
    events: [{ ...首条, cursor: 2, text: "部分内容", truncated: true }], nextCursor: 2, hasMore: false, lost: false,
  });
  assert.equal(截短片段.条目.get("item:消息")?.truncated, true);
});

test("轮流复核未知历史，每次仍查询末页的活动轮次", async () => {
  const 请求: (string | null)[] = [];
  const 回执 = (编号: string, 状态: string) => ({ requestId: 编号, state: 状态, turnId: null, turnStatus: null, outputAvailable: false });
  let 旧任务一已结束 = false;
  async function 读页(游标: string | null): Promise<远端任务页> {
    请求.push(游标);
    if (游标 === null) return { sessionId: "远端", tasks: [回执("旧任务一", 旧任务一已结束 ? "completed" : "outcomeUnknown")], nextCursor: "旧任务一" };
    if (游标 === "旧任务一") return { sessionId: "远端", tasks: [回执("旧任务二", "outcomeUnknown")], nextCursor: "旧任务二" };
    if (游标 === "旧任务二") return { sessionId: "远端", tasks: [回执("旧任务三", "outcomeUnknown")], nextCursor: "旧任务三" };
    if (游标 === "旧任务三") return { sessionId: "远端", tasks: [回执("已完成", "completed")], nextCursor: "已完成" };
    return { sessionId: "远端", tasks: [回执("当前任务", "running")], nextCursor: null };
  }
  const 首次结果 = await 读取远端任务记录(null, 读页, () => true);
  旧任务一已结束 = true;
  const 后续结果 = await 读取远端任务记录(首次结果, 读页, () => true);
  const 第三次结果 = await 读取远端任务记录(后续结果, 读页, () => true);
  assert.deepEqual(请求, [null, "旧任务一", "旧任务二", "旧任务三", "已完成", null, "已完成", null, "旧任务一", "已完成"]);
  assert.equal(后续结果?.任务[0].state, "completed");
  assert.deepEqual(第三次结果?.任务, 后续结果?.任务);
});

test("分段刷新远端会话时保留未复核历史和手动分页游标", () => {
  const 页 = (ids: string[], nextCursor: string | null) =>
    ({ project: "WowType", sessions: ids.map(id => ({ id })), nextCursor });
  const 原首页已满 = 页(["1", "2", "3"], null);
  const 新首页 = 合并远端会话页(原首页已满, 页(["0", "1", "2"], "2"), null);
  assert.deepEqual(新首页, 页(["0", "1", "2", "3"], "2"));
  const 已展开 = 页(["1", "2", "3", "4", "5", "6"], "6");
  const 刷新首页 = 合并远端会话页(已展开, 页(["0", "2"], "2"), null);
  assert.deepEqual(刷新首页, 页(["0", "2", "3", "4", "5", "6"], "6"));
  const 刷新历史 = 合并远端会话页(刷新首页, 页(["3", "5"], "5"), "2");
  assert.deepEqual(刷新历史, 页(["0", "2", "3", "5", "6"], "6"));
  const 确认新末页 = 合并远端会话页(刷新历史, 页(["7"], null), "5");
  assert.deepEqual(确认新末页, 页(["0", "2", "3", "5", "7"], null));
  assert.deepEqual(合并远端会话页(确认新末页, 页([], null), null), 页([], null));
});

test("子 Agent 重复回执不刷新，后续状态保留已有任务且不添加未知会话", () => {
  const 生成 = { id: "sub-1", spawn: true, name: "Verifier", task: "Check packaging", status: "running", progress: null };
  const 未知更新 = { ...生成, id: "unknown", spawn: false };
  const 已派发 = 合并子Agent状态(new Map(), [生成, 未知更新]);
  assert.equal(已派发.size, 1);
  assert.equal(合并子Agent状态(已派发, [生成, 未知更新]), 已派发);
  const 更新 = { ...生成, spawn: false, name: null, task: null, status: "completed", progress: "Done" };
  const 已完成 = 合并子Agent状态(已派发, [更新, 更新]);
  assert.equal(已完成.size, 1);
  assert.equal(已完成.get(生成.id)?.task, 生成.task);
  assert.equal(已完成.get(生成.id)?.status, "completed");
  assert.equal(已派发.get(生成.id)?.status, "running");
  assert.equal(合并子Agent状态(已完成, [更新]), 已完成);
});
