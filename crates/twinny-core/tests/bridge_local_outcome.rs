use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[test]
fn 本地未知先提示且水位检查点保留原始通知和审批顺序() {
    let dir = std::env::temp_dir().join(format!(
        "twinny-local-outcome-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let exe = dir.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .args(["tests/fixtures/bridge_local_outcome_upstream.rs", "-o"])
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
            "--codex-home",
            dir.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            tx.send(serde_json::from_str::<Value>(&line.unwrap()).unwrap())
                .unwrap();
        }
    });
    let send = |input: &mut std::process::ChildStdin, value: Value| {
        writeln!(input, "{value}").unwrap();
        input.flush().unwrap();
    };
    let next = || {
        rx.recv_timeout(Duration::from_secs(10))
            .expect("bridge output timeout")
    };
    send(
        &mut input,
        json!({"type":"send","message":{"id":"init","method":"initialize","params":{}}}),
    );
    assert_eq!(next()["message"]["id"], "init");
    send(
        &mut input,
        json!({"type":"send","message":{"method":"initialized"}}),
    );
    send(
        &mut input,
        json!({"type":"goal/start","operationId":"op","threadId":"t","action":{"type":"get"},"requestTimeoutMs":1000,"completionTimeoutMs":0}),
    );
    let started = next();
    assert_eq!(started["type"], "goal/started");
    let generation = started["generation"].as_str().unwrap().to_owned();
    assert!(!generation.is_empty());
    assert_eq!(next()["message"]["method"], "fixture/goalPending");
    send(
        &mut input,
        json!({"type":"sendCancelable","ticket":1,"message":{"id":"external","method":"fixture/block","params":{"padding":"x".repeat(2*1024*1024)}}}),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !dir.join("ready").exists() {
        assert!(
            Instant::now() < deadline,
            "upstream did not write early events"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let local = next();
    assert_eq!(
        local,
        json!({"type":"goal/localOutcomeUnknown","operationId":"op","threadId":"t","generation":generation,"code":"CODEX_THREAD_GOAL_OUTCOME_UNKNOWN"})
    );
    assert!(!dir.join("gate").exists());
    std::fs::write(dir.join("gate"), "open").unwrap();
    let mut external = false;
    let mut notice = false;
    let mut approval = false;
    let mut approval_received = false;
    loop {
        let event = next();
        if event["message"]["id"] == "external" {
            assert!(!notice);
            external = true;
        } else if event["message"]["method"] == "fixture/notice" {
            assert!(external);
            notice = true;
        } else if event["message"]["id"] == "approval" {
            assert!(notice);
            approval = true;
            send(
                &mut input,
                json!({"type":"send","message":{"id":"approval","result":{"decision":"accept"}}}),
            );
        } else if event["message"]["method"] == "fixture/approvalReceived" {
            approval_received = true;
        } else if event["type"] == "goal/responseWatermarkApplied" {
            assert!(external && notice && approval);
            assert_eq!(event["operationId"], "op");
            assert_eq!(event["threadId"], "t");
            assert_eq!(event["generation"], generation);
            break;
        } else if event["type"] == "goal/event" {
            panic!("local unknown must not become a Goal terminal: {event}");
        } else if event["type"] == "goal/localOutcomeUnknown" {
            panic!("duplicate local notice: {event}");
        }
    }
    while !approval_received {
        approval_received = next()["message"]["method"] == "fixture/approvalReceived";
    }
    send(&mut input, json!({"type":"close"}));
    assert!(!child.wait().unwrap().success());
    drop(input);
    reader.join().unwrap();
    let tail: Vec<_> = rx.try_iter().collect();
    assert_eq!(
        tail.last(),
        Some(&json!({"type":"cleanup","status":"unknown","code":"PROCESS_CLEANUP_UNKNOWN"})),
        "{tail:?}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 没有响应水位时只发送本地提示且不伪造检查点() {
    let dir = std::env::temp_dir().join(format!(
        "twinny-local-no-watermark-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let exe = dir.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .args(["tests/fixtures/bridge_local_outcome_upstream.rs", "-o"])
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
            "--codex-home",
            dir.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let _ = tx.send(serde_json::from_str::<Value>(&line.unwrap()).unwrap());
        }
    });
    let send = |input: &mut std::process::ChildStdin, value: Value| {
        writeln!(input, "{value}").unwrap();
        input.flush().unwrap();
    };
    let next = || {
        rx.recv_timeout(Duration::from_secs(10))
            .expect("bridge output timeout")
    };
    send(
        &mut input,
        json!({"type":"send","message":{"id":"init","method":"initialize","params":{}}}),
    );
    assert_eq!(next()["message"]["id"], "init");
    send(
        &mut input,
        json!({"type":"send","message":{"method":"initialized"}}),
    );
    send(
        &mut input,
        json!({"type":"goal/start","operationId":"op","threadId":"t","action":{"type":"get"},"requestTimeoutMs":300,"completionTimeoutMs":0}),
    );
    let started = next();
    assert_eq!(started["type"], "goal/started");
    assert_eq!(next()["message"]["method"], "fixture/goalPending");
    let notice = next();
    assert_eq!(notice["type"], "goal/localOutcomeUnknown");
    assert_eq!(notice["generation"], started["generation"]);
    assert!(
        rx.recv_timeout(Duration::from_millis(300)).is_err(),
        "no checkpoint is possible without a response watermark"
    );
    send(&mut input, json!({"type":"close"}));
    assert!(!child.wait().unwrap().success());
    drop(input);
    reader.join().unwrap();
    let tail: Vec<_> = rx.try_iter().collect();
    assert_eq!(
        tail.last(),
        Some(&json!({"type":"cleanup","status":"unknown","code":"PROCESS_CLEANUP_UNKNOWN"})),
        "{tail:?}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 恢复请求未知带编号且审批可继续不伪造响应() {
    let dir = std::env::temp_dir().join(format!(
        "twinny-recovery-unknown-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let exe = dir.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .args(["tests/fixtures/bridge_recovery_unknown_upstream.rs", "-o"])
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
            "--codex-home",
            dir.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if tx
                .send(serde_json::from_str::<Value>(&line.unwrap()).unwrap())
                .is_err()
            {
                break;
            }
        }
    });
    let send = |input: &mut std::process::ChildStdin, value: Value| {
        writeln!(input, "{value}").unwrap();
        input.flush().unwrap();
    };
    let next = || {
        rx.recv_timeout(Duration::from_secs(10))
            .expect("bridge output timeout")
    };
    send(
        &mut input,
        json!({"type":"send","message":{"id":"init","method":"initialize","params":{}}}),
    );
    assert_eq!(next()["message"]["id"], "init");
    send(
        &mut input,
        json!({"type":"send","message":{"method":"initialized"}}),
    );
    send(
        &mut input,
        json!({"type":"goal/start","operationId":"op","threadId":"t","action":{"type":"recover"},"requestTimeoutMs":1000,"completionTimeoutMs":0}),
    );
    let started = next();
    assert_eq!(started["type"], "goal/started");
    use twinny_core::codex::goal_resume_lock::{目标租约, 锁范围};
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _runtime_guard = runtime.enter();
    assert!(目标租约::获取(&dir, 锁范围::运行, "t").is_err());
    assert!(目标租约::获取(&dir, 锁范围::恢复, "t").is_err());
    let other = 目标租约::获取(&dir, 锁范围::恢复, "other").unwrap();
    drop(other);
    send(
        &mut input,
        json!({"type":"goal/recoveryRequest","requestId":"request-a","operationId":"op","threadId":"t","method":"thread/goal/get","params":{"threadId":"t"},"requestTimeoutMs":300}),
    );
    let mut approval_seen = false;
    let mut approval_completed = false;
    let mut unknown = false;
    while !unknown || !approval_completed {
        let frame = next();
        if frame["message"]["id"] == "approval" {
            approval_seen = true;
            send(
                &mut input,
                json!({"type":"send","message":{"id":"approval","result":{"decision":"accept"}}}),
            );
        } else if frame["message"]["method"] == "fixture/approvalReceived" {
            approval_completed = true;
        } else if frame["type"] == "goal/recoveryLocalOutcomeUnknown" {
            assert_eq!(frame["requestId"], "request-a");
            assert_eq!(frame["generation"], started["generation"]);
            assert_eq!(frame["code"], "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN");
            unknown = true;
        } else if frame["type"] == "goal/recoveryResponse" || frame["type"] == "goal/event" {
            panic!("unknown must not settle the recovery or Goal: {frame}");
        }
    }
    assert!(approval_seen);
    // The explicit lease-lost command is local fencing, not evidence that the
    // upstream request stopped or that its write/lease has been released.
    send(
        &mut input,
        json!({"type":"goal/recoveryLeaseLost","requestId":"lost","operationId":"op","threadId":"t"}),
    );
    let lost = next();
    assert_eq!(lost["type"], "goal/recoveryResponse");
    assert_eq!(lost["requestId"], "lost");
    assert_eq!(lost["result"]["tracked"], true);
    assert!(目标租约::获取(&dir, 锁范围::运行, "t").is_err());
    assert!(目标租约::获取(&dir, 锁范围::恢复, "t").is_err());
    send(
        &mut input,
        json!({"type":"send","message":{"method":"fixture/release"}}),
    );
    loop {
        let frame = next();
        assert_ne!(
            frame["type"], "goal/recoveryResponse",
            "late result must not settle local unknown"
        );
        assert_ne!(
            frame["type"], "goal/event",
            "late result must not become a Goal terminal"
        );
        if frame["message"]["method"] == "fixture/released" {
            break;
        }
    }
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
    send(&mut input, json!({"type":"close"}));
    assert!(!child.wait().unwrap().success());
    drop(input);
    reader.join().unwrap();
    let tail: Vec<_> = rx.try_iter().collect();
    assert_eq!(
        tail.last(),
        Some(&json!({"type":"cleanup","status":"unknown","code":"PROCESS_CLEANUP_UNKNOWN"})),
        "{tail:?}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 恢复未知保留请求编号并在满额时拒绝新请求() {
    let dir = std::env::temp_dir().join(format!(
        "twinny-recovery-quota-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("quota-mode"), "yes").unwrap();
    let exe = dir.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .args(["tests/fixtures/bridge_recovery_unknown_upstream.rs", "-o"])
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
            "--codex-home",
            dir.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if tx
                .send(serde_json::from_str::<Value>(&line.unwrap()).unwrap())
                .is_err()
            {
                break;
            }
        }
    });
    let send = |input: &mut std::process::ChildStdin, value: Value| {
        writeln!(input, "{value}").unwrap();
        input.flush().unwrap();
    };
    let next = || {
        rx.recv_timeout(Duration::from_secs(10))
            .expect("bridge output timeout")
    };
    send(
        &mut input,
        json!({"type":"send","message":{"id":"init","method":"initialize","params":{}}}),
    );
    assert_eq!(next()["message"]["id"], "init");
    send(
        &mut input,
        json!({"type":"send","message":{"method":"initialized"}}),
    );
    for n in 0..64 {
        let thread = format!("t{n}");
        let operation = format!("op{n}");
        let request = format!("req{n}");
        send(
            &mut input,
            json!({"type":"goal/start","operationId":operation,"threadId":thread,"action":{"type":"recover"},"requestTimeoutMs":1000,"completionTimeoutMs":0}),
        );
        let started = next();
        assert_eq!(started["type"], "goal/started", "{started}");
        send(
            &mut input,
            json!({"type":"goal/recoveryRequest","requestId":request,"operationId":operation,"threadId":thread,"method":"thread/goal/get","params":{"threadId":thread},"requestTimeoutMs":50}),
        );
        let notice = next();
        assert_eq!(
            notice["type"], "goal/recoveryLocalOutcomeUnknown",
            "{notice}"
        );
        assert_eq!(notice["requestId"], request);
        assert_eq!(notice["generation"], started["generation"]);
    }
    send(
        &mut input,
        json!({"type":"goal/recoveryRequest","requestId":"overflow","operationId":"op0","threadId":"t0","method":"thread/goal/get","params":{"threadId":"t0"},"requestTimeoutMs":50}),
    );
    let rejected = next();
    assert_eq!(rejected["type"], "goal/recoveryResponse");
    assert_eq!(rejected["requestId"], "overflow");
    assert_eq!(rejected["error"]["code"], "GOAL_RECOVERY_UNAVAILABLE");
    send(&mut input, json!({"type":"close"}));
    assert!(!child.wait().unwrap().success());
    drop(input);
    reader.join().unwrap();
    let tail: Vec<_> = rx.try_iter().collect();
    assert_eq!(
        tail.last(),
        Some(&json!({"type":"cleanup","status":"unknown","code":"PROCESS_CLEANUP_UNKNOWN"})),
        "{tail:?}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 未决恢复请求占用字节预算并拒绝超额请求() {
    let dir = std::env::temp_dir().join(format!(
        "twinny-recovery-bytes-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("quota-mode"), "yes").unwrap();
    let exe = dir.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .args(["tests/fixtures/bridge_recovery_unknown_upstream.rs", "-o"])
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
            "--codex-home",
            dir.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if tx
                .send(serde_json::from_str::<Value>(&line.unwrap()).unwrap())
                .is_err()
            {
                break;
            }
        }
    });
    let send = |input: &mut std::process::ChildStdin, value: Value| {
        writeln!(input, "{value}").unwrap();
        input.flush().unwrap();
    };
    let next = || {
        rx.recv_timeout(Duration::from_secs(20))
            .expect("bridge output timeout")
    };
    send(
        &mut input,
        json!({"type":"send","message":{"id":"init","method":"initialize","params":{}}}),
    );
    assert_eq!(next()["message"]["id"], "init");
    send(
        &mut input,
        json!({"type":"send","message":{"method":"initialized"}}),
    );
    send(
        &mut input,
        json!({"type":"goal/start","operationId":"op","threadId":"t","action":{"type":"recover"},"requestTimeoutMs":1000,"completionTimeoutMs":0}),
    );
    assert_eq!(next()["type"], "goal/started");
    send(
        &mut input,
        json!({"type":"goal/recoveryRequest","requestId":"first","operationId":"op","threadId":"t","method":"thread/goal/get","params":{"threadId":"t","padding":"x".repeat(7 * 1024 * 1024)},"requestTimeoutMs":300}),
    );
    let unknown = next();
    assert_eq!(
        unknown["type"], "goal/recoveryLocalOutcomeUnknown",
        "{unknown}"
    );
    assert_eq!(unknown["requestId"], "first");
    send(
        &mut input,
        json!({"type":"goal/recoveryRequest","requestId":"overflow","operationId":"op","threadId":"t","method":"thread/goal/get","params":{"threadId":"t","padding":"x".repeat(2 * 1024 * 1024)},"requestTimeoutMs":300}),
    );
    let rejected = next();
    assert_eq!(rejected["type"], "goal/recoveryResponse", "{rejected}");
    assert_eq!(rejected["requestId"], "overflow");
    assert_eq!(
        rejected["error"]["message"],
        "recovery command byte budget exceeded"
    );
    send(&mut input, json!({"type":"close"}));
    assert!(!child.wait().unwrap().success());
    drop(input);
    reader.join().unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn 恢复写阻塞时失权仍持锁且审批在放行后继续() {
    let dir = std::env::temp_dir().join(format!(
        "twinny-recovery-blocked-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let exe = dir.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .args(["tests/fixtures/bridge_recovery_blocked_upstream.rs", "-o"])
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
            "--codex-home",
            dir.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if tx
                .send(serde_json::from_str::<Value>(&line.unwrap()).unwrap())
                .is_err()
            {
                break;
            }
        }
    });
    let send = |input: &mut std::process::ChildStdin, value: Value| {
        writeln!(input, "{value}").unwrap();
        input.flush().unwrap();
    };
    let next = || {
        rx.recv_timeout(Duration::from_secs(10))
            .expect("bridge output timeout")
    };
    send(
        &mut input,
        json!({"type":"send","message":{"id":"init","method":"initialize","params":{}}}),
    );
    assert_eq!(next()["message"]["id"], "init");
    send(
        &mut input,
        json!({"type":"send","message":{"method":"initialized"}}),
    );
    send(
        &mut input,
        json!({"type":"goal/start","operationId":"op","threadId":"t","action":{"type":"recover"},"requestTimeoutMs":1000,"completionTimeoutMs":0}),
    );
    let started = next();
    assert_eq!(started["type"], "goal/started");
    use twinny_core::codex::goal_resume_lock::{目标租约, 锁范围};
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _runtime_guard = runtime.enter();
    assert!(目标租约::获取(&dir, 锁范围::运行, "t").is_err());
    assert!(目标租约::获取(&dir, 锁范围::恢复, "t").is_err());
    let other = 目标租约::获取(&dir, 锁范围::恢复, "other").unwrap();
    drop(other);
    send(
        &mut input,
        json!({"type":"goal/recoveryRequest","requestId":"blocked","operationId":"op","threadId":"t","method":"thread/resume","params":{"threadId":"t","padding":"x".repeat(2*1024*1024)},"requestTimeoutMs":300}),
    );
    let (mut partial, mut approval, mut unknown) = (false, false, false);
    while !partial || !approval || !unknown {
        let frame = next();
        if frame["message"]["method"] == "fixture/partial" {
            partial = true;
        }
        if frame["message"]["id"] == "approval" {
            approval = true;
        }
        if frame["type"] == "goal/recoveryLocalOutcomeUnknown" {
            assert_eq!(frame["requestId"], "blocked");
            assert_eq!(frame["generation"], started["generation"]);
            unknown = true;
        }
    }
    send(
        &mut input,
        json!({"type":"goal/recoveryHandoff","requestId":"premature","operationId":"op","threadId":"t"}),
    );
    let rejected = loop {
        let frame = next();
        if frame["requestId"] == "premature" {
            break frame;
        }
    };
    assert_eq!(rejected["error"]["code"], "GOAL_RECOVERY_UNAVAILABLE");
    send(
        &mut input,
        json!({"type":"goal/recoveryLeaseLost","requestId":"lost","operationId":"op","threadId":"t"}),
    );
    let lost = next();
    assert_eq!(lost["requestId"], "lost");
    assert!(目标租约::获取(&dir, 锁范围::运行, "t").is_err());
    assert!(目标租约::获取(&dir, 锁范围::恢复, "t").is_err());
    std::fs::write(dir.join("gate"), "open").unwrap();
    loop {
        let frame = next();
        assert_ne!(frame["type"], "goal/event");
        if frame["message"]["method"] == "fixture/drained" {
            break;
        }
    }
    send(
        &mut input,
        json!({"type":"send","message":{"id":"approval","result":{"decision":"accept"}}}),
    );
    loop {
        let frame = next();
        if frame["message"]["method"] == "fixture/approvalReceived" {
            break;
        }
    }
    assert!(目标租约::获取(&dir, 锁范围::运行, "t").is_err());
    assert!(目标租约::获取(&dir, 锁范围::恢复, "t").is_err());
    send(&mut input, json!({"type":"close"}));
    assert!(!child.wait().unwrap().success());
    drop(input);
    reader.join().unwrap();
    let tail: Vec<_> = rx.try_iter().collect();
    assert_eq!(
        tail.last(),
        Some(&json!({"type":"cleanup","status":"unknown","code":"PROCESS_CLEANUP_UNKNOWN"})),
        "{tail:?}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}
