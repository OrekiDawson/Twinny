use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

static 夹具编号: AtomicU64 = AtomicU64::new(0);

// 独立可执行夹具使用真实管道，不依赖模型、认证或网络。
const 夹具: &str = r##"
use std::io::{self, BufRead, Write};
fn request_id(line: &str) -> &str {
 line.split("\"id\":").nth(1).unwrap().split(|c: char| !c.is_ascii_digit()).next().unwrap()
}
fn main() {
 let input = io::stdin();
 let mut out = io::stdout().lock();
 let mut pending_recovery: Option<String> = None;
 let mut pending_turn: Option<String> = None;
 let mut pending_pause_prepare: Option<String> = None;
 let mut pending_delayed_goal: Option<String> = None;
 let mut 待取消订阅: Option<String> = None;
 let mut 同批新会话 = Vec::new();
 let mut 同批待退订 = Vec::new();
 let mut 同批失效会话 = std::collections::HashSet::new();
 let mut 暂存启动数量 = 0;
 let mut delayed_goal_released = false;
 let mut pause_prepare_status = "active";
 let mut pause_prepare_objective = "old objective";
 let mut t_loaded = false;
 let mut 新目标 = std::collections::HashMap::new();
 let mut resume_status = "active";
 let mut resume_gets = 0;
 for line in input.lock().lines() {
  let line = line.unwrap();
  if line.contains("budget-rejected-marker") {
   std::fs::write("budget-rejected-dispatched", "unexpected").unwrap();
  }
  if line.contains("raw-resume") || line.contains("raw-turn-probe") || line.contains("legacy-only-probe") {
   let mut log = std::fs::OpenOptions::new().create(true).append(true).open("unexpected-goal-request.log").unwrap();
   writeln!(log, "{line}").unwrap();
  }
  if line.contains("initialize\"") {
   if line.contains("fail-init") {
    writeln!(out, "{{\"id\":{},\"error\":{{\"code\":-32000,\"message\":\"init failed\"}}}}", request_id(&line)).unwrap();
   } else {
    writeln!(out, "{{\"id\":{},\"result\":{{\"ready\":true}}}}", request_id(&line)).unwrap();
   }
  } else if line.contains("initialized\"") {
   writeln!(out, "{{\"method\":\"turn/started\",\"params\":{{\"threadId\":\"t\",\"turn\":{{\"id\":\"u\"}}}}}}").unwrap();
   writeln!(out, "{{\"method\":\"test/pid\",\"params\":{{\"pid\":{}}}}}", std::process::id()).unwrap();
  } else if line.contains("test/first") {
   for n in 0..32 { writeln!(out, "{{\"method\":\"thread/tokenUsage/updated\",\"params\":{{\"threadId\":\"t\",\"turnId\":\"u\",\"n\":{n}}}}}").unwrap(); }
   writeln!(out, "{{\"id\":{},\"result\":{{\"first\":true}}}}", request_id(&line)).unwrap();
  } else if line.contains("model/list") || line.contains("thread/list") || line.contains("thread/loaded/list") || line.contains("test/unknown-write") {
   writeln!(out, "{{\"method\":\"test/readonly-pending\"}}").unwrap();
  } else if line.contains("test/readonly-ping") {
   writeln!(out, "{{\"id\":{},\"result\":\"pong\"}}", request_id(&line)).unwrap();
  } else if line.contains("test/retry-upstream-exit") {
   return;
  } else if line.contains("test/retry-finish-unsubscribe") {
   assert!(同批失效会话.is_empty());
   writeln!(out, "{{\"id\":{},\"result\":{{}}}}", request_id(&line)).unwrap();
   if let Some(编号) = 待取消订阅.take() {
    writeln!(out, "{{\"id\":{编号},\"result\":{{\"status\":\"unsubscribed\"}}}}").unwrap();
   }
   for 编号 in 同批待退订.drain(..) {
    writeln!(out, "{{\"id\":{编号},\"result\":{{\"status\":\"unsubscribed\"}}}}").unwrap();
   }
  } else if line.contains("config/read") {
   if std::path::Path::new("暂停重试配置读取").exists() { continue; }
   let 路径 = std::path::PathBuf::from(std::env::var_os("CODEX_HOME").unwrap()).join("config.toml");
   let 配置 = std::fs::read_to_string(&路径).unwrap();
   let (字段, 版本) = if 配置.contains("request_max_retries = 0") { (r#"{"request_max_retries":0}"#, "zero") } else { ("{}", "missing") };
   writeln!(out, "{{\"id\":{},\"result\":{{\"config\":{{\"model_provider\":\"fixture\",\"model_providers\":{{\"fixture\":{字段}}}}},\"layers\":[{{\"name\":{{\"type\":\"user\",\"file\":{:?}}},\"version\":\"{版本}\",\"config\":{{}}}}]}}}}", request_id(&line), 路径.to_str().unwrap()).unwrap();
  } else if line.contains("thread/start") && std::path::Path::new("重试配置竞态").exists() {
   let 路径 = std::path::PathBuf::from(std::env::var_os("CODEX_HOME").unwrap()).join("config.toml");
   if std::path::Path::new("同时完成重试启动").exists() {
    assert!(line.contains("\"model_providers.fixture.request_max_retries\":3"));
    let (_, 模型参数) = line.split_once("\"model\":\"重试夹具-").unwrap();
    let (标记, _) = 模型参数.split_once('"').unwrap();
    同批新会话.push((request_id(&line).to_owned(), 标记.to_owned()));
    if 同批新会话.len() == 32 {
     writeln!(std::fs::OpenOptions::new().append(true).open(&路径).unwrap(), "request_max_retries = 0").unwrap();
     for (编号, 标记) in 同批新会话.drain(..) {
      let 会话 = format!("同批失效-{标记}");
      assert!(同批失效会话.insert(会话.clone()));
      writeln!(out, "{{\"id\":{编号},\"result\":{{\"thread\":{{\"id\":\"{会话}\"}}}}}}").unwrap();
     }
    }
    out.flush().unwrap();
    continue;
   }
   if line.contains("\"model_providers.fixture.request_max_retries\":0") {
    writeln!(out, "{{\"id\":{},\"result\":{{\"thread\":{{\"id\":\"显式零值会话\"}}}}}}", request_id(&line)).unwrap();
    if std::path::Path::new("暂存重试启动").exists() {
     writeln!(out, "{{\"id\":\"健康会话审批\",\"method\":\"item/commandExecution/requestApproval\",\"params\":{{\"threadId\":\"健康会话\",\"turnId\":\"健康轮次\"}}}}").unwrap();
    }
    out.flush().unwrap();
    continue;
   }
   if std::path::Path::new("暂存重试启动").exists() && 暂存启动数量 < 31 {
    assert!(line.contains("\"model_providers.fixture.request_max_retries\":3"));
    暂存启动数量 += 1;
    writeln!(out, "{{\"method\":\"fixture/retry-start-held\"}}").unwrap();
    out.flush().unwrap();
    continue;
   }
   let 首次 = !std::fs::read_to_string(&路径).unwrap().contains("request_max_retries = 0");
   if 首次 {
    assert!(line.contains("\"model_providers.fixture.request_max_retries\":3"));
    writeln!(std::fs::OpenOptions::new().append(true).open(&路径).unwrap(), "request_max_retries = 0").unwrap();
   } else {
    assert!(!line.contains("model_providers.fixture.request_max_retries"));
   }
   let 会话 = if 首次 { "provisional-thread" } else { "fresh-thread" };
   writeln!(out, "{{\"id\":{},\"result\":{{\"thread\":{{\"id\":\"{会话}\"}}}}}}", request_id(&line)).unwrap();
   if 首次 { writeln!(out, "{{\"method\":\"thread/started\",\"params\":{{\"thread\":{{\"id\":\"{会话}\"}}}}}}").unwrap(); }
  } else if line.contains("thread/unsubscribe") && (line.contains("provisional-thread") || line.contains("同批失效-")) {
   if std::path::Path::new("同时完成重试启动").exists() {
    let (_, 参数) = line.split_once("\"threadId\":\"").unwrap();
    let (会话, _) = 参数.split_once('"').unwrap();
    assert!(同批失效会话.remove(会话), "重复或无效的退订目标：{}", 会话);
    同批待退订.push(request_id(&line).to_owned());
   } else {
    待取消订阅 = Some(request_id(&line).to_owned());
   }
   writeln!(out, "{{\"method\":\"fixture/retry-unsubscribe-pending\"}}").unwrap();
  } else if line.contains("turn/start") && line.contains("provisional-thread") {
   std::fs::write("不应派发过期轮次", "").unwrap();
  } else if line.contains("test/stderr") {
   eprintln!("fixture stderr");
   writeln!(out, "{{\"id\":{},\"result\":\"stderr-written\"}}", request_id(&line)).unwrap();
  } else if line.contains("test/environment") {
   let home = std::env::var("CODEX_HOME").unwrap_or_default();
   let args: Vec<_> = std::env::args().collect();
   let hook = args.iter().any(|arg| arg.contains("test-hook-command"));
   writeln!(out, "{{\"method\":\"test/environment\",\"params\":{{\"inherited\":{},\"explicit\":{},\"hook\":{}}}}}", home == "inherited-home", std::path::Path::new(&home).ends_with("explicit-home"), hook).unwrap();
  } else if line.contains("test/flood") {
   let payload = "x".repeat(4096);
   for n in 0..2048 { writeln!(out, "{{\"method\":\"test/flood\",\"params\":{{\"n\":{n},\"payload\":\"{payload}\"}}}}").unwrap(); }
  } else if line.contains("goal-approval") && line.contains("start-turn-control") {
   writeln!(out, "{{\"method\":\"turn/started\",\"params\":{{\"threadId\":\"t\",\"turn\":{{\"id\":\"control-turn\",\"status\":\"inProgress\"}}}}}}").unwrap();
  } else if line.contains("goal-approval") && line.contains("short-diagnostic") {
   for turn in ["short-one", "short-two", "short-three"] {
    writeln!(out, "{{\"method\":\"turn/started\",\"params\":{{\"threadId\":\"t\",\"turn\":{{\"id\":\"{turn}\"}}}}}}").unwrap();
    if turn == "short-three" {
     writeln!(out, "{{\"method\":\"error\",\"params\":{{\"threadId\":\"t\",\"turnId\":\"{turn}\",\"willRetry\":true,\"error\":{{\"message\":\"private-error\",\"codexErrorInfo\":{{\"responseStreamDisconnected\":{{}}}}}}}}}}").unwrap();
     writeln!(out, "{{\"method\":\"error\",\"params\":{{\"threadId\":\"t\",\"turnId\":\"{turn}\",\"willRetry\":true,\"error\":{{\"message\":\"private-error\",\"codexErrorInfo\":{{\"responseStreamConnectionFailed\":{{\"httpStatusCode\":503}}}}}}}}}}").unwrap();
    }
    writeln!(out, "{{\"method\":\"turn/completed\",\"params\":{{\"threadId\":\"t\",\"turn\":{{\"id\":\"{turn}\",\"status\":\"completed\"}}}}}}").unwrap();
   }
  } else if line.contains("turn/steer") || line.contains("turn/interrupt") {
   let id = request_id(&line).to_owned();
   if line.contains("timeout-marker") {
    writeln!(out, "{{\"method\":\"thread/goal/cleared\",\"params\":{{\"threadId\":\"t\"}}}}").unwrap();
   } else {
    pending_turn = Some(id);
    writeln!(out, "{{\"method\":\"test/turn-before-response\",\"params\":{{\"threadId\":\"t\"}}}}").unwrap();
    writeln!(out, "{{\"id\":\"turn-approval\",\"method\":\"item/commandExecution/requestApproval\",\"params\":{{\"threadId\":\"t\"}}}}").unwrap();
   }
  } else if line.contains("turn-approval") && line.contains("accept") {
   let id = pending_turn.take().unwrap();
   writeln!(out, "{{\"id\":{id},\"result\":{{\"accepted\":true}}}}").unwrap();
   writeln!(out, "{{\"method\":\"test/turn-after-response\",\"params\":{{\"threadId\":\"t\"}}}}").unwrap();
   if line.contains("accept-terminal") {
    writeln!(out, "{{\"method\":\"thread/goal/cleared\",\"params\":{{\"threadId\":\"t\"}}}}").unwrap();
   }
  } else if line.contains("goal-approval") && line.contains("retry-errors") {
   for turn in ["old", "current"] {
    writeln!(out, "{{\"method\":\"turn/started\",\"params\":{{\"threadId\":\"t\",\"turn\":{{\"id\":\"{turn}\",\"status\":\"inProgress\"}}}}}}").unwrap();
   }
   for (thread, turn, marker) in [("other", "current", "other-thread"), ("t", "old", "old-turn"), ("t", "current", "accepted")] {
    writeln!(out, "{{\"method\":\"error\",\"params\":{{\"threadId\":\"{thread}\",\"turnId\":\"{turn}\",\"willRetry\":true,\"error\":{{\"message\":\"{marker}\",\"codexErrorInfo\":{{\"kind\":\"network\"}}}},\"extra\":{{\"attempt\":2}}}}}}").unwrap();
   }
   writeln!(out, "{{\"method\":\"thread/goal/cleared\",\"params\":{{\"threadId\":\"t\"}}}}").unwrap();
  } else if line.contains("goal-approval") && line.contains("scenario") {
   writeln!(out, "{{\"method\":\"turn/started\",\"params\":{{\"threadId\":\"t\",\"turn\":{{\"id\":\"scenario-turn\",\"status\":\"inProgress\"}}}}}}").unwrap();
   if line.contains("cleared") {
    writeln!(out, "{{\"method\":\"thread/goal/cleared\",\"params\":{{\"threadId\":\"t\"}}}}").unwrap();
   } else if line.contains("upstream-error") {
    writeln!(out, "{{\"method\":\"error\",\"params\":{{\"threadId\":\"t\",\"turnId\":\"scenario-turn\",\"willRetry\":false,\"error\":{{\"message\":\"boom\"}}}}}}").unwrap();
   } else {
    let status = if line.contains("blocked") { "blocked" } else { "paused" };
    let turn_status = if line.contains("completed") { "completed" } else if line.contains("interrupted") { "interrupted" } else { "failed" };
    writeln!(out, "{{\"method\":\"thread/goal/updated\",\"params\":{{\"threadId\":\"t\",\"turnId\":\"scenario-turn\",\"goal\":{{\"threadId\":\"t\",\"status\":\"{status}\"}}}}}}").unwrap();
    writeln!(out, "{{\"method\":\"turn/completed\",\"params\":{{\"threadId\":\"t\",\"turn\":{{\"id\":\"scenario-turn\",\"status\":\"{turn_status}\",\"items\":[]}}}}}}").unwrap();
   }
  } else if line.contains("thread/goal/get") && line.contains("resume-target") {
   resume_gets += 1;
   let id = request_id(&line);
   if resume_gets == 1 {
    pending_recovery = Some(id.to_owned());
    writeln!(out, "{{\"method\":\"turn/started\",\"params\":{{\"threadId\":\"resume-target\",\"turn\":{{\"id\":\"recovery-turn\",\"status\":\"inProgress\"}}}}}}").unwrap();
    writeln!(out, "{{\"id\":\"resume-approval\",\"method\":\"item/commandExecution/requestApproval\",\"params\":{{\"threadId\":\"resume-target\"}}}}").unwrap();
   } else {
    writeln!(out, "{{\"id\":{id},\"result\":{{\"goal\":{{\"threadId\":\"resume-target\",\"status\":\"{resume_status}\",\"updatedAt\":42}}}}}}").unwrap();
   }
  } else if line.contains("resume-approval") && line.contains("accept") {
   let id = pending_recovery.take().unwrap();
   writeln!(out, "{{\"id\":{id},\"result\":{{\"goal\":{{\"threadId\":\"resume-target\",\"status\":\"active\",\"updatedAt\":42}}}}}}").unwrap();
  } else if line.contains("thread/goal/set") && line.contains("resume-target") {
   if !line.contains("\"origin\":\"automatic\"") { std::process::exit(11); }
   resume_status = if line.contains("\"status\":\"paused\"") { "paused" } else { "active" };
   writeln!(out, "{{\"id\":{},\"result\":{{\"goal\":{{\"threadId\":\"resume-target\",\"status\":\"{resume_status}\",\"updatedAt\":42}}}}}}", request_id(&line)).unwrap();
   if resume_status == "active" { writeln!(out, "{{\"method\":\"fixture/resumed\"}}").unwrap(); }
  } else if line.contains("thread/resume") && line.contains("resume-target") {
   writeln!(out, "{{\"id\":{},\"result\":{{\"thread\":{{\"id\":\"resume-target\"}},\"model\":\"m\",\"modelProvider\":\"p\",\"reasoningEffort\":\"high\"}}}}", request_id(&line)).unwrap();
  } else if line.contains("thread/settings/update") && line.contains("resume-target") {
     writeln!(out, "{{\"id\":{},\"result\":{{}}}}", request_id(&line)).unwrap();
  } else if line.contains("test/resume-short") {
   for turn in ["resume-short-one", "resume-short-two", "resume-short-three"] {
    writeln!(out, "{{\"method\":\"turn/started\",\"params\":{{\"threadId\":\"resume-target\",\"turn\":{{\"id\":\"{turn}\"}}}}}}").unwrap();
    writeln!(out, "{{\"method\":\"turn/completed\",\"params\":{{\"threadId\":\"resume-target\",\"turn\":{{\"id\":\"{turn}\",\"status\":\"completed\"}}}}}}").unwrap();
   }
   writeln!(out, "{{\"id\":{},\"result\":{{}}}}", request_id(&line)).unwrap();
  } else if line.contains("test/resume-finish") {
   writeln!(out, "{{\"id\":{},\"result\":{{}}}}", request_id(&line)).unwrap();
   writeln!(out, "{{\"method\":\"thread/goal/cleared\",\"params\":{{\"threadId\":\"resume-target\"}}}}").unwrap();
  } else if line.contains("thread/resume") && line.contains("pause-delayed") {
   pending_pause_prepare = Some(request_id(&line).to_owned());
   writeln!(out, "{{\"id\":\"pause-delayed-approval\",\"method\":\"item/commandExecution/requestApproval\",\"params\":{{\"threadId\":\"pause-delayed\"}}}}").unwrap();
  } else if line.contains("pause-delayed-approval") && line.contains("accept") {
   let id = pending_pause_prepare.take().unwrap();
   writeln!(out, "{{\"id\":{id},\"result\":{{\"thread\":{{\"id\":\"pause-delayed\"}},\"model\":\"m\",\"modelProvider\":\"p\"}}}}").unwrap();
  } else if line.contains("thread/goal/get") && line.contains("pause-delayed") {
   let id = request_id(&line).to_owned();
   if !delayed_goal_released {
    pending_delayed_goal = Some(id);
    writeln!(out, "{{\"id\":\"pause-release\",\"method\":\"item/commandExecution/requestApproval\",\"params\":{{\"threadId\":\"pause-delayed\"}}}}").unwrap();
   } else {
    writeln!(out, "{{\"id\":{id},\"result\":{{\"goal\":{{\"threadId\":\"pause-delayed\",\"status\":\"active\"}}}}}}").unwrap();
   }
  } else if line.contains("pause-release") && line.contains("accept") {
   delayed_goal_released = true;
   let id = pending_delayed_goal.take().unwrap();
   writeln!(out, "{{\"id\":{id},\"result\":{{\"goal\":{{\"threadId\":\"pause-delayed\",\"status\":\"active\"}}}}}}").unwrap();
  } else if line.contains("pause-release") && line.contains("decline") {
   let id = pending_delayed_goal.take().unwrap();
   writeln!(out, "{{\"id\":{id},\"result\":{{\"goal\":{{\"threadId\":\"pause-delayed\",\"status\":\"complete\"}}}}}}").unwrap();
  } else if line.contains("thread/goal/set") && line.contains("pause-delayed") {
   writeln!(out, "{{\"id\":{},\"result\":{{\"goal\":{{\"threadId\":\"pause-delayed\",\"status\":\"paused\"}}}}}}", request_id(&line)).unwrap();
  } else if line.contains("thread/resume") && line.contains("pause-prep") {
   pending_pause_prepare = Some(request_id(&line).to_owned());
   writeln!(out, "{{\"id\":\"pause-prep-approval\",\"method\":\"item/commandExecution/requestApproval\",\"params\":{{\"threadId\":\"pause-prep\"}}}}").unwrap();
  } else if line.contains("pause-prep-approval") && line.contains("accept") {
   let id = pending_pause_prepare.take().unwrap();
   writeln!(out, "{{\"id\":{id},\"result\":{{\"thread\":{{\"id\":\"pause-prep\"}},\"model\":\"m\",\"modelProvider\":\"p\"}}}}").unwrap();
  } else if line.contains("thread/goal/get") && line.contains("pause-prep") {
   writeln!(out, "{{\"id\":{},\"result\":{{\"goal\":{{\"threadId\":\"pause-prep\",\"status\":\"{pause_prepare_status}\",\"objective\":\"{pause_prepare_objective}\",\"tokensUsed\":0,\"timeUsedSeconds\":0,\"createdAt\":1,\"updatedAt\":1}}}}}}", request_id(&line)).unwrap();
  } else if line.contains("thread/goal/set") && line.contains("pause-prep") {
   if line.contains("\"objective\":\"new objective\"") {
    if line.contains("\"status\"") || !line.contains("\"origin\":\"user\"") { std::process::exit(13); }
    pause_prepare_objective = "new objective";
    writeln!(out, "{{\"method\":\"fixture/before-objective-response\"}}").unwrap();
    writeln!(out, "{{\"id\":{},\"result\":{{\"goal\":{{\"threadId\":\"pause-prep\",\"status\":\"active\",\"objective\":\"new objective\",\"tokensUsed\":0,\"timeUsedSeconds\":0,\"createdAt\":2,\"updatedAt\":2}}}}}}", request_id(&line)).unwrap();
    continue;
   }
   if !line.contains("\"status\":\"paused\"") || !line.contains("\"origin\":\"user\"") { std::process::exit(12); }
   pause_prepare_status = "paused";
   writeln!(out, "{{\"id\":{},\"result\":{{\"goal\":{{\"threadId\":\"pause-prep\",\"status\":\"paused\"}}}}}}", request_id(&line)).unwrap();
  } else if line.contains("thread/resume") && line.contains("lease-thread") {
   writeln!(out, "{{\"method\":\"test/recovery-pending\"}}").unwrap();
  } else if line.contains("thread/resume") && line.contains("\"threadId\":\"t\"") {
   t_loaded = true;
   writeln!(out, "{{\"id\":{},\"result\":{{\"thread\":{{\"id\":\"t\",\"status\":{{\"type\":\"idle\"}}}},\"model\":\"m\",\"modelProvider\":\"p\"}}}}", request_id(&line)).unwrap();
  } else if line.contains("thread/resume") && ["s", "missing-thread", "rejected-thread"].iter().any(|t| line.contains(&format!("\"threadId\":\"{t}\""))) {
   let thread = ["s", "missing-thread", "rejected-thread"].iter().find(|t| line.contains(&format!("\"threadId\":\"{t}\""))).unwrap();
   writeln!(out, "{{\"id\":{},\"result\":{{\"thread\":{{\"id\":\"{thread}\",\"status\":{{\"type\":\"idle\"}}}},\"model\":\"m\",\"modelProvider\":\"p\"}}}}", request_id(&line)).unwrap();
  } else if line.contains("thread/settings/update") {
   writeln!(out, "{{\"id\":{},\"result\":{{}}}}", request_id(&line)).unwrap();
  } else if line.contains("thread/goal/clear") {
   writeln!(out, "{{\"method\":\"thread/goal/cleared\",\"params\":{{\"threadId\":\"t\"}}}}").unwrap();
    writeln!(out, "{{\"id\":{},\"result\":{{\"cleared\":true}}}}", request_id(&line)).unwrap();
  } else if line.contains("thread/goal/get") {
   let id = request_id(&line);
   if line.contains("recover-thread") {
    pending_recovery = Some(id.to_owned());
    writeln!(out, "{{\"method\":\"turn/started\",\"params\":{{\"threadId\":\"recover-thread\",\"turn\":{{\"id\":\"recovery-turn\",\"status\":\"inProgress\"}}}}}}").unwrap();
    writeln!(out, "{{\"id\":\"recover-approval\",\"method\":\"item/commandExecution/requestApproval\",\"params\":{{\"threadId\":\"recover-thread\"}}}}").unwrap();
   } else if line.contains("lease-thread") {
    pending_recovery = Some(id.to_owned());
    writeln!(out, "{{\"method\":\"test/recovery-pending\"}}").unwrap();
   } else if line.contains("健康目标会话") {
    writeln!(out, "{{\"id\":{id},\"result\":{{\"goal\":{{\"threadId\":\"健康目标会话\",\"status\":\"paused\"}}}}}}").unwrap();
   } else if line.contains("missing-thread") {
    writeln!(out, "{{\"id\":{id},\"result\":{{\"goal\":null}}}}").unwrap();
   } else if line.contains("rejected-thread") {
    writeln!(out, "{{\"id\":{id},\"error\":{{\"code\":-32000,\"message\":\"test-secret-token\"}}}}").unwrap();
   } else if let Some((线程, &(状态, 目标))) = ["t", "s"].iter().copied()
       .find(|线程| line.contains(&format!("\"threadId\":\"{线程}\"")))
       .and_then(|线程| 新目标.get(线程).map(|目标| (线程, 目标))) {
    writeln!(out, "{{\"id\":{id},\"result\":{{\"goal\":{{\"threadId\":\"{线程}\",\"status\":\"{状态}\",\"objective\":\"{目标}\",\"tokensUsed\":0,\"timeUsedSeconds\":0,\"createdAt\":1,\"updatedAt\":1}}}}}}").unwrap();
   } else if line.contains("\"threadId\":\"s\"") || (!t_loaded && line.contains("\"threadId\":\"t\"")) {
    writeln!(out, "{{\"id\":{id},\"result\":{{\"goal\":null}}}}").unwrap();
   } else {
    writeln!(out, "{{\"id\":{id},\"result\":{{\"goal\":{{\"threadId\":\"t\",\"status\":\"active\"}}}}}}").unwrap();
    writeln!(out, "{{\"id\":\"goal-approval\",\"method\":\"item/commandExecution/requestApproval\",\"params\":{{\"threadId\":\"t\"}}}}").unwrap();
   }
  } else if line.contains("thread/goal/set") {
   if line.contains("recover-thread") {
    let status = if line.contains("paused") { "paused" } else { "active" };
    writeln!(out, "{{\"id\":{},\"result\":{{\"goal\":{{\"threadId\":\"recover-thread\",\"status\":\"{status}\"}}}}}}", request_id(&line)).unwrap();
   } else if line.contains("instant terminal") || line.contains("instant complete") {
    let (状态, 目标) = if line.contains("instant complete") { ("complete", "instant complete") } else { ("blocked", "instant terminal") };
    新目标.insert("t", (状态, 目标));
    writeln!(out, "{{\"id\":{},\"result\":{{\"goal\":{{\"threadId\":\"t\",\"status\":\"{状态}\",\"objective\":\"{目标}\",\"tokensUsed\":0,\"timeUsedSeconds\":0,\"createdAt\":1,\"updatedAt\":1}}}}}}", request_id(&line)).unwrap();
   } else {
    if !line.contains("my objective") || !line.contains("\"status\":\"active\"") || !line.contains("\"origin\":\"user\"") { std::process::exit(8); }
    新目标.insert("s", ("blocked", "my objective"));
    writeln!(out, "{{\"id\":{},\"result\":{{\"goal\":{{\"threadId\":\"s\",\"status\":\"blocked\",\"objective\":\"my objective\"}}}}}}", request_id(&line)).unwrap();
   }
  } else if line.contains("recover-approval") && line.contains("accept") {
   let id = pending_recovery.take().unwrap();
   writeln!(out, "{{\"id\":{id},\"result\":{{\"goal\":{{\"threadId\":\"recover-thread\",\"status\":\"paused\"}}}}}}").unwrap();
  } else if line.contains("test/release-recovery") {
   let id = pending_recovery.take().unwrap();
   writeln!(out, "{{\"id\":{id},\"result\":{{\"goal\":{{\"threadId\":\"lease-thread\",\"status\":\"paused\"}}}}}}").unwrap();
   writeln!(out, "{{\"method\":\"test/recovery-released\"}}").unwrap();
  } else if line.contains("goal-approval") && line.contains("accept") {
   writeln!(out, "{{\"method\":\"turn/started\",\"params\":{{\"threadId\":\"t\",\"turn\":{{\"id\":\"goal-turn\",\"status\":\"inProgress\"}}}}}}").unwrap();
   writeln!(out, "{{\"method\":\"thread/goal/updated\",\"params\":{{\"threadId\":\"t\",\"turnId\":\"goal-turn\",\"goal\":{{\"threadId\":\"t\",\"status\":\"complete\"}}}}}}").unwrap();
   writeln!(out, "{{\"method\":\"turn/completed\",\"params\":{{\"threadId\":\"t\",\"turn\":{{\"id\":\"goal-turn\",\"status\":\"completed\",\"items\":[]}}}}}}").unwrap();
  } else if line.contains("test/second") {
   writeln!(out, "{{\"id\":{},\"error\":{{\"code\":-32000,\"message\":\"original\",\"data\":{{\"x\":1}}}}}}", request_id(&line)).unwrap();
   writeln!(out, "{{\"id\":\"approval-7\",\"method\":\"item/commandExecution/requestApproval\",\"params\":{{\"threadId\":\"t\",\"turnId\":\"u\"}}}}").unwrap();
  } else if line.contains("健康会话审批") && line.contains("accept") {
   writeln!(out, "{{\"method\":\"fixture/healthy-approval-received\"}}").unwrap();
  } else if line.contains("approval-7") && line.contains("accept") {
   writeln!(out, "{{\"method\":\"test/approval-received\"}}").unwrap();
  } else if line.contains("test/exit") {
   writeln!(out, "{{\"id\":{},\"result\":\"before-exit\"}}", request_id(&line)).unwrap();
   out.flush().unwrap();
   std::process::exit(7);
  }
  out.flush().unwrap();
 }
}
"##;

struct 桥接 {
    child: Child,
    input: ChildStdin,
    lines: mpsc::Receiver<Value>,
}
impl Drop for 桥接 {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl 桥接 {
    fn send(&mut self, v: Value) {
        writeln!(self.input, "{v}").unwrap();
        self.input.flush().unwrap();
    }
    fn next(&self) -> Value {
        self.lines
            .recv_timeout(Duration::from_secs(15))
            .expect("bridge output timed out")
    }
}

fn 关闭并等待(桥: &mut 桥接) {
    桥.send(json!({"type":"close"}));
    let 截止 = Instant::now() + Duration::from_secs(10);
    loop {
        match 桥.child.try_wait().expect("failed to poll bridge") {
            Some(状态) => {
                assert!(状态.success(), "bridge exited unsuccessfully: {状态}");
                return;
            }
            None if Instant::now() >= 截止 => {
                let _ = 桥.child.kill();
                let _ = 桥.child.wait();
                panic!("bridge did not exit before the shutdown deadline");
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn 启动() -> (桥接, std::path::PathBuf) {
    启动配置(false, Duration::ZERO, true)
}

fn 启动重试夹具() -> (桥接, std::path::PathBuf) {
    let (mut 桥, 根) = 启动();
    std::fs::write(根.join("重试配置竞态"), b"").unwrap();
    std::fs::write(根.join("config.toml"), b"[model_providers.fixture]\n").unwrap();
    std::fs::write(
        根.join("twinny-retry-defaults.json"),
        br#"{"requestMaxRetries":3}"#,
    )
    .unwrap();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    (桥, 根)
}

fn 启动重试配置冲突() -> (桥接, std::path::PathBuf) {
    let (mut 桥, 根) = 启动重试夹具();
    桥.send(json!({"type":"sendCancelable","ticket":1,"message":{"id":2,"method":"thread/start","params":{}}}));
    assert_eq!(
        桥.next()["message"]["method"],
        "fixture/retry-unsubscribe-pending"
    );
    (桥, 根)
}

#[test]
fn 新会话拒绝过期重试覆盖并允许重新创建() {
    let (mut 桥, 根) = 启动重试配置冲突();
    桥.send(json!({"type":"goal/read","requestId":"other-goal","threadId":"missing-thread","requestTimeoutMs":10000}));
    let 读取 = 桥.next();
    assert_eq!(读取["requestId"], "other-goal");
    assert!(读取.get("result").is_some(), "{读取}");
    桥.send(json!({"type":"send","message":{"id":5,"method":"test/readonly-ping","params":{"threadId":"healthy-thread"}}}));
    let 健康会话 = 桥.next();
    assert_eq!(健康会话["message"]["id"], 5);
    assert_eq!(健康会话["message"]["result"], "pong");
    桥.send(json!({"type":"send","message":{"id":6,"method":"test/retry-finish-unsubscribe","params":{"threadId":"healthy-thread"}}}));
    let mut 响应 = [桥.next(), 桥.next()];
    响应.sort_by_key(|帧| 帧["message"]["id"].as_u64());
    let [拒绝, 放行] = 响应;
    assert_eq!(拒绝["message"]["id"], 2);
    assert_eq!(放行["message"]["id"], 6);
    assert_eq!(拒绝["ticket"], 1);
    assert_eq!(
        拒绝["message"]["error"]["data"]["code"],
        "CODEX_RETRY_SETTINGS_CHANGED"
    );
    assert_eq!(
        拒绝["message"]["error"]["data"]["threadId"],
        "provisional-thread"
    );
    assert_eq!(拒绝["message"]["error"]["data"]["cleanupConfirmed"], true);

    桥.send(json!({"type":"send","message":{"id":3,"method":"turn/start","params":{"threadId":"provisional-thread"}}}));
    assert_eq!(
        桥.next()["message"]["error"]["data"]["code"],
        "CODEX_RETRY_SETTINGS_CHANGED"
    );
    assert!(!根.join("不应派发过期轮次").exists());
    桥.send(json!({"type":"send","message":{"id":4,"method":"thread/start","params":{}}}));
    assert_eq!(
        桥.next()["message"]["result"]["thread"]["id"],
        "fresh-thread"
    );
    关闭并等待(&mut 桥);
    drop(桥);
    std::fs::remove_dir_all(根).unwrap();
}

#[test]
fn 重试冲突请求取消后可用新票据复用编号() {
    let (mut 桥, 根) = 启动重试配置冲突();
    桥.send(json!({"type":"cancelRequest","ticket":1}));
    桥.send(json!({"type":"sendCancelable","ticket":2,"message":{"id":2,"method":"test/readonly-ping","params":{"threadId":"healthy-thread"}}}));
    let 新响应 = 桥.next();
    assert_eq!(新响应["ticket"], 2);
    assert_eq!(新响应["message"]["id"], 2);
    assert_eq!(新响应["message"]["result"], "pong");
    桥.send(json!({"type":"send","message":{"id":6,"method":"test/retry-finish-unsubscribe","params":{"threadId":"healthy-thread"}}}));
    assert_eq!(桥.next()["message"]["id"], 6);
    桥.send(json!({"type":"send","message":{"id":7,"method":"turn/start","params":{"threadId":"provisional-thread"}}}));
    let 失效会话 = 桥.next();
    assert_eq!(失效会话["message"]["id"], 7);
    assert_eq!(
        失效会话["message"]["error"]["data"]["code"],
        "CODEX_RETRY_SETTINGS_CHANGED"
    );
    assert!(!根.join("不应派发过期轮次").exists());
    关闭并等待(&mut 桥);
    drop(桥);
    std::fs::remove_dir_all(根).unwrap();
}

#[test]
fn 重试清理满额时允许健康会话答复审批() {
    let (mut 桥, 根) = 启动重试夹具();
    std::fs::write(根.join("暂存重试启动"), b"").unwrap();
    // 前 31 条请求保留启动预留，最后一条才进入真实退订。
    // 慢速环境中积累预留的耗时不占用退订时限。
    for 请求编号 in 2..=32 {
        桥.send(
            json!({"type":"send","message":{"id":请求编号,"method":"thread/start","params":{}}}),
        );
        let 挂起 = 桥.next();
        assert_eq!(挂起["message"]["method"], "fixture/retry-start-held");
    }
    桥.send(json!({"type":"send","message":{"id":33,"method":"thread/start","params":{}}}));
    assert_eq!(
        桥.next()["message"]["method"],
        "fixture/retry-unsubscribe-pending"
    );
    std::fs::write(根.join("暂停重试配置读取"), b"").unwrap();
    桥.send(json!({"type":"sendCancelable","ticket":2,"message":{"id":34,"method":"thread/start","params":{}}}));
    let 拒绝 = 桥.next();
    assert_eq!(拒绝["ticket"], 2);
    assert_eq!(拒绝["message"]["id"], 34);
    assert_eq!(
        拒绝["message"]["error"]["data"]["code"],
        "CODEX_RETRY_SETTINGS_UNAVAILABLE"
    );

    桥.send(json!({"type":"sendCancelable","ticket":3,"message":{"id":35,"method":"thread/start","params":{
        "modelProvider":"fixture","config":{"model_providers.fixture.request_max_retries":0}
    }}}));
    let 明确覆盖 = 桥.next();
    assert_eq!(明确覆盖["ticket"], 3);
    assert_eq!(
        明确覆盖["message"]["result"]["thread"]["id"],
        "显式零值会话"
    );

    let 审批 = 桥.next();
    assert_eq!(审批["message"]["id"], "健康会话审批", "{审批}");
    桥.send(json!({"type":"send","message":{"id":"健康会话审批","result":{"decision":"accept"}}}));
    assert_eq!(
        桥.next()["message"]["method"],
        "fixture/healthy-approval-received"
    );
    关闭并等待(&mut 桥);
    drop(桥);
    std::fs::remove_dir_all(根).unwrap();
}

#[test]
fn 实际重试退订占满容量时允许读取健康会话目标() {
    let (mut 桥, 根) = 启动重试夹具();
    std::fs::write(根.join("同时完成重试启动"), b"").unwrap();
    for 编号 in 2..=33 {
        桥.send(json!({"type":"send","message":{"id":编号,"method":"thread/start","params":{"model":format!("重试夹具-{编号}")}}}));
    }
    // 等到所有启动响应都已结算，并且每个失效会话都已进入真实退订。
    for _ in 0..32 {
        let 帧 = 桥.next();
        assert_eq!(
            帧["message"]["method"], "fixture/retry-unsubscribe-pending",
            "{帧}"
        );
    }
    桥.send(json!({"type":"send","message":{"id":34,"method":"thread/start","params":{}}}));
    let 拒绝 = 桥.next();
    assert_eq!(拒绝["message"]["id"], 34);
    assert_eq!(
        拒绝["message"]["error"]["data"]["code"],
        "CODEX_RETRY_SETTINGS_UNAVAILABLE"
    );

    桥.send(json!({"type":"goal/read","requestId":"读健康目标","threadId":"健康目标会话","requestTimeoutMs":5000}));
    let 读取 = 桥.next();
    assert_eq!(读取["requestId"], "读健康目标", "{读取}");
    assert_eq!(读取["result"]["goal"]["threadId"], "健康目标会话", "{读取}");
    assert_eq!(读取["result"]["goal"]["status"], "paused", "{读取}");

    桥.send(json!({"type":"send","message":{"id":35,"method":"test/retry-finish-unsubscribe","params":{"threadId":"missing-thread"}}}));
    let mut 待响应: std::collections::BTreeSet<_> = (2..=35).filter(|编号| *编号 != 34).collect();
    for _ in 0..33 {
        let 帧 = 桥.next();
        let 编号 = 帧["message"]["id"].as_u64().expect("缺少响应编号");
        assert!(待响应.remove(&编号), "重复或意外响应：{帧}");
        if 编号 == 35 {
            assert_eq!(帧["message"]["result"], json!({}), "{帧}");
        } else {
            assert_eq!(
                帧["message"]["error"]["data"]["code"], "CODEX_RETRY_SETTINGS_CHANGED",
                "{帧}"
            );
            assert_eq!(帧["message"]["error"]["data"]["cleanupConfirmed"], true);
            assert_eq!(
                帧["message"]["error"]["data"]["threadId"],
                format!("同批失效-{编号}"),
                "{帧}"
            );
        }
    }
    assert!(待响应.is_empty(), "缺少响应：{待响应:?}");
    关闭并等待(&mut 桥);
    drop(桥);
    std::fs::remove_dir_all(根).unwrap();
}

#[test]
fn 转发退出事件前交付尚未确认清理的重试冲突() {
    let (mut 桥, 根) = 启动重试配置冲突();
    桥.send(json!({"type":"send","message":{"id":5,"method":"test/retry-upstream-exit","params":{"threadId":"healthy-thread"}}}));
    let 冲突 = 桥.next();
    assert_eq!(冲突["ticket"], 1);
    assert_eq!(冲突["message"]["id"], 2);
    assert_eq!(
        冲突["message"]["error"]["data"]["code"],
        "CODEX_RETRY_SETTINGS_CHANGED"
    );
    assert_eq!(冲突["message"]["error"]["data"]["cleanupConfirmed"], false);
    assert_eq!(桥.next()["type"], "exit");
    drop(桥);
    std::fs::remove_dir_all(根).unwrap();
}

#[test]
fn 旧目标入口拒绝请求且不写入上游() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    for 命令 in ["goal/start", "goal/prepare"] {
        桥.send(json!({"type":命令,"operationId":命令,"threadId":"legacy-only-probe","action":{"type":"set","objective":"test"},"requestTimeoutMs":10000,"completionTimeoutMs":0}));
        let 拒绝 = 桥.next();
        assert_eq!(拒绝["type"], "goal/rejected", "{拒绝}");
        assert_eq!(拒绝["operationId"], 命令);
    }
    桥.send(json!({"type":"send","message":{"id":2,"method":"test/readonly-ping"}}));
    assert_eq!(桥.next()["message"]["result"], "pong");
    assert!(!dir.join("unexpected-goal-request.log").exists());
    桥.send(json!({"type":"close"}));
    assert!(桥.child.wait().unwrap().success());
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 关停_kody队列继续处理其他桥接请求() {
    let (mut 桥, 目录) = 启动();
    桥.send(json!({"type":"command/drain","requestId":"drain"}));
    assert_eq!(
        桥.next(),
        json!({"type":"command/drainResponse","requestId":"drain","drained":true})
    );
    let 截止 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 10_000;
    桥.send(json!({
        "type":"command/execute","requestId":"held","input":"/kody help",
        "cwd":目录,"actorProfile":"host","deadlineEpochMs":截止,"conversationKey":"p2p"
    }));
    let 结果 = 桥.next();
    assert_eq!(结果["requestId"], "held");
    assert_eq!(结果["error"]["code"], "COMMAND_UNAVAILABLE");
    assert_eq!(结果["error"]["outcomeUnknown"], false);
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    关闭并等待(&mut 桥);
    drop(桥);
    std::fs::remove_dir_all(目录).unwrap();
}

#[test]
fn 桥接统一解析kody命令且无效目标返回稳定错误() {
    let (mut 桥, dir) = 启动();
    let 不存在的工作树 = dir.join("不存在的工作树");
    桥.send(json!({
        "type":"command/parse",
        "requestId":"parse",
        "input":"/kody status --repo OrekiDawson/Twinny --pr 63"
    }));
    let 解析 = 桥.next();
    assert_eq!(解析["type"], "command/parseResponse", "{解析}");
    assert_eq!(解析["requestId"], "parse", "{解析}");
    assert_eq!(解析["result"]["command"]["namespace"], "kody", "{解析}");
    assert_eq!(
        解析["result"]["command"]["command"]["action"], "status",
        "{解析}"
    );
    assert_eq!(
        解析["result"]["command"]["command"]["target"]["repository"], "OrekiDawson/Twinny",
        "{解析}"
    );
    assert_eq!(
        解析["result"]["command"]["command"]["target"]["pullRequest"], 63,
        "{解析}"
    );

    桥.send(json!({
        "type":"command/parse",
        "requestId":"invalid",
        "input":"/kody status --repo ../Twinny"
    }));
    let 错误 = 桥.next();
    assert_eq!(错误["type"], "command/parseResponse", "{错误}");
    assert_eq!(错误["error"]["code"], "COMMAND_INVALID_ARGUMENT", "{错误}");
    let 截止毫秒 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 119_000;
    桥.send(json!({
        "type":"command/execute",
        "requestId":"execute",
        "input":"/kody help",
        "cwd":dir,
        "actorProfile":"host",
        "deadlineEpochMs":截止毫秒,
    }));
    let 执行 = 桥.next();
    assert_eq!(执行["type"], "command/executeResponse", "{执行}");
    assert_eq!(执行["requestId"], "execute", "{执行}");
    assert_eq!(
        执行["result"]["command"]["command"]["action"], "help",
        "{执行}"
    );
    桥.send(json!({
        "type":"command/execute",
        "requestId":"readonly-after-write-deadline",
        "input":"/kody help",
        "cwd":不存在的工作树,
        "actorProfile":"host",
        "deadlineEpochMs":截止毫秒,
        "reviewStartDeadlineEpochMs":1,
    }));
    let 只读 = 桥.next();
    assert_eq!(
        只读["result"]["command"]["command"]["action"], "help",
        "{只读}"
    );
    for 工作树 in [&dir, &不存在的工作树] {
        桥.send(json!({
            "type":"command/execute",
            "requestId":"guest",
            "input":"/kody status",
            "cwd":工作树,
            "actorProfile":"guest",
            "deadlineEpochMs":截止毫秒,
        }));
        let 拒绝 = 桥.next();
        assert_eq!(拒绝["error"]["code"], "COMMAND_PERMISSION_DENIED", "{拒绝}");
    }

    桥.send(json!({
        "type":"command/execute",
        "requestId":"missing-worktree",
        "input":"/kody review",
        "cwd":不存在的工作树,
        "actorProfile":"host",
        "deadlineEpochMs":截止毫秒,
    }));
    let 无效工作树 = 桥.next();
    assert_eq!(无效工作树["requestId"], "missing-worktree", "{无效工作树}");
    assert_eq!(
        无效工作树["error"]["code"], "COMMAND_INVALID_REQUEST",
        "{无效工作树}"
    );
    assert_eq!(无效工作树["error"]["outcomeUnknown"], false, "{无效工作树}");
    assert!(!dir.join("unexpected-goal-request.log").exists());
    桥.send(json!({"type":"close"}));
    assert!(桥.child.wait().unwrap().success());
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 磁盘工具隔离只阻止受影响线程并保留请求票据() {
    use sha2::{Digest, Sha256};
    use std::fs;

    let (mut 桥, 目录) = 启动();
    let 隔离目录 = 目录.join("twinny-tool-call-isolated-v1");
    let 会话 = "isolated-thread";
    let 摘要 = Sha256::digest(会话.as_bytes());
    fs::create_dir_all(&隔离目录).unwrap();
    fs::write(隔离目录.join(format!("{摘要:x}.marker")), b"isolated\n").unwrap();

    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();

    桥.send(
        json!({"type":"send","message":{"method":"test/readonly-ping","params":{"threadId":会话}}}),
    );
    let 提示 = 桥.next();
    assert_eq!(提示["type"], "stderr");
    assert!(
        提示["message"]
            .as_str()
            .unwrap()
            .contains("CODEX_THREAD_TOOL_CALL_ISOLATED")
    );
    桥.send(json!({"type":"sendCancelable","ticket":1,"message":{"id":2,"method":"test/readonly-ping","params":{"threadId":会话}}}));
    let 错误 = 桥.next();
    assert_eq!(错误["message"]["id"], 2);
    assert_eq!(错误["ticket"], 1);
    assert_eq!(
        错误["message"]["error"]["data"]["code"],
        "CODEX_THREAD_TOOL_CALL_ISOLATED"
    );
    桥.send(json!({"type":"send","message":{"id":3,"method":"test/readonly-ping","params":{"threadId":"healthy-thread"}}}));
    let 结果 = 桥.next();
    assert_eq!(结果["message"]["id"], 3);
    assert_eq!(结果["message"]["result"], "pong");
    #[cfg(unix)]
    {
        let 不可读会话 = "unreadable-marker";
        let 摘要 = Sha256::digest(不可读会话.as_bytes());
        let 标记 = 隔离目录.join(format!("{摘要:x}.marker"));
        std::os::unix::fs::symlink(&标记, &标记).unwrap();
        桥.send(json!({"type":"send","message":{"id":4,"method":"test/readonly-ping","params":{"threadId":不可读会话}}}));
        let 错误 = 桥.next();
        assert_eq!(错误["message"]["id"], 4);
        assert_eq!(
            错误["message"]["error"]["data"]["code"],
            "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"
        );
    }
    关闭并等待(&mut 桥);
    drop(桥);
    fs::remove_dir_all(目录).unwrap();
}

#[test]
fn 独立读取经过事件屏障且不绕过未知标记() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(json!({"type":"goal/read","requestId":"read","threadId":"recover-thread","requestTimeoutMs":10000}));
    let mut 通知 = false;
    let mut 审批 = false;
    loop {
        let 帧 = 桥.next();
        if 帧["message"]["method"] == "turn/started" {
            通知 = true;
        }
        if 帧["message"]["id"] == "recover-approval" {
            审批 = true;
            桥.send(json!({"type":"goal/read","requestId":"duplicate","threadId":"recover-thread","requestTimeoutMs":10000}));
            let 拒绝 = 桥.next();
            assert_eq!(拒绝["requestId"], "duplicate", "{拒绝}");
            assert_eq!(拒绝["error"]["code"], "GOAL_RECOVERY_UNAVAILABLE", "{拒绝}");
            桥.send(json!({"type":"send","message":{"id":"recover-approval","result":{"decision":"accept"}}}));
        }
        if 帧["type"] == "goal/readResponse" {
            assert!(通知 && 审批);
            assert_eq!(帧["result"]["goal"]["status"], "paused");
            break;
        }
    }
    桥.send(json!({"type":"goal/read","requestId":"timeout","threadId":"lease-thread","requestTimeoutMs":300}));
    loop {
        let 帧 = 桥.next();
        if 帧["requestId"] == "timeout" {
            assert!(帧["error"].is_object());
            break;
        }
    }
    桥.send(json!({"type":"goal/read","requestId":"blocked","threadId":"lease-thread","requestTimeoutMs":10000}));
    loop {
        let 帧 = 桥.next();
        if 帧["requestId"] == "blocked" {
            assert_eq!(帧["error"]["code"], "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN");
            break;
        }
    }
    关闭并等待(&mut 桥);
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

fn 运行目标(操作: &str, 线程: &str, 动作: Value, 完成超时: u64) -> Value {
    json!({"type":"goal/run","operationId":操作,"threadId":线程,"action":动作,"requestTimeoutMs":10000,"completionTimeoutMs":完成超时,"resumeParams":{"threadId":线程,"model":"m","modelProvider":"p"},"settingsParams":{"threadId":线程,"collaborationMode":{"mode":"default","settings":{"model":"m","reasoning_effort":null}}},"model":"m","modelProvider":"p","reasoningEffort":null})
}

fn 建立可控轮次(桥: &mut 桥接) -> Value {
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(运行目标("op", "t", json!({"type":"get"}), 0));
    let 开始 = 桥.next();
    assert_eq!(开始["type"], "goal/started");
    loop {
        let 帧 = 桥.next();
        if 帧["type"] == "upstream" && 帧["message"]["id"] == "goal-approval" {
            桥.send(json!({"type":"send","message":{"id":"goal-approval","result":{"decision":"start-turn-control"}}}));
        }
        if 帧["type"] == "goal/event" && 帧["event"]["type"] == "turnStarted" {
            assert_eq!(帧["event"]["turnId"], "control-turn");
            return 开始["generation"].clone();
        }
    }
}

fn 轮次命令(代次: Value, 编号: &str, 方法: &str, 参数: Value, 超时: u64) -> Value {
    json!({"type":"goal/turnRequest","requestId":编号,"operationId":"op","threadId":"t","generation":代次,"turnId":"control-turn","method":方法,"params":参数,"requestTimeoutMs":超时})
}

#[test]
fn 连续短轮次诊断包含真实事件但不包含错误正文() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(运行目标("op", "t", json!({"type":"get"}), 0));
    let mut 重试状态 = Vec::new();
    loop {
        let 帧 = 桥.next();
        if 帧["message"]["id"] == "goal-approval" {
            桥.send(json!({"type":"send","message":{"id":"goal-approval","result":{"decision":"short-diagnostic"}}}));
        }
        if 帧["type"] == "goal/event" && 帧["event"]["type"] == "retryableError" {
            重试状态.push(帧["event"]["retryStatus"].clone());
        }
        if 帧["type"] == "goal/event" && 帧["event"]["type"] == "shortTurnDiagnostic" {
            let 诊断 = &帧["event"]["diagnostic"];
            assert_eq!(诊断["turns"].as_array().unwrap().len(), 3);
            assert!(诊断["evidence"].as_array().unwrap().iter().any(
                |值| 值 == &json!({"source":"transport","kind":"response_stream_disconnected"})
            ));
            assert!(
                诊断["evidence"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|值| 值 == &json!({"source":"harness","kind":"turn_started"}))
            );
            assert!(
                诊断["evidence"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|值| 值 == &json!({"source":"harness","kind":"turn_completed"}))
            );
            assert!(!诊断.to_string().contains("private-error"));
            break;
        }
        assert_ne!(帧["type"], "goal/rejected");
    }
    assert_eq!(
        重试状态,
        vec![
            json!({
                "reason":"streamDisconnected",
                "httpStatusCode":null,
                "engineWillRetry":true,
                "responseRetryLimitReached":false
            }),
            json!({
                "reason":"temporarilyUnavailable",
                "httpStatusCode":503,
                "engineWillRetry":true,
                "responseRetryLimitReached":false
            })
        ]
    );
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 轮次请求验证绑定并按屏障透传审批() {
    let (mut 桥, dir) = 启动();
    let 代次 = 建立可控轮次(&mut 桥);
    let mut 错误 = 轮次命令(
        代次.clone(),
        "invalid",
        "turn/interrupt",
        json!({"threadId":"t","turnId":"wrong"}),
        10000,
    );
    桥.send(错误.clone());
    let 帧 = 桥.next();
    assert_eq!(帧["type"], "goal/turnResponse");
    assert_eq!(帧["requestId"], "invalid");
    assert_eq!(帧["error"]["code"], "GOAL_RECOVERY_UNAVAILABLE");
    错误["requestId"] = json!("bad-generation");
    错误["generation"] = json!("01");
    桥.send(错误);
    assert!(桥.next()["error"].is_object());
    for (键, 值) in [
        ("operationId", json!("other")),
        ("threadId", json!("other")),
        ("generation", json!("999")),
        ("turnId", json!("old")),
        ("method", json!("turn/start")),
    ] {
        let mut 请求 = 轮次命令(
            代次.clone(),
            键,
            "turn/interrupt",
            json!({"threadId":"t","turnId":"control-turn"}),
            10000,
        );
        请求[键] = 值;
        桥.send(请求);
        let 帧 = 桥.next();
        assert_eq!(帧["type"], "goal/turnResponse");
        assert_eq!(帧["requestId"], 键);
        assert!(帧["error"].is_object());
    }
    桥.send(轮次命令(
        代次.clone(),
        "steer",
        "turn/steer",
        json!({"threadId":"t","expectedTurnId":"control-turn","input":[]}),
        10000,
    ));
    let mut 通知 = false;
    let mut 审批 = false;
    loop {
        let 帧 = 桥.next();
        assert_ne!(
            帧["message"]["method"], "test/turn-after-response",
            "响应之后的上游通知不得先于桥接响应"
        );
        if 帧["type"] == "upstream" && 帧["message"]["method"] == "test/turn-before-response" {
            通知 = true;
        }
        if 帧["type"] == "upstream" && 帧["message"]["id"] == "turn-approval" {
            审批 = true;
            桥.send(json!({"type":"send","message":{"id":"turn-approval","result":{"decision":"accept"}}}));
        }
        if 帧["type"] == "goal/turnResponse" {
            assert!(通知 && 审批);
            assert_eq!(帧["requestId"], "steer");
            assert_eq!(帧["operationId"], "op");
            assert_eq!(帧["threadId"], "t");
            assert_eq!(帧["generation"], 代次);
            assert_eq!(帧["turnId"], "control-turn");
            assert_eq!(帧["command"], "turn/steer");
            assert_eq!(帧["result"]["accepted"], true);
            break;
        }
    }
    loop {
        let 帧 = 桥.next();
        if 帧["message"]["method"] == "test/turn-after-response" {
            break;
        }
        assert_ne!(帧["type"], "goal/turnResponse");
    }
    桥.send(轮次命令(
        代次.clone(),
        "interrupt",
        "turn/interrupt",
        json!({"threadId":"t","turnId":"control-turn"}),
        10000,
    ));
    loop {
        let 帧 = 桥.next();
        if 帧["type"] == "upstream" && 帧["message"]["id"] == "turn-approval" {
            桥.send(json!({"type":"send","message":{"id":"turn-approval","result":{"decision":"accept"}}}));
        }
        if 帧["type"] == "goal/turnResponse" {
            assert_eq!(帧["requestId"], "interrupt");
            assert_eq!(帧["command"], "turn/interrupt");
            assert_eq!(帧["result"]["accepted"], true);
            break;
        }
    }
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 轮次请求超时不把交错终态伪装为成功() {
    let (mut 桥, dir) = 启动();
    let 代次 = 建立可控轮次(&mut 桥);
    桥.send(轮次命令(代次, "timeout", "turn/steer", json!({"threadId":"t","expectedTurnId":"control-turn","input":[{"type":"text","text":"timeout-marker"}]}), 200));
    let mut 未知响应 = false;
    let mut 未知事件 = false;
    while !未知响应 || !未知事件 {
        let 帧 = 桥.next();
        if 帧["type"] == "goal/turnResponse" {
            assert_eq!(帧["error"]["code"], "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN");
            未知响应 = true;
        }
        if 帧["type"] == "goal/event" {
            assert_ne!(帧["event"]["type"], "result");
            if 帧["event"]["type"] == "failure" {
                assert_eq!(帧["event"]["outcomeUnknown"], true);
                未知事件 = true;
            }
        }
    }
    桥.send(json!({"type":"send","message":{"id":9,"method":"turn/interrupt","params":{"threadId":"t","turnId":"control-turn"}}}));
    let 帧 = 桥.next();
    assert!(帧["message"]["error"].is_object());
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 轮次请求响应先于后续终态() {
    let (mut 桥, dir) = 启动();
    let 代次 = 建立可控轮次(&mut 桥);
    桥.send(轮次命令(
        代次,
        "terminal",
        "turn/interrupt",
        json!({"threadId":"t","turnId":"control-turn"}),
        10000,
    ));
    let mut 已响应 = false;
    let mut 已通知 = false;
    loop {
        let 帧 = 桥.next();
        if 帧["message"]["id"] == "turn-approval" {
            桥.send(json!({"type":"send","message":{"id":"turn-approval","result":{"decision":"accept-terminal"}}}));
        }
        if 帧["type"] == "goal/turnResponse" {
            assert_eq!(帧["result"]["accepted"], true);
            assert!(!已通知);
            已响应 = true;
        }
        if 帧["message"]["method"] == "test/turn-after-response" {
            assert!(已响应);
            已通知 = true;
        }
        if 帧["type"] == "goal/event" && 帧["event"]["type"] == "result" {
            assert!(已响应 && 已通知);
            break;
        }
    }
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 轮次请求关闭时返回未知() {
    let (mut 桥, dir) = 启动();
    let 代次 = 建立可控轮次(&mut 桥);
    桥.send(轮次命令(
        代次,
        "closing",
        "turn/interrupt",
        json!({"threadId":"t","turnId":"control-turn"}),
        10000,
    ));
    loop {
        let 帧 = 桥.next();
        if 帧["message"]["id"] == "turn-approval" {
            break;
        }
    }
    桥.send(json!({"type":"close"}));
    loop {
        let 帧 = 桥.next();
        if 帧["type"] == "goal/turnResponse" {
            assert_eq!(帧["requestId"], "closing");
            assert_eq!(帧["error"]["code"], "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN");
            break;
        }
    }
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 轮次请求不接受在途重复编号() {
    let (mut 桥, dir) = 启动();
    let 代次 = 建立可控轮次(&mut 桥);
    let 请求 = 轮次命令(
        代次,
        "duplicate",
        "turn/interrupt",
        json!({"threadId":"t","turnId":"control-turn"}),
        10000,
    );
    桥.send(请求.clone());
    loop {
        let 帧 = 桥.next();
        if 帧["type"] == "upstream" && 帧["message"]["id"] == "turn-approval" {
            break;
        }
    }
    桥.send(请求);
    loop {
        let 帧 = 桥.next();
        if 帧["type"] == "error" {
            assert!(
                帧["message"]
                    .as_str()
                    .unwrap()
                    .contains("duplicate requestId")
            );
            break;
        }
    }
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 创建预留等待原始请求并允许审批回复() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    let _ = 桥.next();
    let _ = 桥.next();
    桥.send(json!({"type":"send","message":{"id":3,"method":"thread/goal/get","params":{"threadId":"recover-thread"}}}));
    assert_eq!(桥.next()["message"]["method"], "turn/started");
    assert_eq!(桥.next()["message"]["id"], "recover-approval");
    桥.send(json!({"type":"goal/create","operationId":"new","requestTimeoutMs":10000}));
    assert_eq!(桥.next()["type"], "goal/reserving");
    桥.send(json!({"type":"send","message":{"id":4,"method":"test/stderr"}}));
    let 拒绝 = 桥.next();
    assert_eq!(拒绝["message"]["id"], 4);
    assert!(拒绝["message"]["error"].is_object());
    桥.send(
        json!({"type":"send","message":{"id":"recover-approval","result":{"decision":"accept"}}}),
    );
    assert_eq!(桥.next()["message"]["id"], 3);
    let 结果 = 桥.next();
    assert_eq!(结果["type"], "goal/rejected");
    assert_eq!(结果["operationId"], "new");
    桥.send(json!({"type":"send","message":{"id":5,"method":"test/readonly-ping"}}));
    assert_eq!(桥.next()["message"]["result"], "pong");
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 创建预留取消后其他请求继续() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    let _ = 桥.next();
    let _ = 桥.next();
    桥.send(json!({"type":"send","message":{"id":3,"method":"thread/goal/get","params":{"threadId":"recover-thread"}}}));
    let _ = 桥.next();
    let _ = 桥.next();
    桥.send(json!({"type":"goal/create","operationId":"new","requestTimeoutMs":10000}));
    assert_eq!(桥.next()["type"], "goal/reserving");
    桥.send(json!({"type":"goal/cancelCreate","operationId":"new"}));
    assert_eq!(桥.next()["type"], "goal/rejected");
    桥.send(json!({"type":"send","message":{"id":4,"method":"test/readonly-ping"}}));
    assert_eq!(桥.next()["message"]["result"], "pong");
    桥.send(
        json!({"type":"send","message":{"id":"recover-approval","result":{"decision":"accept"}}}),
    );
    assert_eq!(桥.next()["message"]["id"], 3);
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 创建预留期间取消原始请求后拒绝创建并封存() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    let _ = 桥.next();
    let _ = 桥.next();
    桥.send(json!({"type":"sendCancelable","ticket":1,"message":{"id":3,"method":"thread/goal/get","params":{"threadId":"recover-thread"}}}));
    assert_eq!(桥.next()["message"]["method"], "turn/started");
    assert_eq!(桥.next()["message"]["id"], "recover-approval");
    桥.send(json!({"type":"goal/create","operationId":"new","requestTimeoutMs":10000}));
    assert_eq!(桥.next()["type"], "goal/reserving");
    桥.send(json!({"type":"cancelRequest","ticket":1}));
    let 拒绝 = 桥.next();
    assert_eq!(拒绝["type"], "goal/rejected");
    assert_eq!(拒绝["message"], "raw request outcome is unknown");
    桥.send(json!({"type":"send","message":{"id":4,"method":"test/stderr"}}));
    assert!(桥.next()["message"]["error"].is_object());
    桥.send(
        json!({"type":"send","message":{"id":"recover-approval","result":{"decision":"accept"}}}),
    );
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 创建预留超时不封存未派发的创建() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    let _ = 桥.next();
    let _ = 桥.next();
    桥.send(json!({"type":"send","message":{"id":3,"method":"thread/goal/get","params":{"threadId":"recover-thread"}}}));
    let _ = 桥.next();
    let _ = 桥.next();
    桥.send(json!({"type":"goal/create","operationId":"new","requestTimeoutMs":100}));
    assert_eq!(桥.next()["type"], "goal/reserving");
    let 结果 = 桥.next();
    assert_eq!(结果["type"], "goal/rejected");
    assert_eq!(结果["message"], "thread creation reservation timed out");
    桥.send(json!({"type":"send","message":{"id":4,"method":"test/readonly-ping"}}));
    assert_eq!(桥.next()["message"]["result"], "pong");
    桥.send(
        json!({"type":"send","message":{"id":"recover-approval","result":{"decision":"accept"}}}),
    );
    assert_eq!(桥.next()["message"]["id"], 3);
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

fn 启动配置(
    显式配置: bool,
    读取延迟: Duration,
    隔离目录: bool,
) -> (桥接, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "twinny-bridge-test-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        夹具编号.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir(&dir).unwrap();
    let source = dir.join("fixture.rs");
    let exe = dir.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&source, 夹具).unwrap();
    assert!(
        Command::new("rustc")
            .arg(&source)
            .arg("-o")
            .arg(&exe)
            .status()
            .unwrap()
            .success()
    );
    let mut command = Command::new(env!("CARGO_BIN_EXE_twinny-app-server-bridge"));
    command
        .args([
            "--codex",
            exe.to_str().unwrap(),
            "--cwd",
            dir.to_str().unwrap(),
        ])
        .env(
            "CODEX_HOME",
            if 隔离目录 {
                dir.as_os_str()
            } else {
                std::ffi::OsStr::new("inherited-home")
            },
        );
    if 显式配置 {
        command.args([
            "--codex-home",
            "explicit-home",
            "--bash-hook",
            "test-hook-command",
        ]);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let input = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, lines) = mpsc::channel();
    std::thread::spawn(move || {
        std::thread::sleep(读取延迟);
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if let Ok(value) = serde_json::from_str(&line)
                && tx.send(value).is_err()
            {
                break;
            }
        }
    });
    (
        桥接 {
            child,
            input,
            lines,
        },
        dir,
    )
}

#[test]
fn 子进程继承或显式覆盖环境并接收_hook() {
    for 显式配置 in [false, true] {
        let (mut 桥, dir) = 启动配置(显式配置, Duration::ZERO, false);
        桥.send(json!({"type":"send","message":{"id":10,"method":"test/environment"}}));
        let params = 桥.next()["message"]["params"].clone();
        assert_eq!(params["inherited"], !显式配置);
        assert_eq!(params["explicit"], 显式配置);
        assert_eq!(params["hook"], 显式配置);
        桥.send(json!({"type":"close"}));
        assert!(桥.child.wait().unwrap().success());
        drop(桥);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn 握手多路请求审批与顺序() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(
        桥.next(),
        json!({"type":"upstream","message":{"id":1,"result":{"ready":true}}})
    );
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    assert_eq!(桥.next()["message"]["params"]["turn"]["id"], "u");
    let pid = 桥.next()["message"]["params"]["pid"].as_u64().unwrap();
    桥.send(json!({"type":"send","message":{"id":2,"method":"test/first"}}));
    桥.send(json!({"type":"send","message":{"id":3,"method":"test/second"}}));
    for n in 0..32 {
        let 消息 = 桥.next();
        assert_eq!(消息["message"]["params"]["n"], n);
    }
    assert_eq!(
        桥.next()["message"],
        json!({"id":2,"result":{"first":true}})
    );
    assert_eq!(
        桥.next()["message"]["error"],
        json!({"code":-32000,"message":"original","data":{"x":1}})
    );
    let 审批 = 桥.next();
    assert_eq!(审批["message"]["id"], "approval-7");
    assert_eq!(审批["message"]["params"]["turnId"], "u");
    桥.send(json!({"type":"send","message":{"id":"approval-7","result":{"decision":"accept"}}}));
    assert_eq!(桥.next()["message"]["method"], "test/approval-received");
    桥.send(json!({"type":"close"}));
    assert!(桥.child.wait().unwrap().success());
    #[cfg(windows)]
    {
        let output = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .output()
            .unwrap();
        assert!(!String::from_utf8_lossy(&output.stdout).contains("fixture.exe"));
    }
    #[cfg(unix)]
    assert!(
        !Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .unwrap()
            .success()
    );
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 原子恢复拒绝不匹配的线程参数() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(json!({"type":"goal/resume","operationId":"op","threadId":"resume-target","model":"m","modelProvider":"p","reasoningEffort":"high","resumeParams":{"threadId":"other"},"requestTimeoutMs":10000,"completionTimeoutMs":0}));
    assert_eq!(桥.next()["type"], "goal/rejected");
    assert!(!twinny_core::codex::goal_unknown_store::is_blocked(&dir, "resume-target").unwrap());
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 暂停等待初始目标响应后才执行() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(运行目标(
        "run",
        "pause-delayed",
        json!({"type":"get"}),
        0,
    ));
    let 开始 = 桥.next();
    loop {
        if 桥.next()["message"]["id"] == "pause-delayed-approval" {
            break;
        }
    }
    桥.send(json!({"type":"goal/pause","requestId":"pause","operationId":"run","threadId":"pause-delayed","generation":开始["generation"]}));
    桥.send(json!({"type":"send","message":{"id":"pause-delayed-approval","result":{"decision":"accept"}}}));
    loop {
        let 帧 = 桥.next();
        assert_ne!(帧["type"], "goal/pauseResponse", "{帧}");
        if 帧["message"]["id"] == "pause-release" {
            break;
        }
    }
    桥.send(
        json!({"type":"send","message":{"id":"pause-release","result":{"decision":"accept"}}}),
    );
    loop {
        let 帧 = 桥.next();
        if 帧["type"] == "goal/pauseResponse" {
            assert_eq!(帧["result"]["goal"]["status"], "paused", "{帧}");
            break;
        }
    }
    关闭并等待(&mut 桥);
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 清除目标由原生租约与事件屏障裁决() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(运行目标("run", "t", json!({"type":"get"}), 0));
    let 开始 = 桥.next();
    assert_eq!(开始["type"], "goal/started", "{开始}");
    桥.send(json!({
        "type":"goal/clear",
        "requestId":"clear",
        "operationId":"run",
        "threadId":"t",
        "generation":开始["generation"]
    }));
    let mut 已见清除 = false;
    loop {
        let 帧 = 桥.next();
        if 帧["type"] == "goal/event"
            && 帧["event"]["type"] == "changed"
            && 帧["event"]["cleared"] == true
        {
            已见清除 = true;
        }
        if 帧["type"] == "goal/clearResponse" {
            assert_eq!(帧["requestId"], "clear", "{帧}");
            assert_eq!(帧["result"], json!({}), "{帧}");
            assert!(已见清除, "清除响应必须越过清除通知的事件屏障: {帧}");
            break;
        }
    }
    关闭并等待(&mut 桥);
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 初始目标响应未到时停止取消暂停等待() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(运行目标(
        "run",
        "pause-delayed",
        json!({"type":"get"}),
        0,
    ));
    let 开始 = 桥.next();
    loop {
        if 桥.next()["message"]["id"] == "pause-delayed-approval" {
            break;
        }
    }
    桥.send(json!({"type":"goal/pause","requestId":"pause","operationId":"run","threadId":"pause-delayed","generation":开始["generation"]}));
    桥.send(json!({"type":"send","message":{"id":"pause-delayed-approval","result":{"decision":"accept"}}}));
    loop {
        if 桥.next()["message"]["id"] == "pause-release" {
            break;
        }
    }
    桥.send(json!({"type":"goal/stop","operationId":"run","threadId":"pause-delayed"}));
    let (mut 已暂停回应, mut 已停止) = (false, false);
    while !已暂停回应 || !已停止 {
        let 帧 = 桥.next();
        if 帧["type"] == "goal/pauseResponse" {
            assert_eq!(帧["error"]["code"], "GOAL_RECOVERY_UNAVAILABLE", "{帧}");
            assert_eq!(帧["error"]["outcomeUnknown"], false, "{帧}");
            已暂停回应 = true;
        }
        if 帧["type"] == "goal/stopped" {
            已停止 = true;
        }
    }
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 初始目标响应未到时停止取消目标更新() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(运行目标(
        "run",
        "pause-delayed",
        json!({"type":"get"}),
        0,
    ));
    let 开始 = 桥.next();
    loop {
        if 桥.next()["message"]["id"] == "pause-delayed-approval" {
            break;
        }
    }
    桥.send(json!({"type":"goal/update","requestId":"update","operationId":"run","threadId":"pause-delayed","generation":开始["generation"],"objective":"new objective"}));
    桥.send(json!({"type":"send","message":{"id":"pause-delayed-approval","result":{"decision":"accept"}}}));
    loop {
        if 桥.next()["message"]["id"] == "pause-release" {
            break;
        }
    }
    桥.send(json!({"type":"goal/stop","operationId":"run","threadId":"pause-delayed"}));
    let (mut 已响应, mut 已停止) = (false, false);
    while !已响应 || !已停止 {
        let 帧 = 桥.next();
        if 帧["type"] == "goal/updateResponse" {
            assert_eq!(帧["error"]["code"], "GOAL_RECOVERY_UNAVAILABLE", "{帧}");
            assert_eq!(帧["error"]["outcomeUnknown"], false, "{帧}");
            已响应 = true;
        }
        if 帧["type"] == "goal/stopped" {
            已停止 = true;
        }
    }
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 初始目标响应未到时失权取消暂停等待() {
    use sha2::{Digest, Sha256};
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(运行目标(
        "run",
        "pause-delayed",
        json!({"type":"get"}),
        0,
    ));
    let 开始 = 桥.next();
    loop {
        if 桥.next()["message"]["id"] == "pause-delayed-approval" {
            break;
        }
    }
    桥.send(json!({"type":"goal/pause","requestId":"pause","operationId":"run","threadId":"pause-delayed","generation":开始["generation"]}));
    桥.send(json!({"type":"send","message":{"id":"pause-delayed-approval","result":{"decision":"accept"}}}));
    loop {
        if 桥.next()["message"]["id"] == "pause-release" {
            break;
        }
    }
    let lock = dir.join(format!(
        "twinny-goal-running-{:x}.locktarget.lock",
        Sha256::digest(b"pause-delayed")
    ));
    std::fs::set_times(
        lock,
        std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH),
    )
    .unwrap();
    let (mut 已暂停回应, mut 已失权) = (false, false);
    while !已暂停回应 || !已失权 {
        let 帧 = 桥.next();
        if 帧["type"] == "goal/pauseResponse" {
            assert_eq!(帧["error"]["code"], "GOAL_RECOVERY_UNAVAILABLE", "{帧}");
            assert_eq!(帧["error"]["outcomeUnknown"], false, "{帧}");
            已暂停回应 = true;
        }
        if 帧["event"]["code"] == "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" {
            已失权 = true;
        }
    }
    assert!(twinny_core::codex::goal_unknown_store::is_blocked(&dir, "pause-delayed").unwrap());
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 初始目标响应超时取消暂停等待() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    let mut 运行 = 运行目标("run", "pause-delayed", json!({"type":"get"}), 0);
    运行["requestTimeoutMs"] = json!(1500);
    桥.send(运行);
    let 开始 = 桥.next();
    loop {
        if 桥.next()["message"]["id"] == "pause-delayed-approval" {
            break;
        }
    }
    桥.send(json!({"type":"goal/pause","requestId":"pause","operationId":"run","threadId":"pause-delayed","generation":开始["generation"]}));
    桥.send(json!({"type":"send","message":{"id":"pause-delayed-approval","result":{"decision":"accept"}}}));
    loop {
        if 桥.next()["message"]["id"] == "pause-release" {
            break;
        }
    }
    loop {
        let 帧 = 桥.next();
        if 帧["type"] == "goal/pauseResponse" {
            assert_eq!(帧["error"]["code"], "GOAL_RECOVERY_UNAVAILABLE", "{帧}");
            assert_eq!(帧["error"]["outcomeUnknown"], false, "{帧}");
            break;
        }
    }
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 初始目标终态取消暂停等待() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(运行目标(
        "run",
        "pause-delayed",
        json!({"type":"get"}),
        0,
    ));
    let 开始 = 桥.next();
    loop {
        if 桥.next()["message"]["id"] == "pause-delayed-approval" {
            break;
        }
    }
    桥.send(json!({"type":"goal/pause","requestId":"pause","operationId":"run","threadId":"pause-delayed","generation":开始["generation"]}));
    桥.send(json!({"type":"send","message":{"id":"pause-delayed-approval","result":{"decision":"accept"}}}));
    loop {
        if 桥.next()["message"]["id"] == "pause-release" {
            break;
        }
    }
    桥.send(
        json!({"type":"send","message":{"id":"pause-release","result":{"decision":"decline"}}}),
    );
    loop {
        let 帧 = 桥.next();
        if 帧["type"] == "goal/pauseResponse" {
            assert_eq!(帧["error"]["code"], "GOAL_RECOVERY_UNAVAILABLE", "{帧}");
            assert_eq!(帧["error"]["outcomeUnknown"], false, "{帧}");
            break;
        }
    }
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 已暂停目标拒绝更新但不报告未知结果() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(运行目标("run", "pause-prep", json!({"type":"get"}), 0));
    let 开始 = 桥.next();
    loop {
        if 桥.next()["message"]["id"] == "pause-prep-approval" {
            break;
        }
    }
    桥.send(json!({"type":"goal/pause","requestId":"pause","operationId":"run","threadId":"pause-prep","generation":开始["generation"]}));
    桥.send(json!({"type":"send","message":{"id":"pause-prep-approval","result":{"decision":"accept"}}}));
    loop {
        let 帧 = 桥.next();
        if 帧["type"] == "goal/pauseResponse" {
            assert_eq!(帧["result"]["goal"]["status"], "paused", "{帧}");
            break;
        }
    }
    桥.send(json!({"type":"goal/update","requestId":"update","operationId":"run","threadId":"pause-prep","generation":开始["generation"],"objective":"new objective"}));
    loop {
        let 帧 = 桥.next();
        if 帧["type"] == "goal/updateResponse" {
            assert_eq!(帧["error"]["code"], "GOAL_RECOVERY_UNAVAILABLE", "{帧}");
            assert_eq!(帧["error"]["outcomeUnknown"], false, "{帧}");
            assert_eq!(
                帧["error"]["message"], "Goal command was not dispatched",
                "{帧}"
            );
            break;
        }
    }
    桥.send(json!({"type":"goal/pause","requestId":"pause-again","operationId":"run","threadId":"pause-prep","generation":开始["generation"]}));
    loop {
        let 帧 = 桥.next();
        assert_ne!(
            帧["event"]["code"], "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN",
            "{帧}"
        );
        if 帧["type"] == "goal/pauseResponse" && 帧["requestId"] == "pause-again" {
            assert_eq!(帧["result"]["goal"]["status"], "paused", "{帧}");
            break;
        }
    }
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 运行准备期间更新目标等待审批和响应前事件() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(运行目标("run", "pause-prep", json!({"type":"get"}), 0));
    let 开始 = 桥.next();
    assert_eq!(开始["type"], "goal/started", "{开始}");
    loop {
        if 桥.next()["message"]["id"] == "pause-prep-approval" {
            break;
        }
    }
    桥.send(json!({"type":"goal/update","requestId":"wrong-generation","operationId":"run","threadId":"pause-prep","generation":"999999","objective":"new objective"}));
    let 拒绝 = 桥.next();
    assert_eq!(拒绝["type"], "goal/updateResponse", "{拒绝}");
    assert_eq!(拒绝["error"]["outcomeUnknown"], false, "{拒绝}");
    桥.send(json!({"type":"goal/update","requestId":"update","operationId":"run","threadId":"pause-prep","generation":开始["generation"],"objective":"new objective"}));
    桥.send(json!({"type":"send","message":{"id":"pause-prep-approval","result":{"decision":"accept"}}}));
    let mut 已见通知 = false;
    loop {
        let 帧 = 桥.next();
        assert_ne!(帧["event"]["type"], "upstreamError", "{帧}");
        if 帧["message"]["method"] == "fixture/before-objective-response" {
            已见通知 = true;
        }
        if 帧["type"] == "goal/updateResponse" {
            assert!(已见通知);
            assert_eq!(帧["result"]["goal"]["objective"], "new objective", "{帧}");
            assert_eq!(帧["generation"], 开始["generation"]);
            break;
        }
    }
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 运行准备期间暂停可等待审批并完成() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(运行目标("run", "pause-prep", json!({"type":"get"}), 0));
    let 开始 = 桥.next();
    assert_eq!(开始["type"], "goal/started", "{开始}");
    loop {
        let 帧 = 桥.next();
        if 帧["message"]["id"] == "pause-prep-approval" {
            break;
        }
    }
    桥.send(json!({"type":"goal/pause","requestId":"pause","operationId":"run","threadId":"pause-prep","generation":开始["generation"]}));
    桥.send(json!({"type":"send","message":{"id":"pause-prep-approval","result":{"decision":"accept"}}}));
    loop {
        let 帧 = 桥.next();
        assert_ne!(帧["event"]["type"], "upstreamError", "{帧}");
        if 帧["type"] == "goal/pauseResponse" {
            assert_eq!(帧["result"]["goal"]["status"], "paused", "{帧}");
            break;
        }
    }
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 运行准备期间停止会取消排队的暂停() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(运行目标("run", "pause-prep", json!({"type":"get"}), 0));
    let 开始 = 桥.next();
    assert_eq!(开始["type"], "goal/started", "{开始}");
    loop {
        let 帧 = 桥.next();
        if 帧["message"]["id"] == "pause-prep-approval" {
            break;
        }
    }
    桥.send(json!({"type":"goal/pause","requestId":"pause","operationId":"run","threadId":"pause-prep","generation":开始["generation"]}));
    桥.send(json!({"type":"goal/stop","operationId":"run","threadId":"pause-prep"}));
    let (mut 已暂停回应, mut 已停止) = (false, false);
    while !已暂停回应 || !已停止 {
        let 帧 = 桥.next();
        if 帧["type"] == "goal/pauseResponse" {
            assert_eq!(帧["error"]["code"], "GOAL_RECOVERY_UNAVAILABLE", "{帧}");
            assert_eq!(帧["error"]["outcomeUnknown"], false, "{帧}");
            已暂停回应 = true;
        }
        if 帧["type"] == "goal/stopped" {
            已停止 = true;
        }
    }
    assert!(twinny_core::codex::goal_unknown_store::is_blocked(&dir, "pause-prep").unwrap());
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 运行准备期间关闭不会让排队暂停阻塞退出() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(运行目标("run", "pause-prep", json!({"type":"get"}), 0));
    let 开始 = 桥.next();
    assert_eq!(开始["type"], "goal/started", "{开始}");
    loop {
        let 帧 = 桥.next();
        if 帧["message"]["id"] == "pause-prep-approval" {
            break;
        }
    }
    桥.send(json!({"type":"goal/pause","requestId":"pause","operationId":"run","threadId":"pause-prep","generation":开始["generation"]}));
    桥.send(json!({"type":"close"}));
    loop {
        let 帧 = 桥.next();
        if 帧["type"] == "cleanup" {
            break;
        }
    }
    let _ = 桥.child.wait();
    assert!(twinny_core::codex::goal_unknown_store::is_blocked(&dir, "pause-prep").unwrap());
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 运行准备期间失权会取消排队的暂停() {
    use sha2::{Digest, Sha256};
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(运行目标("run", "pause-prep", json!({"type":"get"}), 0));
    let 开始 = 桥.next();
    assert_eq!(开始["type"], "goal/started", "{开始}");
    loop {
        let 帧 = 桥.next();
        if 帧["message"]["id"] == "pause-prep-approval" {
            break;
        }
    }
    桥.send(json!({"type":"goal/pause","requestId":"pause","operationId":"run","threadId":"pause-prep","generation":开始["generation"]}));
    let lock = dir.join(format!(
        "twinny-goal-running-{:x}.locktarget.lock",
        Sha256::digest(b"pause-prep")
    ));
    std::fs::set_times(
        lock,
        std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH),
    )
    .unwrap();
    let (mut 已暂停回应, mut 已失权) = (false, false);
    while !已暂停回应 || !已失权 {
        let 帧 = 桥.next();
        assert_ne!(帧["event"]["type"], "result", "{帧}");
        if 帧["type"] == "goal/pauseResponse" {
            assert_eq!(帧["error"]["code"], "GOAL_RECOVERY_UNAVAILABLE", "{帧}");
            已暂停回应 = true;
        }
        if 帧["event"]["code"] == "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN" {
            已失权 = true;
        }
    }
    assert!(twinny_core::codex::goal_unknown_store::is_blocked(&dir, "pause-prep").unwrap());
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 原子恢复登记后透传审批并在终态结算租约() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(json!({"type":"goal/resume","operationId":"resume-op","threadId":"resume-target","model":"m","modelProvider":"p","reasoningEffort":"high","resumeParams":{},"requestTimeoutMs":10000,"completionTimeoutMs":0}));
    let 开始 = 桥.next();
    assert_eq!(开始["type"], "goal/started", "{开始}");
    let 代次 = 开始["generation"].clone();
    assert!(代次.as_str().is_some());
    loop {
        let 帧 = 桥.next();
        if 帧["type"] == "goal/event" {
            assert_eq!(帧["generation"], 代次);
        }
        if 帧["message"]["id"] == "resume-approval" {
            break;
        }
        assert_ne!(帧["type"], "goal/rejected", "{帧}");
    }
    assert!(twinny_core::codex::goal_unknown_store::is_blocked(&dir, "resume-target").unwrap());
    assert!(
        twinny_core::codex::goal_unknown_store::RunningGuard::acquire(&dir, "resume-target")
            .is_err()
    );
    桥.send(
        json!({"type":"send","message":{"id":"resume-approval","result":{"decision":"accept"}}}),
    );
    loop {
        let 帧 = 桥.next();
        if 帧["type"] == "goal/event" {
            assert_eq!(帧["generation"], 代次);
        }
        assert_ne!(帧["event"]["type"], "upstreamError", "{帧}");
        if 帧["message"]["method"] == "fixture/resumed" {
            break;
        }
    }
    桥.send(json!({"type":"send","message":{"id":8,"method":"test/resume-short","params":{"threadId":"other"}}}));
    loop {
        let 帧 = 桥.next();
        assert_ne!(帧["event"]["type"], "result", "{帧}");
        if 帧["event"]["type"] == "shortTurnDiagnostic" {
            let 诊断 = &帧["event"]["diagnostic"];
            assert_eq!(诊断["requestedModel"], "m");
            assert_eq!(诊断["requestedProvider"], "p");
            assert_eq!(诊断["confirmedModel"], "m");
            assert_eq!(诊断["confirmedProvider"], "p");
            assert_eq!(诊断["turns"].as_array().unwrap().len(), 3);
            break;
        }
    }
    桥.send(json!({"type":"send","message":{"id":9,"method":"test/resume-finish","params":{"threadId":"other"}}}));
    loop {
        let 帧 = 桥.next();
        if 帧["type"] == "goal/event" && 帧["event"]["type"] == "result" {
            break;
        }
    }
    assert!(!twinny_core::codex::goal_unknown_store::is_blocked(&dir, "resume-target").unwrap());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _entered = runtime.enter();
    drop(
        twinny_core::codex::goal_unknown_store::RunningGuard::acquire(&dir, "resume-target")
            .unwrap(),
    );
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 原子目标运行快速终态后释放租约并可再次运行() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    for 操作 in ["instant-1", "instant-2"] {
        桥.send(json!({"type":"goal/run","operationId":操作,"threadId":"t","action":{"type":"set","objective":"instant terminal"},"requestTimeoutMs":10000,"completionTimeoutMs":10000,"resumeParams":{"threadId":"t","model":"m","modelProvider":"p"},"settingsParams":{"threadId":"t","collaborationMode":{"mode":"default","settings":{"model":"m","reasoning_effort":null}}},"model":"m","modelProvider":"p","reasoningEffort":null}));
        loop {
            let 帧 = 桥.next();
            assert_ne!(帧["type"], "goal/rejected", "{帧}");
            if 帧["type"] == "goal/event"
                && 帧["operationId"] == 操作
                && 帧["event"]["type"] == "result"
            {
                break;
            }
        }
        assert!(
            !twinny_core::codex::goal_unknown_store::is_blocked(&dir, "t").unwrap(),
            "终态交付前必须结算持久标记"
        );
    }
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 原子目标运行准备中取消后封存线程() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(json!({"type":"goal/run","operationId":"run","threadId":"lease-thread","action":{"type":"get"},"requestTimeoutMs":10000,"completionTimeoutMs":0,"resumeParams":{"threadId":"lease-thread","model":"m","modelProvider":"p"},"settingsParams":{"threadId":"lease-thread","collaborationMode":{"mode":"default","settings":{"model":"m","reasoning_effort":null}}},"model":"m","modelProvider":"p","reasoningEffort":null}));
    assert_eq!(桥.next()["type"], "goal/started");
    assert_eq!(桥.next()["message"]["method"], "test/recovery-pending");
    桥.send(json!({"type":"goal/stop","operationId":"run","threadId":"lease-thread"}));
    assert_eq!(桥.next()["type"], "goal/stopped");
    桥.send(json!({"type":"send","message":{"id":8,"method":"thread/resume","params":{"threadId":"lease-thread"}}}));
    assert_eq!(桥.next()["message"]["error"]["code"], -32000);
    桥.send(json!({"type":"goal/prepare","operationId":"next","threadId":"lease-thread","action":{"type":"prepare"},"requestTimeoutMs":10000,"completionTimeoutMs":0}));
    assert_eq!(桥.next()["type"], "goal/rejected");
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 原子目标运行桥接重启后拒绝未知结果() {
    let (mut first, dir) = 启动();
    let initialize = |桥: &mut 桥接| {
        桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
        assert_eq!(桥.next()["message"]["id"], 1);
        桥.send(json!({"type":"send","message":{"method":"initialized"}}));
        桥.next();
        桥.next();
    };
    let run = json!({"type":"goal/run","operationId":"run","threadId":"lease-thread","action":{"type":"get"},"requestTimeoutMs":10000,"completionTimeoutMs":0,"resumeParams":{"threadId":"lease-thread","model":"m","modelProvider":"p"},"settingsParams":{"threadId":"lease-thread","collaborationMode":{"mode":"default","settings":{"model":"m","reasoning_effort":null}}},"model":"m","modelProvider":"p","reasoningEffort":null});
    initialize(&mut first);
    for command in [
        json!({"type":"goal/start","operationId":"old-start","threadId":"lease-thread","action":{"type":"set","objective":"legacy-only-probe"},"requestTimeoutMs":10000,"completionTimeoutMs":0}),
        json!({"type":"goal/prepare","operationId":"old-prepare","threadId":"lease-thread","action":{"type":"prepare"},"requestTimeoutMs":10000,"completionTimeoutMs":0}),
    ] {
        first.send(command);
        assert_eq!(first.next()["type"], "goal/rejected");
    }
    first.send(run.clone());
    let started = first.next();
    assert_eq!(started["type"], "goal/started");
    assert_eq!(first.next()["message"]["method"], "test/recovery-pending");
    first.send(json!({"type":"goal/dispatch","operationId":"run","threadId":"lease-thread","generation":started["generation"],"action":{"type":"set","objective":"legacy-only-probe"}}));
    assert_eq!(first.next()["type"], "goal/rejected");
    first.send(json!({"type":"goal/prepareRequest","requestId":"extra","operationId":"run","threadId":"lease-thread","generation":started["generation"],"method":"thread/resume","params":{"threadId":"lease-thread"},"requestTimeoutMs":10000}));
    assert_eq!(first.next()["error"]["code"], "GOAL_RECOVERY_UNAVAILABLE");
    first.child.kill().unwrap();
    let _ = first.child.wait();
    drop(first);

    let exe = dir.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    let mut child = Command::new(env!("CARGO_BIN_EXE_twinny-app-server-bridge"))
        .args([
            "--codex",
            exe.to_str().unwrap(),
            "--cwd",
            dir.to_str().unwrap(),
            "--codex-home",
            dir.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let input = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(value) = serde_json::from_str(&line)
                && tx.send(value).is_err()
            {
                break;
            }
        }
    });
    let mut second = 桥接 {
        child,
        input,
        lines,
    };
    initialize(&mut second);
    second.send(run);
    let rejected = second.next();
    assert_eq!(rejected["type"], "goal/rejected");
    assert_eq!(rejected["outcomeUnknown"], true);
    for command in [
        json!({"type":"goal/start","operationId":"restart-start","threadId":"lease-thread","action":{"type":"set","objective":"legacy-only-probe"},"requestTimeoutMs":10000,"completionTimeoutMs":0}),
        json!({"type":"goal/prepare","operationId":"restart-prepare","threadId":"lease-thread","action":{"type":"prepare"},"requestTimeoutMs":10000,"completionTimeoutMs":0}),
    ] {
        second.send(command);
        assert_eq!(second.next()["type"], "goal/rejected");
    }
    second.send(json!({"type":"send","message":{"id":"raw-resume","method":"thread/resume","params":{"threadId":"lease-thread"}}}));
    let rejected = second.next();
    assert_eq!(rejected["message"]["id"], "raw-resume");
    assert_eq!(
        rejected["message"]["error"]["data"]["code"],
        "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"
    );
    second.send(json!({"type":"sendCancelable","ticket":1,"message":{"id":"raw-turn-probe","method":"turn/start","params":{"threadId":"lease-thread"}}}));
    let rejected = second.next();
    assert_eq!(rejected["ticket"], 1);
    assert_eq!(rejected["message"]["id"], "raw-turn-probe");
    assert_eq!(rejected["message"]["error"]["code"], -32000);
    assert_eq!(
        rejected["message"]["error"]["data"]["code"],
        "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"
    );
    second.send(json!({"type":"send","message":{"id":43,"method":"thread/resume","params":{}}}));
    assert_eq!(second.next()["message"]["error"]["code"], -32000);
    second.send(json!({"type":"send","message":{"id":44,"method":"thread/resume","params":{"threadId":"t"}}}));
    assert_eq!(second.next()["message"]["result"]["thread"]["id"], "t");
    second.send(json!({"type":"close"}));
    let _ = second.child.wait();
    drop(second);
    assert!(!dir.join("unexpected-goal-request.log").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 原子目标运行准备并透传审批() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(json!({"type":"goal/run","operationId":"run","threadId":"t","action":{"type":"get"},"requestTimeoutMs":10000,"completionTimeoutMs":10000,"resumeParams":{"threadId":"t","model":"m","modelProvider":"p"},"settingsParams":{"threadId":"t","collaborationMode":{"mode":"default","settings":{"model":"m","reasoning_effort":null}}},"model":"m","modelProvider":"p","reasoningEffort":null}));
    let 开始 = 桥.next();
    assert_eq!(开始["type"], "goal/started");
    let 代次 = 开始["generation"].clone();
    let mut 审批 = false;
    loop {
        let 帧 = 桥.next();
        if 帧["type"] == "upstream" && 帧["message"]["id"] == "goal-approval" {
            审批 = true;
            桥.send(json!({"type":"send","message":{"id":"goal-approval","result":{"decision":"accept"}}}));
        }
        if 帧["type"] == "goal/event" {
            assert_eq!(帧["generation"], 代次);
            if 帧["event"]["type"] == "result" {
                assert!(审批);
                break;
            }
            assert_ne!(帧["event"]["type"], "upstreamError");
        }
    }
    桥.send(json!({"type":"goal/run","operationId":"run-again","threadId":"t","action":{"type":"get"},"requestTimeoutMs":10000,"completionTimeoutMs":10000,"resumeParams":{"threadId":"t","model":"m","modelProvider":"p"},"settingsParams":{"threadId":"t","collaborationMode":{"mode":"default","settings":{"model":"m","reasoning_effort":null}}},"model":"m","modelProvider":"p","reasoningEffort":null}));
    loop {
        let 帧 = 桥.next();
        if 帧["operationId"] == "run-again" {
            assert_eq!(帧["type"], "goal/started", "{帧}");
            break;
        }
    }
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 原子目标运行租约失权后报告未知() {
    use sha2::{Digest, Sha256};
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(json!({"type":"goal/run","operationId":"run","threadId":"lease-thread","action":{"type":"get"},"requestTimeoutMs":10000,"completionTimeoutMs":0,"resumeParams":{"threadId":"lease-thread","model":"m","modelProvider":"p"},"settingsParams":{"threadId":"lease-thread","collaborationMode":{"mode":"default","settings":{"model":"m","reasoning_effort":null}}},"model":"m","modelProvider":"p","reasoningEffort":null}));
    assert_eq!(桥.next()["type"], "goal/started");
    assert_eq!(桥.next()["message"]["method"], "test/recovery-pending");
    let lock = dir.join(format!(
        "twinny-goal-running-{:x}.locktarget.lock",
        Sha256::digest(b"lease-thread")
    ));
    std::fs::set_times(
        lock,
        std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH),
    )
    .unwrap();
    loop {
        let frame = 桥.next();
        if frame["type"] == "goal/event"
            && frame["event"]["code"] == "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"
        {
            break;
        }
    }
    assert!(twinny_core::codex::goal_unknown_store::is_blocked(&dir, "lease-thread").unwrap());
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 恢复入口在迁移边界建立前拒绝() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(json!({"type":"goal/start","operationId":"op","threadId":"t","action":{"type":"recover"},"requestTimeoutMs":10000,"completionTimeoutMs":0}));
    assert_eq!(桥.next()["type"], "goal/rejected");
    桥.send(json!({"type":"goal/recoveryLeaseLost","requestId":"lost","operationId":"op","threadId":"t"}));
    let 回复 = 桥.next();
    assert_eq!(回复["type"], "goal/recoveryResponse");
    assert_eq!(回复["error"]["code"], "GOAL_RECOVERY_UNAVAILABLE");
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 目标事件携带启动代次并允许审批回复() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(运行目标("op", "t", json!({"type":"get"}), 0));
    let 开始 = 桥.next();
    assert_eq!(开始["type"], "goal/started");
    let 代次 = 开始["generation"].clone();
    loop {
        let 帧 = 桥.next();
        if 帧["type"] == "upstream" && 帧["message"]["id"] == "goal-approval" {
            桥.send(json!({"type":"send","message":{"id":"goal-approval","result":{"decision":"accept"}}}));
        }
        if 帧["type"] == "goal/event" {
            assert_eq!(帧["operationId"], "op");
            assert_eq!(帧["threadId"], "t");
            assert_eq!(帧["generation"], 代次);
            if 帧["event"]["type"] == "result" {
                break;
            }
        }
    }
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 桥接票据满载在写入上游前拒绝请求() {
    let (mut 桥, 目录) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    for 票据 in 1..=32 {
        桥.send(json!({"type":"sendCancelable","ticket":票据,"message":{"id":票据 + 1,"method":"model/list","params":{}}}));
        assert_eq!(桥.next()["message"]["method"], "test/readonly-pending");
    }
    桥.send(json!({"type":"sendCancelable","ticket":33,"message":{"id":34,"method":"model/list","params":{"marker":"budget-rejected-marker"}}}));
    let 错误 = 桥.next();
    assert_eq!(错误["type"], "error");
    assert!(
        错误["message"]
            .as_str()
            .unwrap()
            .contains("too many pending bridge requests")
    );
    let _ = 桥.child.wait();
    assert!(!目录.join("budget-rejected-dispatched").exists());
    drop(桥);
    std::fs::remove_dir_all(目录).unwrap();
}

#[test]
fn 无效或重复票据在写入上游前拒绝() {
    for 票据 in [json!(1), json!(0), json!(9007199254740992_u64)] {
        let (mut 桥, 目录) = 启动();
        桥.send(json!({"type":"sendCancelable","ticket":1,"message":{"id":1,"method":"model/list","params":{}}}));
        assert_eq!(桥.next()["message"]["method"], "test/readonly-pending");
        桥.send(json!({"type":"sendCancelable","ticket":票据,"message":{"id":2,"method":"model/list","params":{"marker":"budget-rejected-marker"}}}));
        let 错误 = 桥.next();
        assert_eq!(错误["type"], "error");
        assert!(
            错误["message"]
                .as_str()
                .unwrap()
                .contains("invalid or reused request ticket")
        );
        let _ = 桥.child.wait();
        assert!(!目录.join("budget-rejected-dispatched").exists());
        drop(桥);
        std::fs::remove_dir_all(目录).unwrap();
    }
}

#[test]
fn 取消全局只读请求不封存连接() {
    let (mut 桥, 目录) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    for (序号, 方法) in ["model/list", "thread/list", "thread/loaded/list"]
        .into_iter()
        .enumerate()
    {
        let 票据 = 序号 + 1;
        桥.send(json!({"type":"sendCancelable","ticket":票据,"message":{"id":票据 + 1,"method":方法,"params":{}}}));
        assert_eq!(桥.next()["message"]["method"], "test/readonly-pending");
        桥.send(json!({"type":"cancelRequest","ticket":票据}));
    }
    桥.send(json!({"type":"send","message":{"id":10,"method":"test/readonly-ping"}}));
    let 帧 = 桥.next();
    assert_eq!(帧["message"]["id"], 10);
    assert_eq!(帧["message"]["result"], "pong");
    桥.send(运行目标(
        "after-read-cancel",
        "t",
        json!({"type":"get"}),
        0,
    ));
    assert_eq!(桥.next()["type"], "goal/started");
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(目录).unwrap();
}

#[test]
fn 取消未知全局写请求保持隔离() {
    let (mut 桥, 目录) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(json!({"type":"sendCancelable","ticket":1,"message":{"id":2,"method":"test/unknown-write","params":{}}}));
    assert_eq!(桥.next()["message"]["method"], "test/readonly-pending");
    桥.send(json!({"type":"cancelRequest","ticket":1}));
    桥.send(json!({"type":"send","message":{"id":3,"method":"test/readonly-ping"}}));
    assert!(桥.next()["message"]["error"].is_object());
    桥.send(运行目标("blocked", "t", json!({"type":"get"}), 0));
    let 拒绝 = 桥.next();
    assert_eq!(拒绝["type"], "goal/rejected");
    assert_eq!(
        拒绝["message"],
        "thread has a pending request or unknown outcome"
    );
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(目录).unwrap();
}

#[test]
fn 原始请求与目标跟踪按线程隔离且取消后保持阻断() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(json!({"type":"sendCancelable","ticket":1,"message":{"id":2,"method":"thread/goal/get","params":{"threadId":"lease-thread"}}}));
    assert_eq!(桥.next()["message"]["method"], "test/recovery-pending");
    桥.send(运行目标(
        "blocked",
        "lease-thread",
        json!({"type":"get"}),
        0,
    ));
    assert_eq!(桥.next()["type"], "goal/rejected");
    桥.send(运行目标("other", "t", json!({"type":"get"}), 0));
    assert_eq!(桥.next()["type"], "goal/started");
    桥.send(json!({"type":"send","message":{"id":3,"method":"thread/resume","params":{"threadId":"t"}}}));
    let 拒绝 = loop {
        let 帧 = 桥.next();
        if 帧["message"]["id"] == 3 {
            break 帧;
        }
    };
    assert_eq!(拒绝["message"]["id"], 3);
    assert_eq!(拒绝["message"]["error"]["code"], -32000);
    桥.send(json!({"type":"cancelRequest","ticket":1}));
    桥.send(运行目标(
        "after-cancel",
        "lease-thread",
        json!({"type":"get"}),
        0,
    ));
    loop {
        let 帧 = 桥.next();
        if 帧["operationId"] == "after-cancel" {
            assert_eq!(帧["type"], "goal/rejected");
            break;
        }
    }
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 目标准备请求不能绕过运行租约所有权() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(运行目标("op", "lease-thread", json!({"type":"get"}), 0));
    let 准备 = 桥.next();
    assert_eq!(准备["type"], "goal/started");
    let 代次 = 准备["generation"].as_str().unwrap();
    assert_eq!(桥.next()["message"]["method"], "test/recovery-pending");
    桥.send(json!({"type":"goal/prepareRequest","requestId":"wrong","operationId":"op","threadId":"lease-thread","generation":"999999","method":"thread/resume","params":{"threadId":"lease-thread"},"requestTimeoutMs":1000}));
    let 拒绝 = 桥.next();
    assert_eq!(拒绝["type"], "goal/preparationResponse");
    assert_eq!(拒绝["requestId"], "wrong");
    assert!(拒绝.get("error").is_some());
    桥.send(json!({"type":"goal/prepareRequest","requestId":"method","operationId":"op","threadId":"lease-thread","generation":代次,"method":"thread/resume","params":{"threadId":"lease-thread"},"requestTimeoutMs":1000}));
    let 拒绝 = 桥.next();
    assert_eq!(拒绝["type"], "goal/preparationResponse");
    assert_eq!(拒绝["requestId"], "method");
    assert!(拒绝.get("error").is_some());
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 单连接握手后追踪目标并透传审批() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"goal/start","operationId":"early","threadId":"t","action":{"type":"get"},"requestTimeoutMs":10000,"completionTimeoutMs":10000}));
    assert_eq!(桥.next()["type"], "goal/rejected");
    桥.send(
        json!({"type":"send","message":{"id":"init-client","method":"initialize","params":{}}}),
    );
    assert_eq!(
        桥.next()["message"],
        json!({"id":"init-client","result":{"ready":true}})
    );
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    assert_eq!(桥.next()["message"]["method"], "turn/started");
    let pid = 桥.next()["message"]["params"]["pid"].as_u64().unwrap();
    桥.send(运行目标("op", "t", json!({"type":"get"}), 0));
    let mut 开始 = false;
    let mut 审批 = false;
    let mut 完成 = false;
    let mut 普通响应 = false;
    let mut 通知数 = 0;
    let mut 停止拒绝 = false;
    let mut 已见轮次开始 = false;
    let mut 已见目标通知 = false;
    let mut 已见轮次完成 = false;
    let mut 已见派生轮次 = false;
    while !开始 || !审批 || !完成 || !普通响应 || !停止拒绝 {
        let 事件 = 桥.next();
        match 事件["type"].as_str() {
            Some("goal/started") => {
                assert_eq!(事件["operationId"], "op");
                assert_eq!(事件["threadId"], "t");
                开始 = true;
                std::thread::sleep(Duration::from_millis(250));
                桥.send(json!({"type":"goal/stop","operationId":"wrong","threadId":"t"}));
                桥.send(json!({"type":"send","message":{"id":2,"method":"test/first","params":{"threadId":"other"}}}));
            }
            Some("goal/rejected") if 事件["operationId"] == "wrong" => {
                停止拒绝 = true;
            }
            Some("upstream") if 事件["message"]["method"] == "thread/tokenUsage/updated" => {
                assert_eq!(事件["message"]["params"]["n"], 通知数);
                通知数 += 1;
            }
            Some("upstream")
                if 事件["message"]["method"] == "turn/started"
                    && 事件["message"]["params"]["turn"]["id"] == "goal-turn" =>
            {
                已见轮次开始 = true;
            }
            Some("upstream") if 事件["message"]["method"] == "thread/goal/updated" => {
                已见目标通知 = true;
            }
            Some("upstream") if 事件["message"]["method"] == "turn/completed" => {
                已见轮次完成 = true;
            }
            Some("goal/event") if 事件["event"]["type"] == "turnStarted" => {
                assert!(已见轮次开始, "原始轮次开始必须先于派生事件");
                assert_eq!(事件["event"]["turnId"], "goal-turn");
                已见派生轮次 = true;
            }
            Some("goal/event")
                if 事件["event"]["type"] == "changed"
                    && 事件["event"]["goal"]["status"] == "complete" =>
            {
                assert!(已见目标通知, "原始目标通知必须先于派生事件");
            }
            Some("upstream") if 事件["message"]["id"] == 2 => {
                assert_eq!(通知数, 32);
                assert_eq!(事件["message"]["result"], json!({"first":true}));
                普通响应 = true;
            }
            Some("upstream") if 事件["message"]["id"] == "goal-approval" => {
                assert!(!审批, "审批请求不得重复交付");
                桥.send(json!({"type":"send","message":{"id":"goal-approval","result":{"decision":"accept"}}}));
                审批 = true;
            }
            Some("goal/event") if 事件["event"]["type"] == "failure" => panic!("{事件}"),
            Some("goal/event") if 事件["event"]["type"] == "result" => {
                assert!(已见轮次开始, "轮次开始必须在 Goal 结果之前交付");
                assert!(
                    已见派生轮次 && 已见轮次完成,
                    "原始完成通知及轮次开始事件必须先于结果"
                );
                assert_eq!(事件["operationId"], "op");
                assert_eq!(事件["threadId"], "t");
                assert_eq!(事件["event"]["result"]["status"], "completed");
                assert_eq!(事件["event"]["result"]["turnId"], "goal-turn");
                完成 = true;
            }
            Some("error" | "goal/rejected") => panic!("{事件}"),
            _ => {}
        }
    }
    桥.send(json!({"type":"close"}));
    loop {
        let 帧 = 桥.next();
        assert_ne!(帧["type"], "error", "清理未知不能改写成功目标结果");
        if 帧["type"] == "cleanup" {
            assert_eq!(帧["status"], "unknown");
            break;
        }
        assert_ne!(帧["event"]["type"], "failure");
    }
    assert!(桥.child.wait().unwrap().success());
    #[cfg(windows)]
    assert!(
        !String::from_utf8_lossy(
            &Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
                .output()
                .unwrap()
                .stdout
        )
        .contains("fixture.exe")
    );
    #[cfg(unix)]
    assert!(
        !Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .unwrap()
            .success()
    );
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 目标设置和停止本地跟踪() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(运行目标(
        "set-op",
        "s",
        json!({"type":"set","objective":"my objective"}),
        10000,
    ));
    let mut 启动 = false;
    let mut 结果 = false;
    while !启动 || !结果 {
        let event = 桥.next();
        match event["type"].as_str() {
            Some("goal/started") => {
                assert_eq!(event["operationId"], "set-op");
                启动 = true;
            }
            Some("goal/event") if event["event"]["type"] == "result" => {
                assert_eq!(event["operationId"], "set-op");
                assert_eq!(event["event"]["result"]["status"], "failed");
                assert_eq!(
                    event["event"]["result"]["error"],
                    "Goal ended with status blocked"
                );
                结果 = true;
            }
            Some("error" | "goal/rejected") => panic!("{event}"),
            _ => {}
        }
    }
    桥.send(运行目标("stop-op", "t", json!({"type":"get"}), 10000));
    loop {
        let event = 桥.next();
        if event["type"] == "goal/started" {
            assert_eq!(event["operationId"], "stop-op");
            break;
        }
        assert_ne!(event["type"], "goal/rejected");
    }
    桥.send(json!({"type":"goal/stop","operationId":"stop-op","threadId":"t"}));
    loop {
        let event = 桥.next();
        if event["type"] == "goal/stopped" {
            assert_eq!(event["tracked"], true);
            break;
        }
        assert_ne!(event["type"], "goal/rejected");
    }
    桥.send(json!({"type":"send","message":{"id":9,"method":"thread/resume","params":{"threadId":"t"}}}));
    loop {
        let event = 桥.next();
        if event["message"]["id"] == 9 {
            assert_eq!(event["message"]["error"]["code"], -32000);
            break;
        }
    }
    桥.send(json!({"type":"close"}));
    assert!(桥.child.wait().unwrap().success());
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 原始通知先于目标终态且结果符合旧语义() {
    for (场景, 状态, 错误) in [
        ("paused-completed", "completed", None),
        ("paused-interrupted", "interrupted", Some("Goal paused")),
        (
            "paused-failed",
            "failed",
            Some("Turn failed while Goal was paused"),
        ),
        ("cleared", "interrupted", Some("Goal cleared")),
        ("blocked", "failed", Some("Goal ended with status blocked")),
        ("upstream-error", "error", Some("boom")),
    ] {
        let (mut 桥, dir) = 启动();
        桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
        assert_eq!(桥.next()["message"]["id"], 1);
        桥.send(json!({"type":"send","message":{"method":"initialized"}}));
        桥.next();
        桥.next();
        桥.send(运行目标("op", "t", json!({"type":"get"}), 0));
        let (mut 启动, mut 审批) = (false, false);
        while !启动 || !审批 {
            let event = 桥.next();
            if event["type"] == "goal/started" {
                启动 = true;
            }
            if event["type"] == "upstream" && event["message"]["id"] == "goal-approval" {
                审批 = true;
            }
            assert_ne!(event["type"], "goal/rejected");
        }
        桥.send(
            json!({"type":"send","message":{"id":"goal-approval","result":{"scenario":场景}}}),
        );
        let (mut 原始开始, mut 派生开始, mut 原始目标, mut 原始完成) = (false, false, false, false);
        loop {
            let event = 桥.next();
            if event["type"] == "upstream" {
                match event["message"]["method"].as_str() {
                    Some("turn/started") => 原始开始 = true,
                    Some("thread/goal/updated" | "thread/goal/cleared" | "error") => {
                        原始目标 = true
                    }
                    Some("turn/completed") => 原始完成 = true,
                    _ => {}
                }
            }
            if event["type"] != "goal/event" {
                continue;
            }
            match event["event"]["type"].as_str() {
                Some("turnStarted") => {
                    assert!(原始开始, "{场景}");
                    派生开始 = true;
                }
                Some("changed") if event["event"]["source"] == "notification" => {
                    assert!(原始目标, "{场景}")
                }
                Some("result") => {
                    assert!(原始开始 && 派生开始 && 原始目标, "{场景}");
                    if 场景 != "cleared" {
                        assert!(原始完成, "{场景}");
                    }
                    let result = &event["event"]["result"];
                    assert_eq!(result["threadId"], "t");
                    assert_eq!(result["turnId"], "scenario-turn");
                    assert_eq!(result["status"], 状态);
                    assert_eq!(result.get("error").and_then(Value::as_str), 错误);
                    assert!(result["durationMs"].is_u64());
                    break;
                }
                Some("upstreamError") => {
                    assert_eq!(场景, "upstream-error");
                    assert!(原始开始 && 派生开始 && 原始目标);
                    assert_eq!(event["event"]["message"], "boom");
                    assert_eq!(event["event"]["code"], "CODEX_THREAD_GOAL_FAILED");
                    assert!(event["event"].get("result").is_none());
                    break;
                }
                Some("failure") => panic!("{场景}: {event}"),
                _ => {}
            }
        }
        桥.send(json!({"type":"close"}));
        assert!(桥.child.wait().unwrap().success());
        drop(桥);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn 可重试错误保留参数且仅转发当前线程当前轮次() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.send(运行目标("op", "t", json!({"type":"get"}), 0));
    loop {
        let 事件 = 桥.next();
        assert_ne!(事件["type"], "goal/rejected");
        if 事件["type"] == "goal/event" && 事件["event"]["type"] == "changed" {
            break;
        }
    }
    桥.send(json!({"type":"send","message":{"id":"goal-approval","result":{"scenario":"retry-errors"}}}));
    let mut 原始错误 = Vec::new();
    let mut 回调参数 = Vec::new();
    loop {
        let 事件 = 桥.next();
        if 事件["type"] == "upstream" && 事件["message"]["method"] == "error" {
            原始错误.push(事件["message"]["params"].clone());
        }
        if 事件["type"] != "goal/event" {
            continue;
        }
        match 事件["event"]["type"].as_str() {
            Some("retryableError") => {
                assert_eq!(事件["operationId"], "op");
                assert_eq!(事件["threadId"], "t");
                let 参数 = 事件["event"]["params"].clone();
                assert_eq!(原始错误.last(), Some(&参数));
                回调参数.push(参数);
            }
            Some("result") => break,
            Some("failure" | "upstreamError") => panic!("意外终止: {事件}"),
            _ => {}
        }
    }
    assert_eq!(原始错误.len(), 3);
    assert_eq!(回调参数.len(), 1);
    assert_eq!(
        回调参数[0],
        json!({"threadId":"t","turnId":"current","willRetry":true,"error":{"message":"accepted","codexErrorInfo":{"kind":"network"}},"extra":{"attempt":2}})
    );
    桥.send(json!({"type":"close"}));
    assert!(桥.child.wait().unwrap().success());
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 目标完成超时通过桥接保留稳定错误码() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.send(运行目标("timeout-op", "t", json!({"type":"get"}), 300));
    loop {
        let 事件 = 桥.next();
        assert_ne!(事件["type"], "goal/rejected");
        if 事件["type"] == "goal/event" && 事件["event"]["type"] == "failure" {
            assert_eq!(事件["operationId"], "timeout-op");
            assert_eq!(事件["event"]["code"], "CODEX_THREAD_GOAL_TIMEOUT");
            break;
        }
    }
    桥.send(json!({"type":"close"}));
    assert!(桥.child.wait().unwrap().success());
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 缺失及上游拒绝按稳定错误码报告且不泄露远端错误() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    for (线程, 代码) in [
        ("missing-thread", "CODEX_THREAD_GOAL_MISSING"),
        ("rejected-thread", "CODEX_THREAD_GOAL_FAILED"),
    ] {
        桥.send(运行目标(线程, 线程, json!({"type":"get"}), 0));
        loop {
            let 事件 = 桥.next();
            assert_ne!(事件["type"], "goal/rejected");
            assert!(!事件.to_string().contains("test-secret-token"));
            if 事件["type"] == "goal/event" && 事件["event"]["type"] == "failure" {
                assert_eq!(事件["operationId"], 线程);
                assert_eq!(事件["event"]["code"], 代码);
                break;
            }
        }
    }
    桥.send(json!({"type":"close"}));
    assert!(桥.child.wait().unwrap().success());
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

fn 恢复命令(操作: &str, 线程: &str) -> Value {
    json!({"type":"goal/resume","operationId":操作,"threadId":线程,"model":"m","modelProvider":"p","reasoningEffort":"high","resumeParams":{},"requestTimeoutMs":10000,"completionTimeoutMs":0})
}

fn 启动待审批恢复(桥: &mut 桥接) -> Value {
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(恢复命令("recover-op", "resume-target"));
    let 开始 = 桥.next();
    assert_eq!(开始["type"], "goal/started", "{开始}");
    开始
}

#[test]
fn 恢复请求期间透传审批并先输出水位内事件() {
    let (mut 桥, dir) = 启动();
    let 开始 = 启动待审批恢复(&mut 桥);
    let (mut 原始开始, mut 派生开始) = (false, false);
    loop {
        let 帧 = 桥.next();
        if 帧["message"]["method"] == "turn/started"
            && 帧["message"]["params"]["threadId"] == "resume-target"
        {
            原始开始 = true;
        }
        if 帧["type"] == "goal/event" && 帧["event"]["type"] == "turnStarted" {
            assert!(原始开始);
            assert_eq!(帧["generation"], 开始["generation"]);
            派生开始 = true;
        }
        if 帧["message"]["id"] == "resume-approval" {
            assert!(原始开始 && 派生开始);
            桥.send(json!({"type":"send","message":{"id":"resume-approval","result":{"decision":"accept"}}}));
            break;
        }
    }
    loop {
        let 帧 = 桥.next();
        assert_ne!(帧["type"], "goal/rejected", "{帧}");
        assert_ne!(帧["event"]["type"], "upstreamError", "{帧}");
        if 帧["message"]["method"] == "fixture/resumed" {
            break;
        }
    }
    桥.send(json!({"type":"send","message":{"id":9,"method":"test/resume-finish","params":{"threadId":"other"}}}));
    loop {
        let 帧 = 桥.next();
        if 帧["type"] == "goal/event" && 帧["event"]["type"] == "result" {
            assert_eq!(帧["generation"], 开始["generation"]);
            break;
        }
    }
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 恢复租约失权中断等待并隔离迟到响应() {
    恢复中断并隔离迟到响应(false);
}

#[test]
fn 停止恢复跟踪中断等待并隔离迟到响应() {
    恢复中断并隔离迟到响应(true);
}

fn 恢复中断并隔离迟到响应(停止: bool) {
    use sha2::{Digest, Sha256};
    let (mut 桥, dir) = 启动();
    let 开始 = 启动待审批恢复(&mut 桥);
    loop {
        if 桥.next()["message"]["id"] == "resume-approval" {
            break;
        }
    }
    if 停止 {
        桥.send(json!({"type":"goal/stop","operationId":"recover-op","threadId":"resume-target"}));
        loop {
            let 帧 = 桥.next();
            if 帧["type"] == "goal/stopped" {
                assert_eq!(帧["tracked"], true);
                break;
            }
        }
    } else {
        let lock = dir.join(format!(
            "twinny-goal-running-{:x}.locktarget.lock",
            Sha256::digest(b"resume-target")
        ));
        std::fs::set_times(
            lock,
            std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH),
        )
        .unwrap();
        loop {
            let 帧 = 桥.next();
            if 帧["type"] == "goal/event"
                && 帧["event"]["code"] == "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"
            {
                assert_eq!(帧["generation"], 开始["generation"]);
                break;
            }
        }
    }
    assert!(twinny_core::codex::goal_unknown_store::is_blocked(&dir, "resume-target").unwrap());
    桥.send(
        json!({"type":"send","message":{"id":"resume-approval","result":{"decision":"accept"}}}),
    );
    桥.send(json!({"type":"send","message":{"id":97,"method":"test/stderr"}}));
    loop {
        let 帧 = 桥.next();
        assert_ne!(帧["message"]["method"], "fixture/resumed", "{帧}");
        assert!(
            !(帧["type"] == "goal/event" && 帧["operationId"] == "recover-op"),
            "{帧}"
        );
        if 帧["message"]["id"] == 97 {
            break;
        }
    }
    if 停止 {
        use twinny_core::codex::goal_resume_lock::{目标租约, 锁范围};
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let 截止 = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(租约) = 目标租约::获取(&dir, 锁范围::恢复, "resume-target") {
                drop(租约);
                break;
            }
            assert!(
                std::time::Instant::now() < 截止,
                "恢复事务结束后恢复锁仍被持有"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(twinny_core::codex::goal_unknown_store::is_blocked(&dir, "resume-target").unwrap());
    }
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 恢复命令拒绝错误参数并返回稳定缺失码() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    let mut 错误 = 恢复命令("invalid", "missing-thread");
    错误["resumeParams"] = json!({"threadId":"other"});
    桥.send(错误);
    let 拒绝 = 桥.next();
    assert_eq!(拒绝["type"], "goal/rejected");
    assert_eq!(拒绝["operationId"], "invalid");
    assert!(!twinny_core::codex::goal_unknown_store::is_blocked(&dir, "missing-thread").unwrap());
    桥.send(恢复命令("missing", "missing-thread"));
    assert_eq!(桥.next()["type"], "goal/started");
    loop {
        let 帧 = 桥.next();
        if 帧["type"] == "goal/event"
            && (帧["event"]["type"] == "failure" || 帧["event"]["type"] == "upstreamError")
        {
            assert_eq!(帧["operationId"], "missing");
            assert_eq!(帧["event"]["code"], "CODEX_THREAD_GOAL_MISSING");
            assert_eq!(帧["event"]["outcomeUnknown"], true);
            break;
        }
    }
    assert!(twinny_core::codex::goal_unknown_store::is_blocked(&dir, "missing-thread").unwrap());
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 恢复控制命令在迁移前均被拒绝() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], 1);
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.next();
    桥.next();
    桥.send(json!({"type":"goal/start","operationId":"recover","threadId":"recover-thread","action":{"type":"recover"},"requestTimeoutMs":10000,"completionTimeoutMs":0}));
    assert_eq!(桥.next()["type"], "goal/rejected");
    for command in [
        json!({"type":"goal/recoveryRequest","requestId":"get","operationId":"recover","threadId":"recover-thread","method":"thread/goal/get","params":{"threadId":"recover-thread"},"requestTimeoutMs":10000}),
        json!({"type":"goal/recoveryBegin","requestId":"begin","operationId":"recover","threadId":"recover-thread"}),
        json!({"type":"goal/recoveryReady","requestId":"ready","operationId":"recover","threadId":"recover-thread"}),
        json!({"type":"goal/recoveryLeaseLost","requestId":"lost","operationId":"recover","threadId":"recover-thread"}),
    ] {
        let request_id = command["requestId"].clone();
        桥.send(command);
        let response = 桥.next();
        assert_eq!(response["type"], "goal/recoveryResponse");
        assert_eq!(response["requestId"], request_id);
        assert_eq!(response["error"]["code"], "GOAL_RECOVERY_UNAVAILABLE");
    }
    桥.send(json!({"type":"send","message":{"id":44,"method":"thread/resume","params":{"threadId":"t"}}}));
    assert_eq!(桥.next()["message"]["result"]["thread"]["id"], "t");
    桥.send(json!({"type":"close"}));
    let _ = 桥.child.wait();
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 输出持续阻塞时关闭连接且不无限积压() {
    let (mut 桥, dir) = 启动配置(false, Duration::from_secs(20), true);
    桥.send(json!({"type":"send","message":{"method":"test/flood"}}));
    let 截止 = std::time::Instant::now() + Duration::from_secs(18);
    let 状态 = loop {
        if let Some(status) = 桥.child.try_wait().unwrap() {
            break status;
        }
        assert!(std::time::Instant::now() < 截止, "桥接未在超时内结束");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(!状态.success());
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 初始化失败保留原始错误并拒绝目标() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":"client-init","method":"initialize","params":{"mode":"fail-init"}}}));
    let 回应 = 桥.next();
    assert_eq!(回应["message"]["id"], "client-init");
    assert_eq!(回应["message"]["error"]["message"], "init failed");
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.send(运行目标("op", "t", json!({"type":"get"}), 0));
    loop {
        let 事件 = 桥.next();
        if 事件["type"] == "goal/rejected" {
            assert_eq!(事件["message"], "connection is not initialized");
            break;
        }
    }
    桥.send(json!({"type":"close"}));
    assert!(桥.child.wait().unwrap().success());
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 活动目标在进程退出或主动关闭时收到失败() {
    for 主动关闭 in [false, true] {
        let (mut 桥, dir) = 启动();
        桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{}}}));
        assert_eq!(桥.next()["message"]["id"], 1);
        桥.send(json!({"type":"send","message":{"method":"initialized"}}));
        桥.send(运行目标("op", "t", json!({"type":"get"}), 0));
        loop {
            let 事件 = 桥.next();
            if 事件["type"] == "goal/event" && 事件["event"]["type"] == "changed" {
                break;
            }
        }
        if 主动关闭 {
            桥.send(json!({"type":"close"}));
        } else {
            桥.send(json!({"type":"send","message":{"id":9,"method":"test/exit","params":{"threadId":"other"}}}));
        }
        let mut 失败 = false;
        let mut 退出码 = None;
        while let Ok(事件) = 桥.lines.recv_timeout(Duration::from_secs(15)) {
            if 事件["type"] == "goal/event" && 事件["event"]["type"] == "failure" {
                assert_eq!(事件["operationId"], "op");
                assert_eq!(事件["event"]["code"], "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN");
                失败 = true;
            }
            if 事件["type"] == "exit" {
                退出码 = 事件["code"].as_i64();
            }
        }
        let 状态 = 桥.child.wait().unwrap();
        assert!(失败, "活动 Goal 的失败事件丢失");
        if !主动关闭 {
            assert_eq!(退出码, Some(7));
        }
        assert_eq!(状态.success(), 主动关闭);
        drop(桥);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn 标准错误与协议响应均被转发() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":4,"method":"test/stderr"}}));
    let (mut 标准错误, mut 响应) = (false, false);
    while !标准错误 || !响应 {
        let 事件 = 桥.next();
        标准错误 |= 事件["type"] == "stderr"
            && 事件["message"]
                .as_str()
                .is_some_and(|s| s.contains("fixture stderr"));
        响应 |= 事件["type"] == "upstream" && 事件["message"]["result"] == "stderr-written";
    }
    桥.send(json!({"type":"close"}));
    assert!(桥.child.wait().unwrap().success());
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 非法输入关闭桥接() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":null}));
    assert_eq!(桥.next()["type"], "error");
    assert!(!桥.child.wait().unwrap().success());
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 上游退出前结果和状态可见() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":9,"method":"test/exit"}}));
    assert_eq!(桥.next()["message"]["result"], "before-exit");
    let 退出 = 桥.next();
    assert_eq!(退出["type"], "exit");
    assert_eq!(退出["code"], 7);
    assert_eq!(桥.next()["type"], "error");
    assert_eq!(
        桥.next(),
        json!({"type":"cleanup","status":"unknown","code":"PROCESS_CLEANUP_UNKNOWN"})
    );
    assert!(!桥.child.wait().unwrap().success());
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 目标完成后自然退出保留结果与真实退出再报告清理() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":"init","method":"initialize","params":{}}}));
    assert_eq!(桥.next()["message"]["id"], "init");
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    assert_eq!(桥.next()["message"]["method"], "turn/started");
    assert_eq!(桥.next()["message"]["method"], "test/pid");
    桥.send(运行目标("op", "t", json!({"type":"get"}), 0));
    loop {
        let 帧 = 桥.next();
        if 帧["message"]["id"] == "goal-approval" {
            桥.send(json!({"type":"send","message":{"id":"goal-approval","result":{"decision":"accept"}}}));
        }
        assert_ne!(帧["event"]["type"], "failure");
        if 帧["event"]["type"] == "result" {
            assert_eq!(帧["event"]["result"]["status"], "completed");
            break;
        }
    }
    桥.send(json!({"type":"send","message":{"id":9,"method":"test/exit"}}));
    assert_eq!(桥.next()["message"]["result"], "before-exit");
    let 退出 = 桥.next();
    assert_eq!(退出, json!({"type":"exit","code":7}));
    assert_eq!(桥.next()["type"], "error");
    assert_eq!(
        桥.next(),
        json!({"type":"cleanup","status":"unknown","code":"PROCESS_CLEANUP_UNKNOWN"})
    );
    assert!(!桥.child.wait().unwrap().success());
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 显式关闭报告清理未知且不伪造退出() {
    let (mut 桥, dir) = 启动();
    桥.send(json!({"type":"send","message":{"id":9,"method":"test/first"}}));
    for _ in 0..32 {
        assert_eq!(桥.next()["message"]["method"], "thread/tokenUsage/updated");
    }
    assert_eq!(桥.next()["message"]["result"]["first"], true);
    桥.send(json!({"type":"close"}));
    let 帧 = 桥.next();
    assert_eq!(
        帧,
        json!({"type":"cleanup","status":"unknown","code":"PROCESS_CLEANUP_UNKNOWN"})
    );
    assert!(桥.child.wait().unwrap().success());
    assert!(桥.lines.recv_timeout(Duration::from_secs(1)).is_err());
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 超大输入关闭桥接() {
    let (mut 桥, dir) = 启动();
    let _ = 桥.input.write_all(&vec![b'x'; 8 * 1024 * 1024 + 1]);
    assert_eq!(桥.next()["message"], "input line too large");
    assert!(!桥.child.wait().unwrap().success());
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "需要通过 TWINNY_TEST_CODEX 指定官方 Codex 可执行文件"]
fn 官方服务隔离握手() {
    let dir = std::env::temp_dir().join(format!(
        "twinny-bridge-live-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let home = dir.join("codex-home");
    std::fs::create_dir(&home).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_twinny-app-server-bridge"))
        .arg("--codex")
        .arg(std::env::var_os("TWINNY_TEST_CODEX").expect("TWINNY_TEST_CODEX"))
        .arg("--cwd")
        .arg(&dir)
        .arg("--codex-home")
        .arg(&home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let input = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if let Ok(value) = serde_json::from_str(&line)
                && tx.send(value).is_err()
            {
                break;
            }
        }
    });
    let mut 桥 = 桥接 {
        child,
        input,
        lines,
    };
    桥.send(json!({"type":"send","message":{"id":1,"method":"initialize","params":{"clientInfo":{"name":"twinny-bridge-test","version":"0.1.0"},"capabilities":{"experimentalApi":true}}}}));
    loop {
        let event = 桥.next();
        assert_ne!(event["type"], "error");
        if event["message"]["id"] == 1 {
            assert!(event["message"].get("result").is_some());
            break;
        }
    }
    桥.send(json!({"type":"send","message":{"method":"initialized"}}));
    桥.send(json!({"type":"send","message":{"id":2,"method":"model/list","params":{}}}));
    loop {
        let event = 桥.next();
        assert_ne!(event["type"], "error");
        if event["message"]["id"] == 2 {
            assert!(event["message"].get("result").is_some());
            break;
        }
    }
    桥.send(
        json!({"type":"send","message":{"id":3,"method":"thread/start","params":{"cwd":dir}}}),
    );
    let (线程, 模型, 供应商) = loop {
        let event = 桥.next();
        assert_ne!(event["type"], "error");
        if event["message"]["id"] == 3 {
            let result = &event["message"]["result"];
            break (
                result["thread"]["id"]
                    .as_str()
                    .expect("thread ID")
                    .to_owned(),
                result["model"].as_str().expect("thread model").to_owned(),
                result["modelProvider"]
                    .as_str()
                    .expect("thread model provider")
                    .to_owned(),
            );
        }
    };
    桥.send(json!({"type":"send","message":{"id":4,"method":"thread/goal/get","params":{"threadId":线程}}}));
    loop {
        let event = 桥.next();
        assert_ne!(event["type"], "error");
        if event["type"] == "upstream" && event["message"]["id"] == 4 {
            assert!(
                event["message"].get("error").is_none(),
                "Goal 查询失败: {event}"
            );
            assert_eq!(
                event["message"].pointer("/result/goal"),
                Some(&Value::Null),
                "新线程应无 Goal: {event}"
            );
            break;
        }
    }
    桥.send(json!({"type":"send","message":{"id":5,"method":"thread/resume","params":{"threadId":线程,"model":模型,"modelProvider":供应商}}}));
    let 可恢复 = loop {
        let event = 桥.next();
        if event["message"]["id"] == 5 {
            if let Some(error) = event["message"].get("error") {
                assert_eq!(error["code"], -32600, "unexpected resume error: {error}");
                assert!(
                    error["message"]
                        .as_str()
                        .unwrap_or("")
                        .contains("no rollout found")
                );
                break false;
            }
            break true;
        }
    };
    桥.send(json!({"type":"goal/run","operationId":"live-get","threadId":线程,"action":{"type":"get"},"requestTimeoutMs":10000,"completionTimeoutMs":10000,"resumeParams":{"threadId":线程,"model":模型,"modelProvider":供应商},"settingsParams":{"threadId":线程,"collaborationMode":{"mode":"default","settings":{"model":模型,"reasoning_effort":null}}},"model":模型,"modelProvider":供应商,"reasoningEffort":null}));
    let mut 已启动 = false;
    loop {
        let event = 桥.next();
        assert_ne!(event["type"], "error");
        assert_ne!(event["type"], "goal/rejected");
        if event["type"] == "goal/started" {
            已启动 = true;
        }
        if event["type"] == "goal/event" && event["event"]["type"] == "upstreamError" {
            assert!(
                已启动 && !可恢复,
                "unexpected Goal preparation failure: {event}"
            );
            assert_eq!(event["event"]["code"], "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN");
            assert!(twinny_core::codex::goal_unknown_store::is_blocked(&home, &线程).unwrap());
            break;
        }
        if event["type"] == "goal/event" && event["event"]["type"] == "failure" {
            assert!(已启动 && 可恢复);
            assert_eq!(event["operationId"], "live-get");
            assert_eq!(
                event["event"]["code"], "CODEX_THREAD_GOAL_MISSING",
                "Goal 查询未返回预期的缺失结果: {event}"
            );
            break;
        }
    }
    桥.send(json!({"type":"close"}));
    assert!(桥.child.wait().unwrap().success());
    drop(桥);
    std::fs::remove_dir_all(dir).unwrap();
}
