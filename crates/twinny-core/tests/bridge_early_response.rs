use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static 夹具编号: AtomicU64 = AtomicU64::new(0);

struct 进程守卫(Child);

fn 限时等待进程(child: &mut Child, timeout: Duration) -> std::io::Result<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "bridge exit not confirmed",
            ));
        }
        std::thread::sleep(
            Duration::from_millis(10).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}

fn 终止并确认(child: &mut Child) -> std::io::Result<ExitStatus> {
    let kill_error = child.kill().err();
    限时等待进程(child, Duration::from_secs(2))
        .map_err(|error| std::io::Error::other(format!("{error}; kill error: {kill_error:?}")))
}

fn 等待桥接退出(child: &mut Child) -> std::io::Result<ExitStatus> {
    match 限时等待进程(child, Duration::from_secs(15)) {
        Ok(status) => Ok(status),
        Err(error) => {
            let cleanup = 终止并确认(child);
            Err(std::io::Error::other(format!(
                "{error}; cleanup: {cleanup:?}"
            )))
        }
    }
}

impl Drop for 进程守卫 {
    fn drop(&mut self) {
        if let Err(error) = 终止并确认(&mut self.0) {
            eprintln!("test process cleanup unconfirmed: {error}");
        }
    }
}

fn start() -> (
    std::path::PathBuf,
    Child,
    ChildStdin,
    Receiver<Value>,
    std::thread::JoinHandle<()>,
) {
    let dir = loop {
        let dir = std::env::temp_dir().join(format!(
            "twinny-early-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            夹具编号.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::create_dir(&dir) {
            Ok(()) => break dir,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("cannot create fixture directory: {error}"),
        }
    };
    let exe = dir.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .args(["tests/fixtures/bridge_early_response_upstream.rs", "-o"])
            .arg(&exe)
            .status()
            .unwrap()
            .success()
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_twinny-app-server-bridge"))
        .args([
            "--codex",
            exe.to_str().unwrap(),
            "--cwd",
            dir.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let input = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let line = line.expect("bridge stdout read failed");
            let _ = tx.send(serde_json::from_str(&line).unwrap());
        }
    });
    (dir, child, input, rx, reader)
}

fn 读取至关闭(
    rx: &Receiver<Value>,
    timeout: Duration,
) -> Result<Vec<Value>, RecvTimeoutError> {
    let deadline = Instant::now() + timeout;
    let mut output = Vec::new();
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(RecvTimeoutError::Timeout);
        }
        match rx.recv_timeout(deadline.duration_since(now)) {
            Ok(value) => output.push(value),
            Err(RecvTimeoutError::Disconnected) => return Ok(output),
            Err(RecvTimeoutError::Timeout) => return Err(RecvTimeoutError::Timeout),
        }
    }
}

fn 断言清理尾帧(tail: &[Value]) {
    assert_eq!(
        tail.last(),
        Some(&json!({"type":"cleanup","status":"unknown","code":"PROCESS_CLEANUP_UNKNOWN"})),
        "{tail:?}"
    );
    assert_eq!(
        tail.iter()
            .filter(|event| event["type"] == "cleanup")
            .count(),
        1
    );
}

#[test]
fn 进程等待超时后仍可确认回收() {
    let (dir, mut child, input, rx, reader) = start();
    let started = Instant::now();
    let error = 限时等待进程(&mut child, Duration::from_millis(40)).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    终止并确认(&mut child).expect("bridge cleanup unconfirmed");
    assert!(started.elapsed() < Duration::from_secs(5));
    drop(input);
    读取至关闭(&rx, Duration::from_secs(5)).expect("stdout did not close after cleanup");
    reader.join().unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 等待通道关闭时接收迟到尾帧并限制等待时间() {
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        tx.send(json!({"tail": true})).unwrap();
    });
    assert_eq!(
        读取至关闭(&rx, Duration::from_secs(1)).unwrap(),
        vec![json!({"tail": true})]
    );
    reader.join().unwrap();
    let (_tx, rx) = mpsc::channel();
    assert!(matches!(
        读取至关闭(&rx, Duration::from_millis(30)),
        Err(RecvTimeoutError::Timeout)
    ));
}

