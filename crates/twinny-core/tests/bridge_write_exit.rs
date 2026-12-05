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
fn blocked_write_preserves_observed_notification_and_real_exit() {
    let dir = std::env::temp_dir().join(format!(
        "bridge-write-exit-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let exe = dir.join(format!("upstream{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .args(["tests/fixtures/write_exit_upstream.rs", "-o"])
            .arg(&exe)
            .status()
            .unwrap()
            .success()
    );
    let mut bridge = Guard(
        Command::new(env!("CARGO_BIN_EXE_twinny-app-server-bridge"))
            .arg("--codex")
            .arg(&exe)
            .arg("--cwd")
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
    let ready = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(ready["message"]["method"], "ready");
    writeln!(input, "{}", json!({"type":"sendCancelable","ticket":1,"message":{"id":"large","method":"fixture/request","params":{"payload":"x".repeat(2*1024*1024)}}})).unwrap();
    input.flush().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(45);
    let mut seen = Vec::new();
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
            Ok(frame) => seen.push(frame),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                panic!("bridge did not close in time: {seen:?}")
            }
        }
    }
    assert!(!bridge.0.wait().unwrap().success());
    drop(input);
    reader.join().unwrap();
    let notice = seen
        .iter()
        .position(|v| v["message"]["method"] == "before-exit");
    let exit = seen
        .iter()
        .position(|v| v["type"] == "exit" && v["code"] == 7);
    let cleanup = seen.iter().position(|v| v["type"] == "cleanup");
    assert!(
        matches!((notice, exit, cleanup), (Some(a), Some(b), Some(c)) if a < b && b < c),
        "missing or reordered events: {seen:?}"
    );
    assert!(seen.iter().any(|v| v["type"] == "error"
        && v["message"] == "Codex connection stopped; the request outcome may be unknown"));
    assert_eq!(seen[cleanup.unwrap()]["status"], "unknown");
    assert!(
        !seen.iter().any(|v| v["ticket"] == 1),
        "unconfirmed ticket must not be delivered"
    );
    let _ = std::fs::remove_dir_all(dir);
}
