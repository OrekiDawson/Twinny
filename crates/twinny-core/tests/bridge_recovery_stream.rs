use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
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
    let dir = std::env::temp_dir().join(format!(
        "twinny-recovery-stream-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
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
    let (tx, rx) = mpsc::channel();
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
        }
        if frame["message"]["method"] == "fixture/before" {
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
    std::fs::write(dir.join("gate"), "open").unwrap();
    while next()["message"]["method"] != "fixture/end" {}
    send(&mut input, json!({"type":"close"}));
    assert!(!bridge.0.wait().unwrap().success());
    drop(input);
    reader.join().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
