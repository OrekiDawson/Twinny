#![forbid(unsafe_code)]

//! 双向 JSONL：输入 `send` 包含原始 `message`，`close` 结束并回收进程；
//! 输出 `upstream` 按上游读取顺序保留完整消息，`stderr`、`exit` 和 `error`
//! 报告进程状态，`cleanup` 独立报告进程树回收状态，不表示写屏障或租约安全。
//! 写入 stdin 不表示请求已执行或已确认；客户端须处理未知结果。
//! `goal/start` 和 `goal/stop` 只管理本地跟踪；`goal/event` 交付派生事件。
//! 初始化由客户端负责；恢复流程、真实审批和生产调用链尚未验收。
//! 客户端须持续消费输出，超限或断开时会话失败并回收，不丢弃消息后继续运行。

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use twinny_core::codex::app_server::{AppServerEvent, AppServerProcess};
use twinny_core::codex::connection::{Codex连接, 连接错误};
use twinny_core::codex::goal_controller::{
    恢复本地操作, 恢复本地结果未知, 恢复请求错误, 本地结果未知, 目标启动参数, 目标控制事件,
    目标控制器, 目标操作, 目标更新来源, 运行租约失权通知,
};
use twinny_core::codex::goal_resume::{
    恢复响应顺序, 恢复资源, 恢复错误 as 资源错误
};
use twinny_core::codex::goal_resume_lock::目标租约;
use twinny_core::process::{CleanupReport, TreeCleanup};

const 行上限: usize = 8 * 1024 * 1024;
const 队列上限: usize = 8;
const 输出条数上限: usize = 128;
const 输出字节上限: usize = 16 * 1024 * 1024;
const 写入超时: Duration = Duration::from_secs(10);
// 仅在运行循环观察到 stdout 停滞时使用；其他失败保留通用非零退出码。
const 输出停滞退出码: i32 = 2;
const 清理等待上限: Duration = Duration::from_secs(25);
const 原始请求上限: usize = 32;
// 对已提交恢复参数的两份 JSON 对象及容器开销保守计量。
const 恢复请求字节上限: usize = 16 * 1024 * 1024;
const 最大安全票据: u64 = 9_007_199_254_740_991;

// serde_json::Value 的节点开销可能远大于序列化字节数；包括容器冗余容量。
fn 恢复值占用(值: &Value) -> usize {
    let 基础 = std::mem::size_of::<Value>() + 64;
    match 值 {
        Value::String(s) => 基础.saturating_add(s.capacity()),
        Value::Array(a) => a.iter().fold(
            基础.saturating_add(
                a.capacity()
                    .saturating_sub(a.len())
                    .saturating_mul(std::mem::size_of::<Value>()),
            ),
            |总, 值| 总.saturating_add(恢复值占用(值)),
        ),
        Value::Object(o) => o.iter().fold(基础, |总, (键, 值)| {
            总.saturating_add(键.capacity())
                .saturating_add(64)
                .saturating_add(恢复值占用(值))
        }),
        _ => 基础,
    }
}

fn 恢复请求占用(消息: &Value) -> usize {
    恢复值占用(消息).saturating_mul(2)
}

fn 新票据(值: &Value, 最大已用: u64) -> Option<u64> {
    值.as_u64().filter(|n| *n > 最大已用 && *n <= 最大安全票据)
}

fn 输出停滞原因(
    通知: Result<(), oneshot::error::RecvError>, 已确认: &mut bool
) -> String {
    match 通知 {
        Ok(()) => {
            *已确认 = true;
            "output write stalled".to_owned()
        }
        Err(_) => "output watchdog unavailable".to_owned(),
    }
}

#[derive(Default)]
struct 输出状态 {
    已结束: bool,
    已确认停滞: bool,
}

fn 恢复响应可交付(
    令牌: Option<u64>,
    有屏障: bool,
    已消费: &HashSet<u64>,
    事件已排空: bool,
) -> bool {
    if 有屏障 {
        令牌.is_some_and(|令牌| 已消费.contains(&令牌))
    } else {
        事件已排空
    }
}

struct 配置 {
    codex: PathBuf,
    cwd: PathBuf,
    home: Option<PathBuf>,
    hook: Option<String>,
}

fn 解析参数() -> Result<配置, String> {
    let mut 参数 = std::env::args_os().skip(1);
    let (mut codex, mut cwd, mut home, mut hook) = (None, None, None, None);
    while let Some(键) = 参数.next() {
        let 值 = 参数.next().ok_or("missing option value")?;
        match 键.to_str() {
            Some("--codex") if codex.is_none() => codex = Some(PathBuf::from(值)),
            Some("--cwd") if cwd.is_none() => cwd = Some(PathBuf::from(值)),
            Some("--codex-home") if home.is_none() => home = Some(PathBuf::from(值)),
            Some("--bash-hook") if hook.is_none() => {
                hook = Some(值.into_string().map_err(|_| "invalid hook encoding")?)
            }
            _ => return Err("unknown or duplicate option".into()),
        }
    }
    Ok(配置 {
        codex: codex.ok_or("missing --codex")?,
        cwd: cwd.ok_or("missing --cwd")?,
        home,
        hook,
    })
}

// 单独的阻塞线程允许调用方关闭管道或停止读取时，异步运行时仍能回收子进程。
fn 输入线程(发送: mpsc::Sender<Result<Value, &'static str>>) {
    std::thread::spawn(move || {
        let mut 输入 = BufReader::new(io::stdin().lock());
        loop {
            let mut 行 = Vec::new();
            let 读取 = (&mut 输入)
                .take((行上限 + 1) as u64)
                .read_until(b'\n', &mut 行);
            let 消息 = match 读取 {
                Ok(0) => break,
                Ok(_) if 行.len() > 行上限 => Err("input line too large"),
                Ok(_) if 行.last() != Some(&b'\n') => Err("incomplete input line"),
                Ok(_) => serde_json::from_slice(&行).map_err(|_| "invalid input JSON"),
                Err(_) => Err("input read failed"),
            };
            let 失败 = 消息.is_err();
            if 发送.blocking_send(消息).is_err() || 失败 {
                break;
            }
        }
    });
}

fn 输出线程(
    mut 接收: mpsc::Receiver<Vec<u8>>,
    完成: oneshot::Sender<Result<(), ()>>,
    字节: Arc<AtomicUsize>,
    进度: Arc<Mutex<Option<Instant>>>,
) {
    std::thread::spawn(move || {
        let mut 输出 = io::stdout().lock();
        let 结果 = (|| -> io::Result<()> {
            while let Some(行) = 接收.blocking_recv() {
                *进度.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                for 数据 in [&行[..], &b"\n"[..]] {
                    let mut 剩余 = 数据;
                    while !剩余.is_empty() {
                        match 输出.write(剩余) {
                            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                            Ok(n) => {
                                剩余 = &剩余[n..];
                                *进度.lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some(Instant::now());
                            }
                            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                            Err(e) => return Err(e),
                        }
                    }
                }
                输出.flush()?;
                *进度.lock().unwrap_or_else(|e| e.into_inner()) = None;
                字节.fetch_sub(行.len(), Ordering::AcqRel);
            }
            Ok(())
        })();
        let _ = 完成.send(结果.map_err(|_| ()));
    });
}

fn 输出(
    发送: &mpsc::Sender<Vec<u8>>,
    字节: &AtomicUsize,
    消息: Value,
) -> Result<(), &'static str> {
    let 行 = serde_json::to_vec(&消息).map_err(|_| "output encoding failed")?;
    let 大小 = 行.len();
    let mut 当前 = 字节.load(Ordering::Acquire);
    loop {
        let 新值 = 当前
            .checked_add(大小)
            .filter(|n| *n <= 输出字节上限)
            .ok_or("output backlog too large")?;
        match 字节.compare_exchange_weak(当前, 新值, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => break,
            Err(值) => 当前 = 值,
        }
    }
    if 发送.try_send(行).is_err() {
        字节.fetch_sub(大小, Ordering::AcqRel);
        return Err("output unavailable or backlog full");
    }
    Ok(())
}

