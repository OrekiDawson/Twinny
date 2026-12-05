use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static 夹具编号: AtomicU64 = AtomicU64::new(0);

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
            .args(["tests/fixtures/bridge_early_upstream.rs", "-o"])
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
    let (dir, mut child, mut input, rx, _reader) = start();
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
    assert!(child.wait().unwrap().success());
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
            child.kill().unwrap();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    output.extend(读取至关闭(&rx, Duration::from_secs(5)).expect("bridge stdout did not close"));
    reader.join().expect("bridge stdout reader failed");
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
        let _ = child.kill();
        let _ = child.wait();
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
    assert!(child.wait().unwrap().success());
    let tail = 读取至关闭(&rx, Duration::from_secs(5)).unwrap();
    reader.join().unwrap();
    assert!(
        !tail
            .iter()
            .any(|event| event["message"]["id"] == "external")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 提前响应和取消交错时保留后续通知审批顺序() {
    let (dir, mut child, mut input, rx, _reader) = start();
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
    assert!(child.wait().unwrap().success());
    std::fs::remove_dir_all(dir).unwrap();
}
