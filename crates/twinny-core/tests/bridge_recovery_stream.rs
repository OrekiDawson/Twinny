use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    mpsc,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

struct Guard(Child);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn 恢复响应在持续通知时可交付并保持先前审批和通知顺序() {
    检查恢复响应(false);
}

#[test]
fn 恢复响应在受控慢读取时保留审批和通知顺序() {
    检查恢复响应(true);
}

fn 检查恢复响应(慢读取: bool) {
    static NEXT_DIR: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "twinny-recovery-stream-{}-{}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    if 慢读取 {
        std::fs::write(dir.join("large"), "enabled").unwrap();
    }
    let fixture = dir.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .args(["tests/fixtures/bridge_recovery_stream_upstream.rs", "-o"])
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
            .arg("--codex-home")
            .arg(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut input = bridge.0.stdin.take().unwrap();
    let stdout = bridge.0.stdout.take().unwrap();
    // Bound the test consumer as well as the real OS pipes. This ensures the
    // reader cannot silently accumulate the stream while the test pauses.
    let (tx, rx) = mpsc::sync_channel(1);
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let line = line.unwrap();
            if tx
                .send(serde_json::from_str::<Value>(&line).unwrap())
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
            .expect("bridge output timed out")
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
        json!({"type":"goal/start","operationId":"op","threadId":"t","action":{"type":"recover"},"requestTimeoutMs":10000,"completionTimeoutMs":0}),
    );
    assert_eq!(next()["type"], "goal/started");
    send(
        &mut input,
        json!({"type":"goal/recoveryRequest","requestId":"req","operationId":"op","threadId":"t","method":"thread/goal/get","params":{"threadId":"t"},"requestTimeoutMs":10000}),
    );
    let (mut started, mut approval, mut before) = (false, false, 0);
    loop {
        let frame = next();
        if frame["message"]["method"] == "turn/started" {
            started = true;
        }
        if frame["message"]["id"] == "approval" {
            assert!(started);
            approval = true;
            send(
                &mut input,
                json!({"type":"send","message":{"id":"approval","result":{}}}),
            );
            if 慢读取 {
                // The fixture writes a large prefix before this marker. Keep
                // the bounded consumer paused until it has emitted the reply.
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                while !dir.join("prepared").exists() {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "fixture did not emit response"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        if frame["message"]["method"] == "fixture/before" {
            assert_eq!(frame["message"]["params"]["n"], before);
            before += 1;
        }
        if frame["type"] == "goal/recoveryResponse" && frame["requestId"] == "req" {
            assert!(started && approval);
            assert_eq!(before, 30);
            assert_eq!(frame["result"]["goal"]["status"], "paused");
            assert!(!dir.join("gate").exists());
            break;
        }
    }
    // Keep the fixture's notification producer running throughout begin,
    // activation and ready; those replies cannot depend on stopping the stream.
    for (id, command) in [
        (
            "begin",
            json!({"type":"goal/recoveryBegin","requestId":"begin","operationId":"op","threadId":"t"}),
        ),
        (
            "activate",
            json!({"type":"goal/recoveryRequest","requestId":"activate","operationId":"op","threadId":"t","method":"thread/goal/set","params":{"threadId":"t","status":"active"},"requestTimeoutMs":10000}),
        ),
        (
            "ready",
            json!({"type":"goal/recoveryReady","requestId":"ready","operationId":"op","threadId":"t"}),
        ),
    ] {
        send(&mut input, command);
        let mut active_seen = false;
        loop {
            let frame = next();
            if frame["type"] == "goal/event"
                && frame["event"]["type"] == "changed"
                && frame["event"]["goal"]["status"] == "active"
            {
                active_seen = true;
            }
            if frame["type"] == "goal/recoveryResponse" && frame["requestId"] == id {
                assert!(frame.get("error").is_none(), "{frame}");
                if id == "activate" {
                    assert!(active_seen);
                }
                assert!(!dir.join("gate").exists());
                break;
            }
        }
    }
    std::fs::write(dir.join("gate"), "open").unwrap();
    while next()["message"]["method"] != "fixture/end" {}
    send(&mut input, json!({"type":"close"}));
    assert!(!bridge.0.wait().unwrap().success());
    drop(input);
    drop(rx);
    reader.join().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