fn 解析目标参数(消息: &Value) -> Result<目标启动参数, String> {
    let 对象 = 消息.as_object().ok_or("invalid goal command")?;
    if 对象.len() != 6 {
        return Err("invalid goal command".into());
    }
    let 字符串 = |键: &str| {
        对象
            .get(键)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| format!("invalid {键}"))
    };
    let 操作 = 字符串("operationId")?;
    let 线程 = 字符串("threadId")?;
    let 动作 = 对象
        .get("action")
        .and_then(Value::as_object)
        .ok_or("invalid action")?;
    let 动作 = match 动作.get("type").and_then(Value::as_str) {
        Some("get") if 动作.len() == 1 => 目标操作::获取,
        Some("recover") if 动作.len() == 1 => 目标操作::恢复跟踪,
        Some("set") if 动作.len() == 2 => 目标操作::设置 {
            objective: 动作
                .get("objective")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or("invalid objective")?
                .to_owned(),
        },
        _ => return Err("invalid action".into()),
    };
    let 超时 = |键: &str| {
        对象
            .get(键)
            .and_then(Value::as_u64)
            .filter(|n| *n > 0)
            .map(Duration::from_millis)
            .ok_or_else(|| format!("invalid {键}"))
    };
    Ok(目标启动参数 {
        操作,
        线程,
        动作,
        请求超时: 超时("requestTimeoutMs")?,
        完成超时: 对象
            .get("completionTimeoutMs")
            .and_then(Value::as_u64)
            .map(Duration::from_millis)
            .ok_or("invalid completionTimeoutMs")?,
    })
}

fn 转换目标事件(
    事件: 目标控制事件, 用时: Option<Duration>
) -> (String, String, bool, Value) {
    match 事件 {
        目标控制事件::轮次开始 {
            操作, 线程, 轮次
        } => (
            线程,
            操作,
            false,
            json!({"type":"turnStarted","turnId":轮次}),
        ),
        目标控制事件::目标变化 {
            操作,
            线程,
            目标,
            已清除,
            来源,
            轮次,
        } => (
            线程,
            操作,
            false,
            json!({"type":"changed","goal":目标,"cleared":已清除,"source":match 来源 { 目标更新来源::通知 => "notification", 目标更新来源::快照 => "snapshot" },"turnId":轮次}),
        ),
        目标控制事件::消息 {
            操作,
            线程,
            标识,
            内容,
            阶段,
        } => (
            线程,
            操作,
            false,
            json!({"type":"message","itemId":标识,"text":内容,"phase":阶段}),
        ),
        目标控制事件::结果 {
            操作,
            线程,
            状态,
            轮次,
            轮次状态,
            目标,
            文本,
        } => {
            let (结果状态, 错误) = match (状态.as_str(), 轮次状态.as_deref()) {
                ("complete", _) => ("completed", None),
                ("cleared", _) => ("interrupted", Some("Goal cleared".to_owned())),
                ("paused", Some("interrupted")) => ("interrupted", Some("Goal paused".to_owned())),
                ("paused", Some("completed")) => ("completed", None),
                ("paused", Some("failed")) => (
                    "failed",
                    Some("Turn failed while Goal was paused".to_owned()),
                ),
                ("paused", _) => (
                    "failed",
                    Some("Paused Goal turn status is unknown".to_owned()),
                ),
                ("blocked" | "usageLimited" | "budgetLimited", _) => {
                    ("failed", Some(format!("Goal ended with status {状态}")))
                }
                _ => {
                    return (
                        线程,
                        操作,
                        true,
                        json!({"type":"failure","message":"Unknown Goal terminal status"}),
                    );
                }
            };
            let mut 结果 = json!({"threadId":线程,"text":文本,"status":结果状态});
            if let Some(轮次) = &轮次 {
                结果["turnId"] = json!(轮次);
            }
            if let Some(错误) = 错误 {
                结果["error"] = json!(错误);
            }
            if let Some(用时) = 用时 {
                结果["durationMs"] = json!(u64::try_from(用时.as_millis()).unwrap_or(u64::MAX));
            }
            (
                线程,
                操作,
                true,
                json!({"type":"result","result":结果,"goalStatus":状态,"turnStatus":轮次状态,"goal":目标}),
            )
        }
        目标控制事件::失败 {
            操作,
            线程,
            代码,
            原因,
        } => (
            线程,
            操作,
            true,
            json!({"type":"failure","code":代码.as_str(),"message":原因}),
        ),
        目标控制事件::可重试错误 {
            操作, 线程, 参数
        } => (
            线程,
            操作,
            false,
            json!({"type":"retryableError","params":参数}),
        ),
        目标控制事件::上游错误 {
            操作, 线程, 参数
        } => {
            let 消息 = 参数
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| 参数.pointer("/error/message").and_then(Value::as_str))
                .or_else(|| 参数.get("additionalDetails").and_then(Value::as_str))
                .or_else(|| 参数.get("additional_details").and_then(Value::as_str))
                .unwrap_or("Codex app-server reported an error");
            (
                线程,
                操作,
                true,
                json!({"type":"upstreamError","code":"CODEX_THREAD_GOAL_FAILED","message":消息,"params":参数}),
            )
        }
        目标控制事件::响应水位已应用 { .. }
        | 目标控制事件::恢复响应屏障 { .. }
        | 目标控制事件::恢复本地事件屏障 { .. } => {
            unreachable!("水位通知单独处理")
        }
        目标控制事件::上游 { .. } | 目标控制事件::服务端请求 { .. } => {
            unreachable!("上游事件单独转发")
        }
    }
}

struct 跟踪 {
    操作: String,
    开始: Instant,
    代次: u64,
    本地已报告: bool,
    运行失权已报告: bool,
}

fn 转发本地通知(
    通知: 本地结果未知,
    活动: &mut HashMap<String, 跟踪>,
    输出队列: &mpsc::Sender<Vec<u8>>,
    字节: &AtomicUsize,
) -> Result<(), &'static str> {
    if let Some(项) = 活动.get_mut(&通知.线程)
        && 项.操作 == 通知.操作
        && 项.代次 == 通知.代次
        && !项.本地已报告
    {
        输出(
            输出队列,
            字节,
            json!({"type":"goal/localOutcomeUnknown", "operationId":通知.操作,
            "threadId":通知.线程, "generation":通知.代次.to_string(), "code":"CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"}),
        )?;
        项.本地已报告 = true;
    }
    Ok(())
}

fn 转发运行失权(
    通知: 运行租约失权通知,
    活动: &mut HashMap<String, 跟踪>,
    输出队列: &mpsc::Sender<Vec<u8>>,
    字节: &AtomicUsize,
) -> Result<(), &'static str> {
    if let Some(项) = 活动.get_mut(&通知.线程)
        && 项.操作 == 通知.操作
        && 项.代次 == 通知.代次
        && !项.运行失权已报告
    {
        输出(
            输出队列,
            字节,
            json!({"type":"goal/runLeaseLost", "operationId":通知.操作,
            "threadId":通知.线程, "generation":通知.代次.to_string(), "code":"GOAL_RUN_LEASE_LOST"}),
        )?;
        项.运行失权已报告 = true;
    }
    Ok(())
}

fn 资源错误帧(错误: 资源错误) -> Value {
    if let 资源错误::请求(错误) = 错误 {
        return 恢复错误(错误);
    }
    let 代码 = match 错误 {
        资源错误::租约失权 => "GOAL_RECOVERY_LEASE_LOST",
        资源错误::目标无效 => "GOAL_RECOVERY_INVALID_SNAPSHOT",
        _ => "GOAL_RECOVERY_UNAVAILABLE",
    };
    json!({"code":代码,"message":错误.to_string()})
}

