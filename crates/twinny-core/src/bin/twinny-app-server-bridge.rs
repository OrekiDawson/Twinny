#![forbid(unsafe_code)]

//! 双向 JSONL：输入 `send` 包含原始 `message`，`close` 结束并回收进程；
//! 输出 `upstream` 按上游读取顺序保留完整消息，`stderr`、`exit` 和 `error`
//! 报告进程状态。写入 stdin 不表示请求已执行或已确认；客户端须处理未知结果。
//! `type` 是桥接命名空间，留给后续控制器命令；上游字段只存在于 `message`。
//! 客户端须持续消费输出，超限或断开时会话失败并回收，不丢弃消息后继续运行。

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

async fn 运行(
    配置: 配置,
    mut 输入: mpsc::Receiver<Result<Value, &'static str>>,
    输出队列: &mpsc::Sender<Vec<u8>>,
    字节: &AtomicUsize,
    输出结束: &mut oneshot::Receiver<Result<(), ()>>,
    输出已结束: &mut bool,
) -> Result<(), String> {
    let mut 进程 = AppServerProcess::spawn_with_bash_hook(
        &配置.codex,
        &配置.cwd,
        配置.home.as_deref(),
        配置.hook.as_deref(),
    )
    .await
    .map_err(|e| e.to_string())?;
    let 结果 = loop {
        tokio::select! {
            _ = &mut *输出结束 => { *输出已结束 = true; break Err("output closed".to_owned()); },
            消息 = 输入.recv() => match 消息 {
                None => break Ok(()),
                Some(Err(错误)) => break Err(错误.into()),
                Some(Ok(消息)) => match 消息.get("type").and_then(Value::as_str) {
                    Some("close") if 消息.as_object().is_some_and(|o| o.len() == 1) => break Ok(()),
                    Some("send") if 消息.as_object().is_some_and(|o| o.len() == 2) && 消息.get("message").is_some_and(Value::is_object) => {
                        let 写入 = tokio::select! {
                            _ = &mut *输出结束 => { *输出已结束 = true; break Err("output closed".into()); },
                            结果 = tokio::time::timeout(写入超时, 进程.send(&消息["message"])) => 结果,
                        };
                        match 写入 {
                            Ok(Ok(())) => {},
                            Ok(Err(错误)) => break Err(错误.to_string()),
                            Err(_) => break Err("upstream write timed out; outcome unknown".into()),
                        }
                    },
                    _ => break Err("invalid bridge command".into()),
                },
            },
            事件 = 进程.next_event() => match 事件 {
                Ok(AppServerEvent::Notification(v) | AppServerEvent::ServerRequest(v) | AppServerEvent::Response(v) | AppServerEvent::Message(v)) => {
                    if let Err(e) = 输出(输出队列, 字节, json!({"type":"upstream","message":v})) { break Err(e.into()); }
                },
                Ok(AppServerEvent::Stderr(s)) => {
                    if let Err(e) = 输出(输出队列, 字节, json!({"type":"stderr","message":s})) { break Err(e.into()); }
                },
                Ok(AppServerEvent::StderrClosed) => {},
                Ok(AppServerEvent::StdoutClosed) => match tokio::time::timeout(Duration::from_millis(250), async {
                    loop {
                        match 进程.try_wait().await? {
                            Some(status) => break Ok::<_, twinny_core::codex::app_server::AppServerError>(Some(status)),
                            None => tokio::time::sleep(Duration::from_millis(10)).await,
                        }
                    }
                }).await {
                    Ok(Ok(Some(status))) => {
                        if let Err(e) = 输出(输出队列, 字节, json!({"type":"exit","code":status.code()})) { break Err(e.into()); }
                        break if status.success() { Ok(()) } else { Err("upstream exited unsuccessfully".into()) };
                    },
                    Ok(Ok(None)) | Err(_) => break Err("upstream stdout closed".into()),
                    Ok(Err(e)) => break Err(e.to_string()),
                },
                Ok(AppServerEvent::Exited(status)) => {
                    if let Err(e) = 输出(输出队列, 字节, json!({"type":"exit","code":status.code()})) { break Err(e.into()); }
                    break if status.success() { Ok(()) } else { Err("upstream exited unsuccessfully".into()) };
                },
                Err(e) => break Err(e.to_string()),
            }
        }
    };
    let 回收 = 进程.terminate_and_wait().await.map_err(|e| e.to_string());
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
