use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[test]
fn 取消回收名额并隔离复用编号的迟到响应() {
    let path = std::env::temp_dir().join(format!(
        "twinny-cancel-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&path).unwrap();
    let exe = path.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .args(["tests/fixtures/cancel_upstream.rs", "-o"])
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
            path.to_str().unwrap(),
            "--codex-home",
            path.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let stdout = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = tx.send(serde_json::from_str::<Value>(&line).unwrap());
        }
    });
    let send = |input: &mut std::process::ChildStdin, value: Value| {
        writeln!(input, "{value}").unwrap();
        input.flush().unwrap();
    };
    let next = || {
        rx.recv_timeout(Duration::from_secs(10))
            .expect("bridge timeout")
    };
    // Forty unanswered requests exceed the connection's 32 active external slots.
    for n in 0..40 {
        send(
            &mut input,
            json!({"type":"sendCancelable","ticket":n+1,"message":{"id":"same","method":"test/hold","params":{"threadId":format!("old-{n}")}}}),
        );
        loop {
            if next()["message"]["method"] == "test/held" {
                break;
            }
        }
        send(&mut input, json!({"type":"cancelRequest","ticket":n+1}));
    }
    send(
        &mut input,
        json!({"type":"sendCancelable","ticket":41,"message":{"id":"blocked","method":"test/new","params":{"threadId":"old-0"}}}),
    );
    let blocked = next();
    assert_eq!(blocked["ticket"], 41);
    assert!(blocked["message"]["error"].is_object());
    send(
        &mut input,
        json!({"type":"sendCancelable","ticket":42,"message":{"id":"same","method":"test/new","params":{"threadId":"new"}}}),
    );
    send(&mut input, json!({"type":"cancelRequest","ticket":1}));
    send(
        &mut input,
        json!({"type":"send","message":{"method":"test/release","params":{"threadId":"new"}}}),
    );
    let mut received = false;
    loop {
        let event = next();
        if event["message"]["id"] == "same" {
            assert_eq!(event["message"]["result"], "new");
            received = true;
        }
        if event["message"]["method"] == "test/released" {
            break;
        }
    }
    assert!(received);
    send(&mut input, json!({"type":"close"}));
    assert!(child.wait().unwrap().success());
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn 写入未完成时取消等待令牌并隔离迟到响应() {
    let path = std::env::temp_dir().join(format!(
        "twinny-cancel-blocked-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&path).unwrap();
    let exe = path.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .args(["tests/fixtures/cancel_blocked_upstream.rs", "-o"])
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
            path.to_str().unwrap(),
            "--codex-home",
            path.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let stdout = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = tx.send(serde_json::from_str::<Value>(&line).unwrap());
        }
    });
    let (written_tx, written_rx) = mpsc::channel();
    let (started_tx, started_rx) = mpsc::channel();
    let writer = std::thread::spawn(move || {
        let first = json!({"type":"sendCancelable","ticket":1,"message":{"id":"same","method":"test/hold","params":{"threadId":"old","padding":"x".repeat(2 * 1024 * 1024)}}});
        writeln!(input, "{first}").unwrap();
        input.flush().unwrap();
        started_rx.recv().unwrap();
        for frame in [
            json!({"type":"cancelRequest","ticket":1}),
            json!({"type":"sendCancelable","ticket":2,"message":{"id":"same","method":"test/new","params":{"threadId":"new"}}}),
            json!({"type":"cancelRequest","ticket":1}),
            json!({"type":"send","message":{"method":"test/release","params":{"threadId":"new"}}}),
        ] {
            writeln!(input, "{frame}").unwrap();
        }
        input.flush().unwrap();
        written_tx.send(()).unwrap();
        input
    });
    let next = || {
        rx.recv_timeout(Duration::from_secs(10))
            .expect("bridge timeout")
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !path.join("blocked").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "fixture did not receive request"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    started_tx.send(()).unwrap();
    written_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    std::fs::write(path.join("gate"), "open").unwrap();
    let mut got_new = false;
    loop {
        let event = next();
        if event["message"]["id"] == "same" {
            assert_eq!(event["ticket"], 2);
            assert_eq!(event["message"]["result"], "new");
            got_new = true;
        }
        if event["message"]["method"] == "test/released" {
            break;
        }
    }
    assert!(got_new);
    let mut input = writer.join().unwrap();
    writeln!(
        input,
        "{}",
        json!({"type":"sendCancelable","ticket":1,"message":{"id":"another","method":"test/hold"}})
    )
    .unwrap();
    input.flush().unwrap();
    assert_eq!(next()["message"], "invalid or reused request ticket");
    assert!(!child.wait().unwrap().success());
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn 阻塞写入时关闭有界失败并回收上游() {
    let path = std::env::temp_dir().join(format!(
        "twinny-cancel-close-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&path).unwrap();
    let exe = path.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .args(["tests/fixtures/cancel_blocked_upstream.rs", "-o"])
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
            path.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let frame = json!({"type":"sendCancelable","ticket":1,"message":{"id":"same","method":"test/hold","params":{"padding":"x".repeat(2 * 1024 * 1024)}}});
        writeln!(input, "{frame}").unwrap();
        writeln!(input, "{{\"type\":\"close\"}}").unwrap();
        input.flush().unwrap();
        tx.send(()).unwrap();
    });
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let ready_deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !path.join("blocked").exists() {
        assert!(
            std::time::Instant::now() < ready_deadline,
            "fixture did not receive request"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(25);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if std::time::Instant::now() >= deadline {
            child.kill().unwrap();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(
        status.is_some_and(|s| !s.success()),
        "blocked write did not fail and close"
    );
    std::fs::remove_dir_all(path).unwrap();
}