fn 恢复错误(错误: 恢复请求错误) -> Value {
    let 代码 = match 错误 {
        恢复请求错误::租约失权 => "GOAL_RECOVERY_LEASE_LOST",
        恢复请求错误::目标缺失 => "CODEX_THREAD_GOAL_MISSING",
        恢复请求错误::不支持 => "GOAL_RECOVERY_UNSUPPORTED",
        恢复请求错误::拒绝 => "CODEX_THREAD_GOAL_FAILED",
        恢复请求错误::结果未知 => "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN",
        恢复请求错误::快照无效 => "GOAL_RECOVERY_INVALID_SNAPSHOT",
        恢复请求错误::不可用 => "GOAL_RECOVERY_UNAVAILABLE",
        恢复请求错误::已关闭 => "GOAL_RECOVERY_CLOSED",
    };
    json!({"code":代码,"message":错误.to_string()})
}

// 只导出稳定分类；操作系统错误可能包含敏感路径或凭据。
fn 清理帧(报告: Option<&CleanupReport>) -> Value {
    let 失败 = 报告.is_some_and(|报告| {
        报告.root_wait_error.is_some() || matches!(报告.tree, TreeCleanup::Failed { .. })
    });
    if 失败 {
        json!({"type":"cleanup","status":"failed","code":"PROCESS_CLEANUP_FAILED"})
    } else {
        json!({"type":"cleanup","status":"unknown","code":"PROCESS_CLEANUP_UNKNOWN"})
    }
}

struct 恢复跟踪 {
    编号: String,
    操作: String,
    线程: String,
    代次: u64,
    已报告: bool,
}

fn 失权响应属于当前代次(
    活动: &HashMap<String, 跟踪>,
    线程: &str,
    操作: &str,
    代次: u64,
) -> bool {
    活动
        .get(线程)
        .is_some_and(|项| 项.操作 == 操作 && 项.代次 == 代次)
}

fn 恢复屏障匹配(
    跟踪表: &HashMap<u64, 恢复跟踪>,
    操作: &str,
    线程: &str,
    代次: u64,
    令牌: u64,
) -> bool {
    跟踪表
        .get(&令牌)
        .is_some_and(|项| 项.操作 == 操作 && 项.线程 == 线程 && 项.代次 == 代次)
}

fn 转发恢复本地通知(
    通知: 恢复本地结果未知,
    跟踪表: &mut HashMap<u64, 恢复跟踪>,
    输出队列: &mpsc::Sender<Vec<u8>>,
    字节: &AtomicUsize,
) -> Result<(), &'static str> {
    if let Some(项) = 跟踪表.get_mut(&通知.请求令牌)
        && 项.操作 == 通知.操作
        && 项.线程 == 通知.线程
        && 项.代次 == 通知.代次
        && !项.已报告
    {
        输出(
            输出队列,
            字节,
            json!({"type":"goal/recoveryLocalOutcomeUnknown","requestId":项.编号,
            "operationId":项.操作,"threadId":项.线程,"generation":项.代次.to_string(),
            "code":"CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"}),
        )?;
        项.已报告 = true;
    }
    Ok(())
}

