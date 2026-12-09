use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static 临时目录序号: AtomicU64 = AtomicU64::new(0);

fn 创建临时目录(前缀: &str) -> PathBuf {
    loop {
        let dir = std::env::temp_dir().join(format!(
            "{前缀}-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            临时目录序号.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(错误) if 错误.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(错误) => panic!("create temporary directory failed: {错误}"),
        }
    }
}

fn 限时确认(
    截止: Instant,
    mut 检查: impl FnMut() -> Result<bool, String>,
) -> Result<(), String> {
    loop {
        if 检查()? {
            return Ok(());
        }
        if Instant::now() >= 截止 {
            return Err("process exit could not be confirmed before deadline".to_owned());
        }
        std::thread::sleep(
            Duration::from_millis(10).min(截止.saturating_duration_since(Instant::now())),
        );
    }
}

struct Guard(Child);
impl Guard {
    fn 终止并确认(&mut self) -> Result<(), String> {
        let 终止错误 = self.0.kill().err();
        限时确认(Instant::now() + Duration::from_secs(2), || {
            self.0
                .try_wait()
                .map(|状态| 状态.is_some())
                .map_err(|错误| format!("process exit unknown: {错误}"))
        })
        .map_err(|错误| format!("{错误}; kill error: {终止错误:?}"))
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        if let Err(错误) = self.终止并确认() {
            eprintln!("test process cleanup unconfirmed: {错误}");
        }
    }
}

struct 限时写入 {
    发送: Option<mpsc::Sender<String>>,
    完成: mpsc::Receiver<std::io::Result<()>>,
    线程: Option<std::thread::JoinHandle<()>>,
}

impl 限时写入 {
    fn 新建(mut 输入: impl Write + Send + 'static) -> Self {
        let (发送, 接收) = mpsc::channel::<String>();
        let (完成发送, 完成) = mpsc::channel();
        let 线程 = std::thread::spawn(move || {
            while let Ok(内容) = 接收.recv() {
                let 结果 = writeln!(输入, "{内容}").and_then(|()| 输入.flush());
                let 失败 = 结果.is_err();
                if 完成发送.send(结果).is_err() || 失败 {
                    break;
                }
            }
        });
        Self {
            发送: Some(发送),
            完成,
            线程: Some(线程),
        }
    }

    fn 写入(&mut self, 桥: &mut Guard, 内容: String, 截止: Instant) -> Result<(), String> {
        self.发送
            .as_ref()
            .ok_or("writer closed")?
            .send(内容)
            .map_err(|e| e.to_string())?;
        match self
            .完成
            .recv_timeout(截止.saturating_duration_since(Instant::now()))
        {
            Ok(结果) => 结果.map_err(|e| e.to_string()),
            Err(错误) => {
                // 先结束读取端，再等待写线程退出；不能在阻塞写入时等待线程。
                self.发送.take();
                if let Err(清理错误) = 桥.终止并确认() {
                    self.线程.take();
                    return Err(format!("bridge cleanup unconfirmed: {清理错误}"));
                }
                let 线程截止 = Instant::now() + Duration::from_secs(2);
                if 限时确认(线程截止, || {
                    Ok(self.线程.as_ref().is_none_or(|线程| 线程.is_finished()))
                })
                .is_err()
                {
                    self.线程.take();
                    return Err("writer termination unconfirmed after bridge exit".to_owned());
                }
                if let Some(线程) = self.线程.take() {
                    线程.join().map_err(|_| "writer panicked".to_owned())?;
                }
                Err(format!("bridge stdin write did not complete: {错误}"))
            }
        }
    }

    fn 结束(mut self) {
        self.发送.take();
        限时确认(Instant::now() + Duration::from_secs(2), || {
            Ok(self.线程.as_ref().is_none_or(|线程| 线程.is_finished()))
        })
        .expect("writer termination unconfirmed");
        if let Some(线程) = self.线程.take() {
            线程.join().unwrap();
        }
    }
}

#[test]
fn ticket_limit_is_checked_before_write_and_approvals_continue() {
    check_ticket_limit(false);
}

#[test]
fn maximum_utf8_ids_obey_ticket_limit_and_approvals_continue() {
    check_ticket_limit(true);
}

fn check_ticket_limit(long_ids: bool) {
    let dir = 创建临时目录("twinny-ticket");
    let fixture = dir.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .args(["tests/fixtures/bridge_ticket_limit_upstream.rs", "-o"])
            .arg(&fixture)
            .status()
            .unwrap()
            .success()
    );
    let mut bridge = Guard(
        Command::new(env!("CARGO_BIN_EXE_twinny-app-server-bridge"))
            .arg("--codex")
            .arg(&fixture)
            .arg("--cwd")
            .arg(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut input = 限时写入::新建(bridge.0.stdin.take().unwrap());
    let deadline = Instant::now() + Duration::from_secs(45);
    let stdout = bridge.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if let Ok(line) = line {
                let _ = tx.send(line);
            } else {
                break;
            }
        }
    });
    for ticket in 1..=32 {
        // Each ID is exactly 4096 decoded UTF-8 bytes, including a unique suffix.
        let id = if long_ids {
            let id = format!("{}{:02}ab", "界".repeat(1364), ticket);
            assert_eq!(id.len(), 4096);
            json!(id)
        } else {
            json!(ticket)
        };
        input.写入(&mut bridge, json!({"type":"sendCancelable","ticket":ticket,"message":{"id":id,"method":"test/request"}}).to_string(), deadline).unwrap();
    }
    let line = rx
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .expect("approval missing");
    let frame: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(frame["message"]["id"], "approval");
    input
        .写入(
            &mut bridge,
            json!({"type":"send","message":{"id":"approval","result":{}}}).to_string(),
            deadline,
        )
        .unwrap();
    while !dir.join("approval").exists() {
        assert!(
            Instant::now() < deadline,
            "approval reply was not forwarded"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    input.写入(&mut bridge, json!({"type":"sendCancelable","ticket":33,"message":{"id":33,"method":"test/request"}}).to_string(), deadline).unwrap();
    loop {
        if let Some(status) = bridge.0.try_wait().unwrap() {
            assert!(!status.success());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "bridge did not reject excess ticket"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(std::fs::read_to_string(dir.join("requests")).unwrap(), "32");
    input.结束();
    reader.join().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn oversized_utf8_request_id_is_rejected_before_upstream_write() {
    let dir = 创建临时目录("twinny-ticket-oversize");
    let fixture = dir.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .args(["tests/fixtures/bridge_ticket_limit_upstream.rs", "-o"])
            .arg(&fixture)
            .status()
            .unwrap()
            .success()
    );
    let mut bridge = Guard(
        Command::new(env!("CARGO_BIN_EXE_twinny-app-server-bridge"))
            .arg("--codex")
            .arg(&fixture)
            .arg("--cwd")
            .arg(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut input = 限时写入::新建(bridge.0.stdin.take().unwrap());
    let deadline = Instant::now() + Duration::from_secs(45);
    let stdout = bridge.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            match line {
                Ok(line) => {
                    let _ = tx.send(line);
                }
                Err(_) => break,
            }
        }
    });
    let id = format!("{}ab", "界".repeat(1365));
    assert_eq!(id.len(), 4097);
    input
        .写入(
            &mut bridge,
            json!({"type":"sendCancelable","ticket":1,"message":{"id":id,"method":"test/request"}})
                .to_string(),
            deadline,
        )
        .unwrap();
    loop {
        if let Some(status) = bridge.0.try_wait().unwrap() {
            assert!(!status.success());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "bridge did not reject oversized ID"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    input.结束();
    reader.join().unwrap();
    let frames: Vec<serde_json::Value> = rx
        .try_iter()
        .map(|line| serde_json::from_str(&line).unwrap())
        .collect();
    assert!(
        frames.iter().any(|frame| frame["type"] == "error"
            && frame["message"] == "Invalid or duplicate client message"),
        "missing safe rejection frame: {frames:?}"
    );
    assert!(
        !dir.join("requests").exists(),
        "oversized request reached upstream"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn 被阻塞的写入超时后回收子进程和线程() {
    let 目录 = 创建临时目录("twinny-ticket-stalled");
    let 夹具 = 目录.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .args(["tests/fixtures/bridge_ticket_limit_upstream.rs", "-o"])
            .arg(&夹具)
            .status()
            .unwrap()
            .success()
    );
    let mut 子进程 = Guard(
        Command::new(&夹具)
            .arg("--never-read")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut 写入 = 限时写入::新建(子进程.0.stdin.take().unwrap());
    let 起点 = Instant::now();
    let 结果 = 写入.写入(
        &mut 子进程,
        "x".repeat(2 * 1024 * 1024),
        起点 + Duration::from_secs(2),
    );
    assert!(
        结果
            .unwrap_err()
            .contains("bridge stdin write did not complete"),
        "应超时并回收写线程"
    );
    assert!(
        起点.elapsed() < Duration::from_secs(10),
        "清理未在期限内完成"
    );
    assert!(子进程.0.try_wait().unwrap().is_some());
    写入.结束();
    drop(子进程);
    let _ = std::fs::remove_dir_all(目录);
}

#[test]
fn 进程退出无法确认时限时返回错误() {
    let 起点 = Instant::now();
    let 结果 = 限时确认(起点 + Duration::from_millis(40), || Ok(false));
    assert!(结果.unwrap_err().contains("could not be confirmed"));
    assert!(起点.elapsed() < Duration::from_secs(1));
}