fn send(input: &mut ChildStdin, value: Value) {
    writeln!(input, "{value}").unwrap();
    input.flush().unwrap();
}

fn request() -> Value {
    json!({"type":"sendCancelable","ticket":1,"message":{"id":"external","method":"test/early","params":{"padding":"x".repeat(2 * 1024 * 1024)}}})
}

fn wait_early(dir: &std::path::Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !dir.join("early").exists() {
        assert!(
            Instant::now() < deadline,
            "fixture failed to send early events"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn 提前响应及后续审批在写入确认后顺序交付() {
    let (dir, mut child, mut input, rx, reader) = start();
    send(&mut input, request());
    wait_early(&dir);
    assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
    std::fs::write(dir.join("gate"), "open").unwrap();
    let next = || {
        rx.recv_timeout(Duration::from_secs(10))
            .expect("bridge output timeout")
    };
    let response = next();
    assert_eq!(response["ticket"], 1);
    assert_eq!(
        response["message"],
        json!({"id":"external","result":"early"})
    );
    assert_eq!(next()["message"]["method"], "test/after");
    let approval = next();
    assert_eq!(approval["message"]["id"], "approval-id");
    assert_eq!(approval["message"]["method"], "test/approval");
    send(
        &mut input,
        json!({"type":"send","message":{"id":"approval-id","result":{"decision":"accept"}}}),
    );
    assert_eq!(next()["message"]["method"], "test/approvalReceived");
    send(&mut input, json!({"type":"close"}));
    assert!(等待桥接退出(&mut child).unwrap().success());
    let tail = 读取至关闭(&rx, Duration::from_secs(5)).unwrap();
    reader.join().unwrap();
    断言清理尾帧(&tail);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 写入确认超时丢弃提前响应并回收上游() {
    let (dir, mut child, mut input, rx, reader) = start();
    let started = Instant::now();
    send(&mut input, request());
    send(&mut input, json!({"type":"cancelRequest","ticket":1}));
    wait_early(&dir);
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut output = Vec::new();
    let status = loop {
        while let Ok(value) = rx.try_recv() {
            output.push(value);
        }
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() >= deadline {
            终止并确认(&mut child).expect("bridge cleanup unconfirmed");
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    output.extend(读取至关闭(&rx, Duration::from_secs(5)).expect("bridge stdout did not close"));
    reader.join().expect("bridge stdout reader failed");
    断言清理尾帧(&output);
    assert!(
        status.is_some_and(|status| !status.success()),
        "bridge did not terminate"
    );
    assert!(
        started.elapsed() >= Duration::from_secs(9),
        "write failed before bridge deadline"
    );
    assert!(
        output.iter().any(|event| event["type"] == "error"
            && event["message"]
                .as_str()
                .is_some_and(|s| s.contains("outcome unknown"))),
        "{output:?}"
    );
    assert!(
        !output
            .iter()
            .any(|event| event["message"]["id"] == "external"),
        "{output:?}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 写入阻塞时接受取消并保留后续通知和审批顺序() {
    let (dir, mut child, mut input, rx, reader) = start();
    send(&mut input, request());
    wait_early(&dir);

    // Fill more than the eight-frame bridge input channel. Completion proves
    // the bridge consumed cancellation while the upstream write was blocked.
    let (done, completed) = mpsc::channel();
    let writer = std::thread::spawn(move || {
        let cancel = format!(
            "{{\"type\":\"cancelRequest\",\"ticket\":1{}}}\n",
            " ".repeat(256 * 1024)
        );
        for _ in 0..12 {
            input.write_all(cancel.as_bytes()).unwrap();
        }
        input.flush().unwrap();
        done.send(input).unwrap();
    });
    let input = completed.recv_timeout(Duration::from_secs(5));
    if input.is_err() {
        std::fs::write(dir.join("gate"), "open").unwrap();
        终止并确认(&mut child).expect("bridge cleanup unconfirmed; writer detached");
        let _ = writer.join();
        panic!("bridge did not consume cancellation during blocked write");
    }
    let mut input = input.unwrap();
    writer.join().unwrap();
    assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
    std::fs::write(dir.join("gate"), "open").unwrap();
    let next = || {
        rx.recv_timeout(Duration::from_secs(10))
            .expect("bridge output timeout")
    };
    assert_eq!(next()["message"]["method"], "test/after");
    let approval = next();
    assert_eq!(approval["message"]["id"], "approval-id");
    assert_eq!(approval["message"]["method"], "test/approval");
    send(
        &mut input,
        json!({"type":"send","message":{"id":"approval-id","result":{"decision":"accept"}}}),
    );
    assert_eq!(next()["message"]["method"], "test/approvalReceived");
    send(&mut input, json!({"type":"close"}));
    assert!(等待桥接退出(&mut child).unwrap().success());
    let tail = 读取至关闭(&rx, Duration::from_secs(5)).unwrap();
    reader.join().unwrap();
    断言清理尾帧(&tail);
    assert!(
        !tail
            .iter()
            .any(|event| event["message"]["id"] == "external")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

fn 初始化取消后封存连接并隔离迟到响应(提前响应: bool, 写入后取消: bool) {
    let 夹具目录 = std::env::temp_dir().join(format!(
        "twinny-init-cancel-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        夹具编号.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir(&夹具目录).unwrap();
    if 提前响应 {
        std::fs::write(夹具目录.join("early-mode"), "yes").unwrap();
    }
    let exe = 夹具目录.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .args(["tests/fixtures/bridge_init_cancel_upstream.rs", "-o"])
            .arg(&exe)
            .status()
            .unwrap()
            .success()
    );
    let mut 桥接进程 = 进程守卫(
        Command::new(env!("CARGO_BIN_EXE_twinny-app-server-bridge"))
            .args([
                "--codex",
                exe.to_str().unwrap(),
                "--cwd",
                夹具目录.to_str().unwrap(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut 桥接输入 = 桥接进程.0.stdin.take().unwrap();
    let (tx, 输出接收端) = mpsc::channel();
    let stdout = 桥接进程.0.stdout.take().unwrap();
    let 输出读取线程 = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if tx
                .send(serde_json::from_str::<Value>(&line.unwrap()).unwrap())
                .is_err()
            {
                break;
            }
        }
    });
    let init = json!({"type":"sendCancelable","ticket":1,"message":{"id":"init-old","method":"initialize","params":{"padding":"x".repeat(2 * 1024 * 1024)}}});
    writeln!(桥接输入, "{init}").unwrap();
    桥接输入.flush().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !夹具目录.join("early").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "fixture did not receive initialize"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let next = || {
        输出接收端
            .recv_timeout(Duration::from_secs(10))
            .expect("bridge output timeout")
    };
    if 写入后取消 {
        std::fs::write(夹具目录.join("gate"), "open").unwrap();
        loop {
            let event = next();
            assert_ne!(event["message"]["id"], "init-old");
            if event["message"]["method"] == "fixture/written" {
                break;
            }
        }
        send(&mut 桥接输入, json!({"type":"cancelRequest","ticket":1}));
    } else {
        let (done, completed) = mpsc::channel();
        let writer = std::thread::spawn(move || {
            let cancel = format!(
                "{{\"type\":\"cancelRequest\",\"ticket\":1{}}}\n",
                " ".repeat(256 * 1024)
            );
            for _ in 0..12 {
                桥接输入.write_all(cancel.as_bytes()).unwrap();
            }
            桥接输入.flush().unwrap();
            done.send(桥接输入).unwrap();
        });
        let returned = completed.recv_timeout(Duration::from_secs(5));
        if returned.is_err() {
            std::fs::write(夹具目录.join("gate"), "open").unwrap();
            终止并确认(&mut 桥接进程.0).expect("bridge cleanup unconfirmed; writer detached");
            let _ = writer.join();
            panic!("bridge did not consume cancellation during initialize write");
        }
        桥接输入 = returned.unwrap();
        writer.join().unwrap();
        std::fs::write(夹具目录.join("gate"), "open").unwrap();
        let mut written = false;
        while !written {
            let event = next();
            assert_ne!(
                event["message"]["id"], "init-old",
                "cancelled initialize response leaked"
            );
            written = event["message"]["method"] == "fixture/written";
        }
    }
    std::fs::write(夹具目录.join("release-old"), "open").unwrap();
    loop {
        let event = next();
        assert_ne!(
            event["message"]["id"], "init-old",
            "cancelled response leaked"
        );
        if event["message"]["method"] == "fixture/oldReleased" {
            break;
        }
    }
    send(
        &mut 桥接输入,
        json!({"type":"send","message":{"id":"init-old","method":"fixture/probe"}}),
    );
    let probe = next();
    assert_eq!(probe["message"]["id"], "init-old");
    assert!(probe["message"]["error"].is_object());
    send(
        &mut 桥接输入,
        json!({
            "type":"goal/run", "operationId":"uninitialized", "threadId":"t",
            "action":{"type":"get"}, "requestTimeoutMs":10000, "completionTimeoutMs":0,
            "resumeParams":{"threadId":"t"}, "settingsParams":{"threadId":"t"},
            "model":"m", "modelProvider":"p", "reasoningEffort":null
        }),
    );
    let rejected = next();
    assert_eq!(rejected["type"], "goal/rejected");
    assert_eq!(rejected["operationId"], "uninitialized");
    assert_eq!(rejected["message"], "connection is not initialized");
    writeln!(桥接输入, "{}", json!({"type":"close"})).unwrap();
    桥接输入.flush().unwrap();
    assert!(等待桥接退出(&mut 桥接进程.0).unwrap().success());
    drop(桥接输入);
    let tail = 读取至关闭(&输出接收端, Duration::from_secs(5)).unwrap();
    输出读取线程.join().unwrap();
    断言清理尾帧(&tail);
    std::fs::remove_dir_all(夹具目录).unwrap();
}

#[test]
fn 初始化写入中取消后封存连接() {
    初始化取消后封存连接并隔离迟到响应(false, false);
}

#[test]
fn 初始化响应提前入队时取消仍隔离旧响应() {
    初始化取消后封存连接并隔离迟到响应(true, false);
}

#[test]
fn 初始化写入确认后取消仍封存连接() {
    初始化取消后封存连接并隔离迟到响应(false, true);
}

#[test]
fn 提前响应和取消交错时保留后续通知审批顺序() {
    let (dir, mut child, mut input, rx, reader) = start();
    send(&mut input, request());
    wait_early(&dir);
    send(&mut input, json!({"type":"cancelRequest","ticket":1}));
    std::fs::write(dir.join("gate"), "open").unwrap();
    let next = || {
        rx.recv_timeout(Duration::from_secs(10))
            .expect("bridge output timeout")
    };
    let first = next();
    let notification = if first["message"]["id"] == "external" {
        assert_eq!(first["ticket"], 1);
        assert_eq!(first["message"]["result"], "early");
        next()
    } else {
        first
    };
    assert_eq!(notification["message"]["method"], "test/after");
    let approval = next();
    assert_eq!(approval["message"]["id"], "approval-id");
    assert_eq!(approval["message"]["method"], "test/approval");
    send(
        &mut input,
        json!({"type":"send","message":{"id":"approval-id","result":{"decision":"accept"}}}),
    );
    assert_eq!(next()["message"]["method"], "test/approvalReceived");
    send(&mut input, json!({"type":"close"}));
    assert!(等待桥接退出(&mut child).unwrap().success());
    let tail = 读取至关闭(&rx, Duration::from_secs(5)).unwrap();
    reader.join().unwrap();
    断言清理尾帧(&tail);
    std::fs::remove_dir_all(dir).unwrap();
}