async fn 运行(
    配置: 配置,
    mut 输入: mpsc::Receiver<Result<Value, &'static str>>,
    输出队列: &mpsc::Sender<Vec<u8>>,
    字节: &AtomicUsize,
    输出结束: &mut oneshot::Receiver<Result<(), ()>>,
    输出停滞: &mut oneshot::Receiver<()>,
    输出状态: &mut 输出状态,
) -> Result<bool, String> {
    let 进程 = AppServerProcess::启动并配置_bash_钩子(
        &配置.codex,
        &配置.cwd,
        配置.home.as_deref(),
        配置.hook.as_deref(),
    )
    .await
    .map_err(|e| e.to_string())?;
    // 从初始化起由控制器消费全部有序项；空位只推进水位，不转发。
    let (连接, 上游) = Codex连接::启动带空位(进程);
    let (控制, mut 事件流, mut 本地通知, mut 恢复本地通知, mut 运行失权通知) =
        目标控制器::启动带运行租约通知(连接.clone(), 上游, 0);
    let mut 本地已关闭 = false;
    let mut 恢复本地已关闭 = false;
    let mut 运行失权已关闭 = false;
    let mut 初始化请求: Option<Value> = None;
    let mut 初始化成功 = false;
    let mut 已初始化 = false;
    let mut 活动 = HashMap::<String, 跟踪>::new();
    // 未获得可靠释放契约前保留资源，且阻止同线程重复接管。
    let mut 恢复资源表 = HashMap::<String, (String, Arc<恢复资源>)>::new();
    let mut 运行租约表 = HashMap::<String, Arc<目标租约>>::new();
    let mut 上游已结束 = false;
    let mut 关闭任务 = None;
    let mut 退出成功 = None;
    let mut 延后断连错误: Option<String> = None;
    let mut 断连等待截止: Option<Instant> = None;
    let mut 事件已结束 = false;
    let (恢复发送, mut 恢复接收) =
        mpsc::channel::<(String, Option<u64>, Value, Option<bool>, u64)>(64);
    let mut 恢复请求编号 = HashSet::<String>::new();
    let mut 恢复请求额度 = HashMap::<String, usize>::new();
    let mut 恢复已占字节 = 0_usize;
    let mut 恢复跟踪表 = HashMap::<u64, 恢复跟踪>::new();
    let mut 恢复令牌 = 0_u64;
    let mut 待输出恢复响应 = VecDeque::<(String, Option<u64>, Value, bool, u64)>::new();
    let mut 已消费恢复屏障 = HashSet::<u64>::new();
    // Tickets distinguish successive uses of the same client ID.
    let mut 原始请求 = HashMap::<u64, (Value, u64)>::new();
    let mut 最大票据 = 0_u64;
    let mut 取消待交付 = HashSet::<u64>::new();
    let mut 待处理输入 = None;
    let 结果 = '运行: loop {
        while let Ok(通知) = 运行失权通知.try_recv() {
            if let Err(e) = 转发运行失权(通知, &mut 活动, 输出队列, 字节) {
                break '运行 Err(e.into());
            }
        }
        if 事件已结束
            && 运行失权已关闭
            && 本地已关闭
            && 恢复本地已关闭
            && 待输出恢复响应.is_empty()
            && 恢复请求编号
                .iter()
                .all(|编号| 恢复跟踪表.values().any(|项| &项.编号 == 编号 && 项.已报告))
        {
            if let Some(错误) = 延后断连错误.take() {
                break Err(错误);
            }
            break match 退出成功 {
                Some(true) => Ok(()),
                Some(false) => Err("upstream exited unsuccessfully".into()),
                None if 关闭任务.is_some() => Ok(()),
                None => Err("controller stopped; outcome unknown".into()),
            };
        }
        // 有可靠屏障的请求只等自身屏障；其余请求仍保守地等队列排空。
        // 桥接输出不等于调用侧回调已完成。
        if 事件已结束
            && 待输出恢复响应
                .front()
                .is_some_and(|(_, 令牌, _, 有屏障, _)| {
                    *有屏障 && !令牌.is_some_and(|令牌| 已消费恢复屏障.contains(&令牌))
                })
        {
            break Err("recovery barrier missing after event stream closed".into());
        }
        let 响应可交付 = 待输出恢复响应
            .front()
            .is_some_and(|(_, 令牌, _, 有屏障, _)| {
                恢复响应可交付(*令牌, *有屏障, &已消费恢复屏障, 事件流.is_empty())
            });
        if 响应可交付 && let Some((编号, 令牌, 值, 有屏障, 代次)) = 待输出恢复响应.pop_front()
        {
            while let Ok(通知) = 恢复本地通知.try_recv() {
                if let Err(e) = 转发恢复本地通知(通知, &mut 恢复跟踪表, 输出队列, 字节)
                {
                    break '运行 Err(e.into());
                }
            }
            if let Some(令牌) = 令牌 {
                已消费恢复屏障.remove(&令牌);
                if 恢复跟踪表.get(&令牌).is_some_and(|项| 项.已报告) {
                    continue;
                }
                恢复跟踪表.remove(&令牌);
            }
            恢复请求编号.remove(&编号);
            // 无可靠屏障时控制器/写入任务可能仍持有参数；保留额度直到进程结束。
            if let Some(占用) = 恢复请求额度.remove(&编号)
                && 有屏障
            {
                恢复已占字节 = 恢复已占字节.saturating_sub(占用);
            }
            if 值["command"] == "goal/recoveryLeaseLost"
                && 值["result"]["tracked"] == true
                && let (Some(线程), Some(操作)) =
                    (值["threadId"].as_str(), 值["operationId"].as_str())
                && 失权响应属于当前代次(&活动, 线程, 操作, 代次)
            {
                while let Ok(通知) = 运行失权通知.try_recv() {
                    if let Err(e) = 转发运行失权(通知, &mut 活动, 输出队列, 字节) {
                        break '运行 Err(e.into());
                    }
                }
                活动.remove(线程);
            }
            if let Err(e) = 输出(输出队列, 字节, 值) {
                break Err(e.into());
            }
            continue;
        }
        tokio::select! {
            _ = async { match 断连等待截止 { Some(截止) => tokio::time::sleep_until(截止.into()).await, None => std::future::pending::<()>().await } }, if 断连等待截止.is_some() => break Err(延后断连错误.take().unwrap_or_else(|| "connection drain timed out".into())),
            _ = &mut *输出结束 => { 输出状态.已结束 = true; break Err("output closed".to_owned()); },
            通知 = &mut *输出停滞 => break Err(输出停滞原因(通知, &mut 输出状态.已确认停滞)),
            失权 = 运行失权通知.recv(), if !运行失权已关闭 => match 失权 {
                Some(通知) => if let Err(e) = 转发运行失权(通知, &mut 活动, 输出队列, 字节) { break Err(e.into()); },
                None => 运行失权已关闭 = true,
            },
            本地 = 本地通知.recv(), if !本地已关闭 => match 本地 {
                Some(通知) => if let Err(e) = 转发本地通知(通知, &mut 活动, 输出队列, 字节) { break Err(e.into()); },
                None => 本地已关闭 = true,
            },
            本地 = 恢复本地通知.recv(), if !恢复本地已关闭 => match 本地 {
                Some(通知) => if let Err(e) = 转发恢复本地通知(通知, &mut 恢复跟踪表, 输出队列, 字节) { break Err(e.into()); },
                None => 恢复本地已关闭 = true,
            },
            事件 = 事件流.recv(), if !事件已结束 => match 事件 {
                Some(目标控制事件::上游 { 事件: AppServerEvent::Response(v), .. }) => {
                    let 票据 = v.get("id").and_then(|id| 原始请求.iter().find(|(_, (原编号, _))| 原编号 == id).map(|(票据, _)| *票据));
                    if let Some(票据) = &票据 { 原始请求.remove(票据); }
                    if 票据.is_some_and(|ticket| 取消待交付.remove(&ticket)) {
                        continue;
                    }
                    if 初始化请求.as_ref().is_some_and(|id| v.get("id") == Some(id)) {
                        初始化成功 = v.get("result").is_some() && v.get("error").is_none();
                        初始化请求 = None;
                    }
                    let mut 帧 = json!({"type":"upstream","message":v});
                    if let Some(票据) = 票据 { 帧["ticket"] = json!(票据); }
                    if let Err(e) = 输出(输出队列, 字节, 帧) { break Err(e.into()); }
                },
                Some(目标控制事件::上游 { 事件: AppServerEvent::Notification(v) | AppServerEvent::Message(v) | AppServerEvent::ServerRequest(v), .. })
                | Some(目标控制事件::服务端请求 { 请求: v, .. }) => {
                    if let Err(e) = 输出(输出队列, 字节, json!({"type":"upstream","message":v})) { break Err(e.into()); }
                },
                Some(目标控制事件::上游 { 事件: AppServerEvent::Stderr(s), .. }) => {
                    if let Err(e) = 输出(输出队列, 字节, json!({"type":"stderr","message":s})) { break Err(e.into()); }
                },
                Some(目标控制事件::上游 { 事件: AppServerEvent::StderrClosed, .. }) => {},
                Some(目标控制事件::上游 { 事件: AppServerEvent::StdoutClosed, .. }) => {},
                Some(目标控制事件::上游 { 事件: AppServerEvent::Exited(status), .. }) => {
                    if let Err(e) = 输出(输出队列, 字节, json!({"type":"exit","code":status.code()})) { break Err(e.into()); }
                    退出成功 = Some(status.success());
                },
                Some(目标控制事件::恢复响应屏障 { 操作, 线程, 代次, 请求令牌, .. })
                | Some(目标控制事件::恢复本地事件屏障 { 操作, 线程, 代次, 请求令牌 }) => {
                    if 恢复屏障匹配(&恢复跟踪表, &操作, &线程, 代次, 请求令牌) {
                        已消费恢复屏障.insert(请求令牌);
                    }
                },
                Some(目标控制事件::响应水位已应用 { 操作, 线程, 代次 }) => {
                    // 独立通知队列可能尚未被调度，确保本地提示先于其 checkpoint。
                    while let Ok(通知) = 本地通知.try_recv() {
                        if let Err(e) = 转发本地通知(通知, &mut 活动, 输出队列, 字节) { break '运行 Err(e.into()); }
                    }
                    if 活动.get(&线程).is_some_and(|项| 项.操作 == 操作 && 项.代次 == 代次 && 项.本地已报告)
                        && let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/responseWatermarkApplied","operationId":操作,"threadId":线程,"generation":代次.to_string()})) { break Err(e.into()); }
                },
                Some(事件) => {
                    let 用时 = match &事件 {
                        目标控制事件::结果 { 线程, 操作, .. } => 活动.get(线程).filter(|项| &项.操作 == 操作).map(|项| 项.开始.elapsed()),
                        _ => None,
                    };
                    let (线程, 操作, 已结束, 内容) = 转换目标事件(事件, 用时);
                    if 已结束 && 活动.get(&线程).is_some_and(|项| 项.操作 == 操作) {
                        while let Ok(通知) = 运行失权通知.try_recv() {
                            if let Err(e) = 转发运行失权(通知, &mut 活动, 输出队列, 字节) { break '运行 Err(e.into()); }
                        }
                        活动.remove(&线程);
                    }
                    if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/event","operationId":操作,"threadId":线程,"event":内容})) { break Err(e.into()); }
                },
                None => {
                    上游已结束 = true;
                    事件已结束 = true;

                },
            },
            Some((编号, 令牌, 值, 有屏障, 代次)) = 恢复接收.recv() => {
                let Some(有屏障) = 有屏障 else { break Err("invalid recovery response barrier".into()); };
                待输出恢复响应.push_back((编号, 令牌, 值, 有屏障, 代次));
            },
            消息 = async { match 待处理输入.take() { Some(消息) => 消息, None => 输入.recv().await } }, if 关闭任务.is_none() && 退出成功.is_none() && 延后断连错误.is_none() => match 消息 {
                None => { let 控制 = 控制.clone(); 关闭任务 = Some(tokio::spawn(async move { 控制.关闭().await })); },
                Some(Err(错误)) => break Err(错误.into()),
                Some(Ok(消息)) => match 消息.get("type").and_then(Value::as_str) {
                    Some("close") if 消息.as_object().is_some_and(|o| o.len() == 1) => { let 控制 = 控制.clone(); 关闭任务 = Some(tokio::spawn(async move { 控制.关闭().await })); },
                    Some(种类 @ ("send" | "sendCancelable")) if 消息.as_object().is_some_and(|o| o.len() == if 种类 == "send" { 2 } else { 3 }) && 消息.get("message").is_some_and(Value::is_object) => {
                        let 原始 = 消息["message"].clone();
                        if 原始.get("method").is_some() && 原始.get("id").is_some_and(|编号| 原始请求.values().any(|(旧编号, _)| 旧编号 == 编号)) {
                            break Err("client request id still pending delivery".into());
                        }
                        let 票据 = if 种类 == "sendCancelable" {
                            if 原始请求.len() >= 原始请求上限 { break Err("too many pending bridge requests".into()); }
                            let Some(票据) = 消息.get("ticket").and_then(|值| 新票据(值, 最大票据)) else { break Err("invalid or reused request ticket".into()); };
                            最大票据 = 票据;
                            Some(票据)
                        } else { None };
                        let 方法 = 原始.get("method").and_then(Value::as_str);
                        let 初始化编号 = if 方法 == Some("initialize") { 原始.get("id").cloned() } else { None };
                        let 完成初始化 = 方法 == Some("initialized") && 初始化成功;
                        let 写入任务 = tokio::time::timeout(写入超时, async {
                            if 票据.is_some() { 连接.发送原始可取消(原始.clone()).await.map(Some) }
                            else { 连接.发送原始(原始.clone()).await.map(|()| None) }
                        });
                        tokio::pin!(写入任务);
                        let mut 写入中已取消 = false;
                        let 写入 = loop {
                            tokio::select! {
                                _ = &mut *输出结束 => { 输出状态.已结束 = true; break '运行 Err("output closed".into()); },
                                通知 = &mut *输出停滞 => break '运行 Err(输出停滞原因(通知, &mut 输出状态.已确认停滞)),
                                失权 = 运行失权通知.recv(), if !运行失权已关闭 => match 失权 {
                                    Some(通知) => if let Err(e) = 转发运行失权(通知, &mut 活动, 输出队列, 字节) { break '运行 Err(e.into()); },
                                    None => 运行失权已关闭 = true,
                                },
                                本地 = 本地通知.recv(), if !本地已关闭 => match 本地 {
                                    Some(通知) => if let Err(e) = 转发本地通知(通知, &mut 活动, 输出队列, 字节) { break '运行 Err(e.into()); },
                                    None => 本地已关闭 = true,
                                },
                                本地 = 恢复本地通知.recv(), if !恢复本地已关闭 => match 本地 {
                                    Some(通知) => if let Err(e) = 转发恢复本地通知(通知, &mut 恢复跟踪表, 输出队列, 字节) { break '运行 Err(e.into()); },
                                    None => 恢复本地已关闭 = true,
                                },
                                结果 = &mut 写入任务 => break 结果,
                                后续 = 输入.recv(), if 票据.is_some() && 待处理输入.is_none() => {
                                    match 后续 {
                                        Some(Ok(值)) if 值.as_object().is_some_and(|对象| 对象.len() == 2)
                                            && 值.get("type").and_then(Value::as_str) == Some("cancelRequest")
                                            && 值.get("ticket").and_then(|值| 新票据(值, 0)) == 票据 => {
                                                写入中已取消 = true;
                                            },
                                        其他 => 待处理输入 = Some(其他),
                                    }
                                },
                            }
                        };
                        match 写入 {
                            Ok(Ok(令牌)) => {
                                if let (Some(票据), Some(令牌), Some(编号)) = (票据, 令牌, 原始.get("id")) {
                                    原始请求.insert(票据, (编号.clone(), 令牌));
                                    if 写入中已取消 {
                                        match tokio::time::timeout(写入超时, 连接.取消外部请求(令牌)).await {
                                            Ok(Ok(true)) => { 原始请求.remove(&票据); },
                                            Ok(Ok(false)) => { 取消待交付.insert(票据); },
                                            Ok(Err(e)) => break '运行 Err(e.to_string()),
                                            Err(_) => break '运行 Err("request cancellation timed out; outcome unknown".into()),
                                        }
                                    }
                                }
                                if 初始化编号.is_some() {
                                    初始化请求 = if 写入中已取消 { None } else { 初始化编号 };
                                    初始化成功 = false;
                                    已初始化 = false;
                                }
                                if 完成初始化 { 已初始化 = true; }
                            },
                            Ok(Err(错误 @ (连接错误::已断开 | 连接错误::事件积压))) => {
                                延后断连错误 = Some(错误.to_string());
                                断连等待截止 = Some(Instant::now() + 清理等待上限);
                            },
                            Ok(Err(错误)) => break Err(错误.to_string()),
                            Err(_) => break Err("upstream write timed out; outcome unknown".into()),
                        }
                    },
                    Some("cancelRequest") if 消息.as_object().is_some_and(|o| o.len() == 2) => {
                        let Some(票据) = 消息.get("ticket").and_then(|值| 新票据(值, 0)) else { break Err("invalid request ticket".into()); };
                        if let Some((编号, 令牌)) = 原始请求.get(&票据).cloned() {
                            match tokio::time::timeout(写入超时, 连接.取消外部请求(令牌)).await {
                                Ok(Ok(已取消)) => {
                                    if 初始化请求.as_ref() == Some(&编号) {
                                        初始化请求 = None;
                                        初始化成功 = false;
                                        已初始化 = false;
                                    }
                                    if 已取消 { 原始请求.remove(&票据); }
                                    else { 取消待交付.insert(票据); }
                                },
                                Ok(Err(e)) => break Err(e.to_string()),
                                Err(_) => break Err("request cancellation timed out; outcome unknown".into()),
                            }
                        }
                    },
                    Some("goal/start") => {
                        let 操作 = 消息.get("operationId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 线程 = 消息.get("threadId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 参数 = 解析目标参数(&消息);
                        let 开始 = Instant::now();
                        let 回应 = match 参数 {
                            Err(e) => Err(e),
                            Ok(_) if !已初始化 => Err("connection is not initialized".into()),
                            Ok(_) if 活动.contains_key(&线程) || 活动.values().any(|项| 项.操作 == 操作) => Err("operation or thread is already tracked".into()),
                            Ok(参数) if matches!(参数.动作, 目标操作::恢复跟踪) => {
                                if 恢复资源表.len() + 运行租约表.len() >= 64 || 恢复资源表.contains_key(&线程) || 运行租约表.contains_key(&线程) {
                                    Err("recovery lease is unavailable".into())
                                } else if let Some(home) = 配置.home.as_ref().filter(|路径| 路径.is_absolute() && 路径.is_dir()) {
                                    match 恢复资源::获取(home.clone(), 线程.clone(), 控制.clone()) {
                                        Ok(资源) => match tokio::select! { 通知 = &mut *输出停滞 => break '运行 Err(输出停滞原因(通知, &mut 输出状态.已确认停滞)), 值 = 控制.开始带代次(参数) => 值 } {
                                            Ok(代次) => {
                                                恢复资源表.insert(线程.clone(), (操作.clone(), Arc::new(资源)));
                                                Ok(代次)
                                            },
                                            Err(e) => Err(e),
                                        },
                                        Err(_) => Err("recovery lease is unavailable".into()),
                                    }
                                } else {
                                    Err("recovery requires an absolute existing --codex-home".into())
                                }
                            },
                            Ok(参数) => tokio::select! { 通知 = &mut *输出停滞 => break '运行 Err(输出停滞原因(通知, &mut 输出状态.已确认停滞)), 值 = 控制.开始带代次(参数) => 值 },
                        };
                        let 输出值 = match 回应 {
                            Ok(代次) => { 活动.insert(线程.clone(), 跟踪 { 操作: 操作.clone(), 开始, 代次, 本地已报告: false, 运行失权已报告: false }); json!({"type":"goal/started","operationId":操作,"threadId":线程,"generation":代次.to_string()}) },
                            Err(e) => json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"message":e}),
                        };
                        if let Err(e) = 输出(输出队列, 字节, 输出值) { break Err(e.into()); }
                    },
                    Some("goal/recoveryHandoff") => {
                        let 操作 = 消息.get("operationId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 线程 = 消息.get("threadId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 编号 = 消息.get("requestId").and_then(Value::as_str).unwrap_or("").to_owned();
                        if 编号.is_empty() || 编号.len() > 1024 || 恢复请求编号.contains(&编号) { break Err("invalid recovery requestId".into()); }
                        let 可转交 = 消息.as_object().is_some_and(|对象| 对象.len() == 4)
                            && 活动.get(&线程).is_some_and(|项| 项.操作 == 操作)
                            && 恢复资源表.get(&线程).is_some_and(|(拥有者, _)| 拥有者 == &操作)
                            && !恢复跟踪表.values().any(|项| 项.线程 == 线程);
                        let 结果 = if 可转交 {
                            let (拥有者, 资源) = 恢复资源表.remove(&线程).expect("validated lease");
                            match 资源.就绪后保留运行锁() {
                                Ok(运行锁) => {
                                    let mut 失权 = 运行锁.订阅失权();
                                    let 控制 = 控制.clone();
                                    let 监控线程 = 线程.clone();
                                    let 监控代次 = 活动.get(&线程).expect("validated tracking").代次;
                                    let 监控锁 = 运行锁.clone();
                                    tokio::spawn(async move {
                                        if !*失权.borrow() { let _ = 失权.changed().await; }
                                        let _ = 控制.运行租约失权(监控线程, 监控代次).await;
                                        drop(监控锁);
                                    });
                                    运行租约表.insert(线程.clone(), 运行锁);
                                    Ok(())
                                },
                                Err(资源) => {
                                    恢复资源表.insert(线程.clone(), (拥有者, 资源));
                                    Err(())
                                },
                            }
                        } else { Err(()) };
                        let mut 值 = json!({"type":"goal/recoveryResponse","requestId":编号,"operationId":操作,"threadId":线程,"command":"goal/recoveryHandoff"});
                        if 结果.is_ok() { 值["result"] = json!({}); }
                        else { 值["error"] = json!({"code":"GOAL_RECOVERY_UNAVAILABLE","message":"Recovery lease handoff is unavailable"}); }
                        if let Err(e) = 输出(输出队列, 字节, 值) { break Err(e.into()); }
                    },
                    Some(种类 @ ("goal/recoveryRequest" | "goal/recoveryBegin" | "goal/recoveryReady" | "goal/recoveryLeaseLost")) => {
                        let 操作 = 消息.get("operationId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 线程 = 消息.get("threadId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 编号 = 消息.get("requestId").and_then(Value::as_str).unwrap_or("").to_owned();
                        if 编号.is_empty() || 编号.len() > 1024 { break Err("invalid recovery requestId".into()); }
                        if 恢复请求编号.contains(&编号) { break Err("duplicate recovery requestId".into()); }
                        let 长度正确 = 消息.as_object().is_some_and(|对象| 对象.len() == if 种类 == "goal/recoveryRequest" { 7 } else { 4 });
                        let 请求有效 = 种类 != "goal/recoveryRequest" || (消息.get("method").and_then(Value::as_str).is_some_and(|方法| !方法.is_empty()) && 消息.get("params").is_some_and(Value::is_object) && 消息.get("requestTimeoutMs").and_then(Value::as_u64).is_some_and(|超时| 超时 > 0));
                        let 请求占用 = if 种类 == "goal/recoveryRequest" { 恢复请求占用(&消息) } else { 0 };
                        let 错误 = if 操作.is_empty() || 线程.is_empty() || !长度正确 || !请求有效 { Some("invalid recovery command") }
                            else if !活动.get(&线程).is_some_and(|项| 项.操作 == 操作) { Some("operation is not tracked for this thread") }
                            else if !恢复资源表.get(&线程).is_some_and(|(拥有者, _)| 拥有者 == &操作) { Some("recovery lease is unavailable") }
                            else if 恢复请求编号.len() >= 64 { Some("too many recovery commands") }
                            else if 恢复已占字节.checked_add(请求占用).is_none_or(|总| 总 > 恢复请求字节上限) { Some("recovery command byte budget exceeded") } else { None };
                        if let Some(错误) = 错误 {
                            let 值 = json!({"type":"goal/recoveryResponse","requestId":编号,"operationId":操作,"threadId":线程,"command":种类,"error":{"code":"GOAL_RECOVERY_UNAVAILABLE","message":错误}});
                            if let Err(e) = 输出(输出队列, 字节, 值) { break Err(e.into()); }
                        } else {
                            恢复请求编号.insert(编号.clone());
                            if 请求占用 > 0 {
                                恢复已占字节 += 请求占用;
                                恢复请求额度.insert(编号.clone(), 请求占用);
                            }
                            let (令牌, 已提交) = if matches!(种类, "goal/recoveryRequest" | "goal/recoveryBegin" | "goal/recoveryReady") {
                                let Some(令牌) = 恢复令牌.checked_add(1) else { break Err("recovery token exhausted".into()); };
                                恢复令牌 = 令牌;
                                let 代次 = 活动.get(&线程).expect("validated tracking").代次;
                                恢复跟踪表.insert(令牌, 恢复跟踪 { 编号: 编号.clone(), 操作: 操作.clone(), 线程: 线程.clone(), 代次, 已报告: false });
                                let 资源 = &恢复资源表.get(&线程).expect("validated lease").1;
                                let 提交 = match 种类 {
                                    "goal/recoveryRequest" => 资源.发起代次绑定请求带有序屏障(操作.clone(), 代次, 消息["method"].as_str().unwrap().to_owned(), 消息["params"].clone(), Duration::from_millis(消息["requestTimeoutMs"].as_u64().unwrap()), 令牌),
                                    "goal/recoveryBegin" => 资源.发起本地操作带屏障(操作.clone(), 代次, 令牌, 恢复本地操作::开始周期),
                                    "goal/recoveryReady" => 资源.发起本地操作带屏障(操作.clone(), 代次, 令牌, 恢复本地操作::就绪),
                                    _ => unreachable!(),
                                };
                                (Some(令牌), Some(提交))
                            } else { (None, None) };
                            let 控制 = 控制.clone();
                            let 发送 = 恢复发送.clone();
                            let 种类 = 种类.to_owned();
                            let 代次 = 活动.get(&线程).expect("validated tracking").代次;
                            tokio::spawn(async move {
                                let mut 有屏障 = Some(false);
                                let 结果: Result<Value, Value> = match 种类.as_str() {
                                    "goal/recoveryRequest" | "goal/recoveryBegin" | "goal/recoveryReady" => match 已提交.expect("recovery operation submitted") {
                                        Ok(回复) => match 回复.await {
                                            Ok(回复) => {
                                                有屏障 = match 回复.顺序 {
                                                    恢复响应顺序::已入队 { 请求令牌 } if Some(请求令牌) == 令牌 => Some(true),
                                                    恢复响应顺序::无可靠屏障 => Some(false),
                                                    _ => None,
                                                };
                                                回复.结果.map_err(资源错误帧)
                                            },
                                            Err(_) => Err(资源错误帧(资源错误::基础设施)),
                                        },
                                        Err(错误) => Err(资源错误帧(错误)),
                                    },
                                     "goal/recoveryLeaseLost" => 控制.恢复租约失权绑定(操作.clone(), 线程.clone(), 代次).await.map(|已跟踪| json!({"tracked":已跟踪})).map_err(|_| json!({"code":"GOAL_RECOVERY_CLOSED","message":"Recovery controller is closed"})),
                                    _ => unreachable!(),
                                };
                                let mut 值 = json!({"type":"goal/recoveryResponse","requestId":编号,"operationId":操作,"threadId":线程,"command":种类});
                                match 结果 { Ok(结果) => 值["result"] = 结果, Err(错误) => 值["error"] = 错误 }
                                let _ = 发送.send((编号, 令牌, 值, 有屏障, 代次)).await;
                            });
                        }
                    },
                    Some("goal/stop") => {
                        let 操作 = 消息.get("operationId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 线程 = 消息.get("threadId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 值 = if 操作.is_empty() || 线程.is_empty() || 消息.as_object().is_none_or(|o| o.len() != 3) {
                            json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"message":"invalid stop command"})
                        } else if 活动.get(&线程).is_some_and(|当前| 当前.操作 != 操作) {
                            json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"message":"operation does not match thread"})
                        } else {
                            let 已跟踪 = if 活动.contains_key(&线程) { match tokio::select! {
                                通知 = &mut *输出停滞 => break '运行 Err(输出停滞原因(通知, &mut 输出状态.已确认停滞)),
                                值 = 控制.结束跟踪(线程.clone()) => 值,
                            } { Ok(v) => v, Err(e) => break Err(e) } } else { false };
                            while let Ok(通知) = 运行失权通知.try_recv() {
                                if let Err(e) = 转发运行失权(通知, &mut 活动, 输出队列, 字节) { break '运行 Err(e.into()); }
                            }
                            活动.remove(&线程);
                            json!({"type":"goal/stopped","operationId":操作,"threadId":线程,"tracked":已跟踪})
                        };
                        if let Err(e) = 输出(输出队列, 字节, 值) { break Err(e.into()); }
                    },
                    _ => break Err("invalid bridge command".into()),
                },
            },

        }
    };
    // 先保留原操作错误；清理报告是独立事实，不能改写 Goal 或 Exited。
    let 原错误输出 = if let Err(错误) = &结果 {
        输出(输出队列, 字节, json!({"type":"error","message":错误}))
    } else {
        Ok(())
    };
    if let Some(任务) = 关闭任务 {
        let _ = tokio::time::timeout(清理等待上限, 任务).await;
    } else if !上游已结束 {
        let _ = tokio::time::timeout(清理等待上限, 控制.关闭()).await;
    }
    let 报告 = tokio::time::timeout(清理等待上限, 控制.清理报告())
        .await
        .ok()
        .and_then(Result::ok);
    原错误输出.map_err(str::to_owned)?;
    输出(输出队列, 字节, 清理帧(报告.as_ref())).map_err(str::to_owned)?;
    // 当前连接报告只有 Unknown/Failed；非零退出暴露未确认的清理。
    Ok(false)
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let (输入发送, 输入) = mpsc::channel(队列上限);
    输入线程(输入发送);
    let (输出发送, 输出接收) = mpsc::channel(输出条数上限);
    let 字节 = Arc::new(AtomicUsize::new(0));
    let (完成发送, mut 完成) = oneshot::channel();
    let 进度 = Arc::new(Mutex::new(None::<Instant>));
    输出线程(输出接收, 完成发送, Arc::clone(&字节), Arc::clone(&进度));
    let (停滞发送, mut 停滞接收) = oneshot::channel();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let 停滞 = 进度
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some_and(|开始| 开始.elapsed() >= 写入超时);
            if 停滞 {
                let _ = 停滞发送.send(());
                break;
            }
        }
    });
    let mut 输出状态 = 输出状态::default();
    let 结果 = match 解析参数() {
        Ok(配置) => {
            运行(
                配置,
                输入,
                &输出发送,
                &字节,
                &mut 完成,
                &mut 停滞接收,
                &mut 输出状态,
            )
            .await
        }
        Err(e) => Err(e),
    };
    let 失败 = !matches!(结果, Ok(true));
    if let Err(e) = 结果 {
        let _ = 输出(&输出发送, &字节, json!({"type":"error","message":e}));
    }
    drop(输出发送);
    // 若客户端不再读取，不能无限等待输出线程。
    let 输出成功 =
        !输出状态.已结束 && matches!(tokio::time::timeout(写入超时, 完成).await, Ok(Ok(Ok(()))));
    if 输出状态.已确认停滞 {
        std::process::exit(输出停滞退出码);
    }
    if 失败 || !输出成功 {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 迟到的失权响应不匹配同名新代次() {
        let mut 活动 = HashMap::new();
        活动.insert(
            "t".to_owned(),
            跟踪 {
                操作: "op".to_owned(),
                开始: Instant::now(),
                代次: 2,
                本地已报告: false,
                运行失权已报告: false,
            },
        );
        assert!(!失权响应属于当前代次(&活动, "t", "op", 1));
        assert!(!失权响应属于当前代次(&活动, "t", "other", 2));
        assert!(失权响应属于当前代次(&活动, "t", "op", 2));
    }

    #[test]
    fn 恢复参数预算包含节点及复制开销() {
        let 小 = json!({"params": {"threadId": "t"}});
        let 大 = json!({"params": {"threadId": "t", "padding": "x".repeat(8 * 1024 * 1024)}});
        let 节点 = json!({"params": vec![0; 2000]});
        assert!(恢复请求占用(&小) < 恢复请求字节上限);
        assert!(恢复请求占用(&大) > 恢复请求字节上限);
        assert!(恢复请求占用(&节点) > serde_json::to_vec(&节点).unwrap().len() * 2);
    }

    #[test]
    fn 监控器失效不能冒充输出停滞() {
        let (发送, 接收) = oneshot::channel::<()>();
        drop(发送);
        let mut 已确认 = false;
        assert_eq!(
            输出停滞原因(接收.blocking_recv(), &mut 已确认),
            "output watchdog unavailable"
        );
        assert!(!已确认);
        assert_eq!(输出停滞原因(Ok(()), &mut 已确认), "output write stalled");
        assert!(已确认);
    }

    #[test]
    fn 恢复响应只等待匹配屏障或无屏障时队列排空() {
        let mut 已消费 = HashSet::new();
        assert!(!恢复响应可交付(Some(7), true, &已消费, true));
        已消费.insert(8);
        assert!(!恢复响应可交付(Some(7), true, &已消费, true));
        已消费.insert(7);
        assert!(恢复响应可交付(Some(7), true, &已消费, false));
        assert!(!恢复响应可交付(Some(7), false, &已消费, false));
        assert!(恢复响应可交付(Some(7), false, &已消费, true));
    }

    #[test]
    fn 本地屏障与结果先后到达均只交付匹配代次() {
        let mut 表 = HashMap::new();
        表.insert(
            7,
            恢复跟踪 {
                编号: "r".into(),
                操作: "op".into(),
                线程: "t".into(),
                代次: 3,
                已报告: false,
            },
        );
        let mut 已消费 = HashSet::new();
        // Result first: a nonempty event queue cannot authorize the reply.
        assert!(!恢复响应可交付(Some(7), true, &已消费, false));
        for (操作, 线程, 代次, 令牌) in [
            ("other", "t", 3, 7),
            ("op", "other", 3, 7),
            ("op", "t", 2, 7),
            ("op", "t", 3, 8),
        ] {
            assert!(!恢复屏障匹配(&表, 操作, 线程, 代次, 令牌));
        }
        assert!(恢复屏障匹配(&表, "op", "t", 3, 7));
        已消费.insert(7);
        assert!(恢复响应可交付(Some(7), true, &已消费, false));
        // Barrier first: consume a fresh barrier before its result arrives.
        // Later queued events do not block it, and an unbarriered result
        // cannot reuse the cached token.
        已消费.clear();
        assert!(恢复屏障匹配(&表, "op", "t", 3, 7));
        已消费.insert(7);
        assert!(恢复响应可交付(Some(7), true, &已消费, false));
        assert!(!恢复响应可交付(Some(7), false, &已消费, false));
    }

    #[test]
    fn 清理报告只输出固定分类不泄露原因() {
        let mut 报告 = CleanupReport {
            root_status: None,
            root_wait_error: None,
            tree: TreeCleanup::Unknown {
                reason: "secret-path".into(),
            },
            confirmed_snapshot_processes: None,
            snapshot_error: Some("secret-snapshot".into()),
        };
        assert_eq!(
            清理帧(None),
            json!({"type":"cleanup","status":"unknown","code":"PROCESS_CLEANUP_UNKNOWN"})
        );
        assert_eq!(清理帧(Some(&报告)), 清理帧(None));
        报告.tree = TreeCleanup::Failed {
            reason: "secret-failure".into(),
        };
        let 失败 = json!({"type":"cleanup","status":"failed","code":"PROCESS_CLEANUP_FAILED"});
        assert_eq!(清理帧(Some(&报告)), 失败);
        报告.tree = TreeCleanup::Unknown {
            reason: "secret".into(),
        };
        报告.root_wait_error = Some("secret-wait".into());
        assert_eq!(清理帧(Some(&报告)), 失败);
    }

    #[test]
    fn 票据严格递增且不超出安全整数() {
        assert_eq!(新票据(&json!(1), 0), Some(1));
        assert_eq!(
            新票据(&json!(最大安全票据), 最大安全票据 - 1),
            Some(最大安全票据)
        );
        for 值 in [
            json!(0),
            json!(1),
            json!(-1),
            json!(1.5),
            json!("2"),
            json!(最大安全票据 + 1),
        ] {
            assert_eq!(新票据(&值, 1), None);
        }
        assert_eq!(新票据(&json!(最大安全票据), 最大安全票据), None);
    }

    #[test]
    fn 零完成超时表示无限且请求超时必须为正() {
        let mut 命令 = json!({"type":"goal/start","operationId":"op","threadId":"thread","action":{"type":"get"},"requestTimeoutMs":1000,"completionTimeoutMs":0});
        let 参数 = 解析目标参数(&命令).unwrap();
        assert_eq!(参数.完成超时, Duration::ZERO);
        命令["requestTimeoutMs"] = json!(0);
        assert!(解析目标参数(&命令).is_err());
        命令["requestTimeoutMs"] = json!(1000);
        命令.as_object_mut().unwrap().remove("completionTimeoutMs");
        assert!(解析目标参数(&命令).is_err());
    }

    #[test]
    fn 目标终态映射为原有轮次结果() {
        for (目标状态, 轮次状态, 预期状态, 预期错误) in [
            ("complete", Some("failed"), "completed", None),
            ("paused", Some("completed"), "completed", None),
            (
                "paused",
                Some("interrupted"),
                "interrupted",
                Some("Goal paused"),
            ),
            (
                "paused",
                Some("failed"),
                "failed",
                Some("Turn failed while Goal was paused"),
            ),
            (
                "paused",
                None,
                "failed",
                Some("Paused Goal turn status is unknown"),
            ),
            ("cleared", None, "interrupted", Some("Goal cleared")),
            (
                "blocked",
                None,
                "failed",
                Some("Goal ended with status blocked"),
            ),
            (
                "usageLimited",
                None,
                "failed",
                Some("Goal ended with status usageLimited"),
            ),
            (
                "budgetLimited",
                None,
                "failed",
                Some("Goal ended with status budgetLimited"),
            ),
        ] {
            let 事件 = 目标控制事件::结果 {
                操作: "op".into(),
                线程: "thread".into(),
                状态: 目标状态.into(),
                轮次: Some("turn".into()),
                轮次状态: 轮次状态.map(str::to_owned),
                目标: None,
                文本: "answer".into(),
            };
            let (线程, 操作, 结束, 值) = 转换目标事件(事件, Some(Duration::from_millis(42)));
            assert_eq!((线程.as_str(), 操作.as_str(), 结束), ("thread", "op", true));
            assert_eq!(值["result"]["threadId"], "thread");
            assert_eq!(值["result"]["turnId"], "turn");
            assert_eq!(值["result"]["text"], "answer");
            assert_eq!(值["result"]["status"], 预期状态);
            assert_eq!(值["result"]["durationMs"], 42);
            assert_eq!(值["result"].get("error").and_then(Value::as_str), 预期错误);
        }
    }

    #[test]
    fn 不可重试上游错误保留为错误而非成功结果() {
        let (_, _, 结束, 值) = 转换目标事件(
            目标控制事件::上游错误 {
                操作: "op".into(),
                线程: "thread".into(),
                参数: json!({"error":{"message":"failure"},"willRetry":false}),
            },
            None,
        );
        assert!(结束);
        assert_eq!(值["type"], "upstreamError");
        assert_eq!(值["code"], "CODEX_THREAD_GOAL_FAILED");
        assert_eq!(值["message"], "failure");
        assert_eq!(值["params"]["error"]["message"], "failure");
        assert!(值.get("result").is_none());
    }
    #[test]
    fn 本地未知按实际代次隔离并仅发送一次() {
        let (tx, mut rx) = mpsc::channel(8);
        let 字节 = AtomicUsize::new(0);
        let mut 活动 = HashMap::new();
        活动.insert(
            "t".into(),
            跟踪 {
                操作: "op".into(),
                开始: Instant::now(),
                代次: u64::MAX,
                本地已报告: false,
                运行失权已报告: false,
            },
        );
        let 通知 = |操作: &str, 线程: &str, 代次| 本地结果未知 {
            操作: 操作.into(),
            线程: 线程.into(),
            代次,
        };
        转发本地通知(通知("op", "t", 2), &mut 活动, &tx, &字节).unwrap();
        转发本地通知(通知("other", "t", u64::MAX), &mut 活动, &tx, &字节).unwrap();
        assert!(rx.try_recv().is_err());
        转发本地通知(通知("op", "t", u64::MAX), &mut 活动, &tx, &字节).unwrap();
        转发本地通知(通知("op", "t", u64::MAX), &mut 活动, &tx, &字节).unwrap();
        let 值: Value = serde_json::from_slice(&rx.try_recv().unwrap()).unwrap();
        assert_eq!(值["generation"], u64::MAX.to_string());
        assert_eq!(值["type"], "goal/localOutcomeUnknown");
        assert!(rx.try_recv().is_err());
        assert!(活动.contains_key("t"));
    }

    #[test]
    fn 运行租约失权按操作和代次隔离且保留跟踪() {
        let (tx, mut rx) = mpsc::channel(8);
        let 字节 = AtomicUsize::new(0);
        let mut 活动 = HashMap::new();
        活动.insert(
            "t".into(),
            跟踪 {
                操作: "op".into(),
                开始: Instant::now(),
                代次: u64::MAX,
                本地已报告: false,
                运行失权已报告: false,
            },
        );
        let 通知 = |操作: &str, 线程: &str, 代次| 运行租约失权通知 {
            操作: 操作.into(),
            线程: 线程.into(),
            代次,
        };
        转发运行失权(通知("op", "t", 2), &mut 活动, &tx, &字节).unwrap();
        转发运行失权(通知("other", "t", u64::MAX), &mut 活动, &tx, &字节).unwrap();
        assert!(rx.try_recv().is_err());
        转发运行失权(通知("op", "t", u64::MAX), &mut 活动, &tx, &字节).unwrap();
        转发运行失权(通知("op", "t", u64::MAX), &mut 活动, &tx, &字节).unwrap();
        let 值: Value = serde_json::from_slice(&rx.try_recv().unwrap()).unwrap();
        assert_eq!(值["type"], "goal/runLeaseLost");
        assert_eq!(值["generation"], u64::MAX.to_string());
        assert!(rx.try_recv().is_err());
        assert!(活动.contains_key("t"));
    }

    #[test]
    fn 恢复本地未知按令牌和代次隔离并只输出一次() {
        let (tx, mut rx) = mpsc::channel(8);
        let 字节 = AtomicUsize::new(0);
        let mut 表 = HashMap::new();
        表.insert(
            2,
            恢复跟踪 {
                编号: "reused".into(),
                操作: "op".into(),
                线程: "t".into(),
                代次: 9,
                已报告: false,
            },
        );
        let 通知 = |令牌, 代次| 恢复本地结果未知 {
            操作: "op".into(),
            线程: "t".into(),
            代次,
            请求令牌: 令牌,
        };
        转发恢复本地通知(通知(1, 9), &mut 表, &tx, &字节).unwrap();
        转发恢复本地通知(通知(2, 8), &mut 表, &tx, &字节).unwrap();
        assert!(rx.try_recv().is_err());
        转发恢复本地通知(通知(2, 9), &mut 表, &tx, &字节).unwrap();
        转发恢复本地通知(通知(2, 9), &mut 表, &tx, &字节).unwrap();
        let 帧: Value = serde_json::from_slice(&rx.try_recv().unwrap()).unwrap();
        assert_eq!(
            帧,
            json!({"type":"goal/recoveryLocalOutcomeUnknown","requestId":"reused","operationId":"op","threadId":"t","generation":"9","code":"CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"})
        );
        assert!(rx.try_recv().is_err());
    }
}
