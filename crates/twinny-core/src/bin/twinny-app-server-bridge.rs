#![forbid(unsafe_code)]

//! 双向 JSONL：输入 `send` 包含原始 `message`，`close` 结束并回收进程；
//! 输出 `upstream` 按上游读取顺序保留完整消息，`stderr`、`exit` 和 `error`
//! 报告进程状态。写入 stdin 不表示请求已执行或已确认；客户端须处理未知结果。
//! `goal/start` 和 `goal/stop` 只管理本地跟踪；`goal/event` 交付派生事件。
//! 初始化由客户端负责；恢复流程、真实审批和生产调用链尚未验收。
//! 客户端须持续消费输出，超限或断开时会话失败并回收，不丢弃消息后继续运行。

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use twinny_core::codex::app_server::{AppServerEvent, AppServerProcess};
use twinny_core::codex::connection::Codex连接;
use twinny_core::codex::goal_controller::{
    目标启动参数, 目标控制事件, 目标控制器, 目标操作, 目标更新来源,
};

const 行上限: usize = 8 * 1024 * 1024;
const 队列上限: usize = 8;
const 输出条数上限: usize = 128;
const 输出字节上限: usize = 16 * 1024 * 1024;
const 写入超时: Duration = Duration::from_secs(10);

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
) {
    std::thread::spawn(move || {
        let mut 输出 = io::stdout().lock();
        let 结果 = (|| -> io::Result<()> {
            while let Some(行) = 接收.blocking_recv() {
                输出.write_all(&行)?;
                输出.write_all(b"\n")?;
                输出.flush()?;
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
        完成超时: 超时("completionTimeoutMs")?,
    })
}

fn 转换目标事件(事件: 目标控制事件) -> (String, String, bool, Value) {
    match 事件 {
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
        } => (
            线程,
            操作,
            true,
            json!({"type":"result","status":状态,"turnId":轮次,"turnStatus":轮次状态,"goal":目标,"text":文本}),
        ),
        目标控制事件::失败 {
            操作, 线程, 原因
        } => (线程, 操作, true, json!({"type":"failure","message":原因})),
        目标控制事件::上游错误 {
            操作, 线程, 参数
        } => (
            线程,
            操作,
            true,
            json!({"type":"upstreamError","params":参数}),
        ),
        目标控制事件::上游 { .. } | 目标控制事件::服务端请求 { .. } => {
            unreachable!("上游事件单独转发")
        }
    }
}

async fn 运行(
    配置: 配置,
    mut 输入: mpsc::Receiver<Result<Value, &'static str>>,
    输出队列: &mpsc::Sender<Vec<u8>>,
    字节: &AtomicUsize,
    输出结束: &mut oneshot::Receiver<Result<(), ()>>,
    输出已结束: &mut bool,
) -> Result<(), String> {
    let 进程 = AppServerProcess::spawn_with_bash_hook(
        &配置.codex,
        &配置.cwd,
        配置.home.as_deref(),
        配置.hook.as_deref(),
    )
    .await
    .map_err(|e| e.to_string())?;
    let (连接, 上游) = Codex连接::启动(进程);
    let (控制, mut 事件流) = 目标控制器::启动(连接.clone(), 上游);
    let mut 初始化请求: Option<Value> = None;
    let mut 初始化成功 = false;
    let mut 已初始化 = false;
    let mut 活动 = HashMap::<String, String>::new();
    let mut 上游已结束 = false;
    let 结果 = loop {
        tokio::select! {
            _ = &mut *输出结束 => { *输出已结束 = true; break Err("output closed".to_owned()); },
            消息 = 输入.recv() => match 消息 {
                None => break Ok(()),
                Some(Err(错误)) => break Err(错误.into()),
                Some(Ok(消息)) => match 消息.get("type").and_then(Value::as_str) {
                    Some("close") if 消息.as_object().is_some_and(|o| o.len() == 1) => break Ok(()),
                    Some("send") if 消息.as_object().is_some_and(|o| o.len() == 2) && 消息.get("message").is_some_and(Value::is_object) => {
                        let 原始 = 消息["message"].clone();
                        let 方法 = 原始.get("method").and_then(Value::as_str);
                        let 初始化编号 = if 方法 == Some("initialize") { 原始.get("id").cloned() } else { None };
                        let 完成初始化 = 方法 == Some("initialized") && 初始化成功;
                        let 写入 = tokio::select! {
                            _ = &mut *输出结束 => { *输出已结束 = true; break Err("output closed".into()); },
                            结果 = tokio::time::timeout(写入超时, 连接.发送原始(原始)) => 结果,
                        };
                        match 写入 {
                            Ok(Ok(())) => {
                                if 初始化编号.is_some() { 初始化请求 = 初始化编号; 初始化成功 = false; 已初始化 = false; }
                                if 完成初始化 { 已初始化 = true; }
                            },
                            Ok(Err(错误)) => break Err(错误.to_string()),
                            Err(_) => break Err("upstream write timed out; outcome unknown".into()),
                        }
                    },
                    Some("goal/start") => {
                        let 操作 = 消息.get("operationId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 线程 = 消息.get("threadId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 参数 = 解析目标参数(&消息);
                        let 回应 = match 参数 {
                            Err(e) => Err(e),
                            Ok(_) if !已初始化 => Err("connection is not initialized".into()),
                            Ok(_) if 活动.contains_key(&线程) || 活动.values().any(|项| 项 == &操作) => Err("operation or thread is already tracked".into()),
                            Ok(参数) => 控制.开始(参数).await,
                        };
                        let 输出值 = match 回应 {
                            Ok(()) => { 活动.insert(线程.clone(), 操作.clone()); json!({"type":"goal/started","operationId":操作,"threadId":线程}) },
                            Err(e) => json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"message":e}),
                        };
                        if let Err(e) = 输出(输出队列, 字节, 输出值) { break Err(e.into()); }
                    },
                    Some("goal/stop") => {
                        let 操作 = 消息.get("operationId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 线程 = 消息.get("threadId").and_then(Value::as_str).unwrap_or("").to_owned();
                        let 值 = if 操作.is_empty() || 线程.is_empty() || 消息.as_object().is_none_or(|o| o.len() != 3) {
                            json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"message":"invalid stop command"})
                        } else if 活动.get(&线程).is_some_and(|当前| 当前 != &操作) {
                            json!({"type":"goal/rejected","operationId":操作,"threadId":线程,"message":"operation does not match thread"})
                        } else {
                            let 已跟踪 = if 活动.contains_key(&线程) { match 控制.结束跟踪(线程.clone()).await { Ok(v) => v, Err(e) => break Err(e) } } else { false };
                            活动.remove(&线程);
                            json!({"type":"goal/stopped","operationId":操作,"threadId":线程,"tracked":已跟踪})
                        };
                        if let Err(e) = 输出(输出队列, 字节, 值) { break Err(e.into()); }
                    },
                    _ => break Err("invalid bridge command".into()),
                },
            },
            事件 = 事件流.recv() => match 事件 {
                Some(目标控制事件::上游 { 事件: AppServerEvent::Response(v), .. }) => {
                    if 初始化请求.as_ref().is_some_and(|id| v.get("id") == Some(id)) {
                        初始化成功 = v.get("result").is_some() && v.get("error").is_none();
                        初始化请求 = None;
                    }
                    if let Err(e) = 输出(输出队列, 字节, json!({"type":"upstream","message":v})) { break Err(e.into()); }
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
                    上游已结束 = true;
                    if let Err(e) = 输出(输出队列, 字节, json!({"type":"exit","code":status.code()})) { break Err(e.into()); }
                    break if status.success() { Ok(()) } else { Err("upstream exited unsuccessfully".into()) };
                },
                Some(事件) => {
                    let (线程, 操作, 已结束, 内容) = 转换目标事件(事件);
                    if 已结束 && 活动.get(&线程) == Some(&操作) { 活动.remove(&线程); }
                    if let Err(e) = 输出(输出队列, 字节, json!({"type":"goal/event","operationId":操作,"threadId":线程,"event":内容})) { break Err(e.into()); }
                },
                None => { 上游已结束 = true; break Err("controller stopped; outcome unknown".into()); },
            }
        }
    };
    let 回收 = if 上游已结束 {
        Ok(())
    } else {
        控制.关闭().await.map_err(|e| e.to_string())
    };
    match (结果, 回收) {
        (Err(e), Err(回收错误)) => Err(format!("{e}; cleanup failed: {回收错误}")),
        (Err(e), _) => Err(e),
        (Ok(()), Err(e)) => Err(format!("cleanup failed: {e}")),
        (Ok(()), Ok(_)) => Ok(()),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let (输入发送, 输入) = mpsc::channel(队列上限);
    输入线程(输入发送);
    let (输出发送, 输出接收) = mpsc::channel(输出条数上限);
    let 字节 = Arc::new(AtomicUsize::new(0));
    let (完成发送, mut 完成) = oneshot::channel();
    输出线程(输出接收, 完成发送, Arc::clone(&字节));
    let mut 输出已结束 = false;
    let 结果 = match 解析参数() {
        Ok(配置) => 运行(配置, 输入, &输出发送, &字节, &mut 完成, &mut 输出已结束).await,
        Err(e) => Err(e),
    };
    let 失败 = 结果.is_err();
    if let Err(e) = 结果 {
        let _ = 输出(&输出发送, &字节, json!({"type":"error","message":e}));
    }
    drop(输出发送);
    // 若客户端不再读取，不能无限等待输出线程。
    let 输出成功 =
        !输出已结束 && matches!(tokio::time::timeout(写入超时, 完成).await, Ok(Ok(Ok(()))));
    if 失败 || !输出成功 {
        std::process::exit(1);
    }
}
