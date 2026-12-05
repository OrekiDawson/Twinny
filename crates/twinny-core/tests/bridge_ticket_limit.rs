use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct Guard(Child);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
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
    let dir = std::env::temp_dir().join(format!(
        "twinny-ticket-{}-{}",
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
    let mut input = bridge.0.stdin.take().unwrap();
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
        writeln!(input, "{}", json!({"type":"sendCancelable","ticket":ticket,"message":{"id":id,"method":"test/request"}})).unwrap();
    }
    input.flush().unwrap();
    let line = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("approval missing");
    let frame: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(frame["message"]["id"], "approval");
    writeln!(
        input,
        "{}",
        json!({"type":"send","message":{"id":"approval","result":{}}})
    )
    .unwrap();
    input.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !dir.join("approval").exists() {
        assert!(
            Instant::now() < deadline,
            "approval reply was not forwarded"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    writeln!(
        input,
        "{}",
        json!({"type":"sendCancelable","ticket":33,"message":{"id":33,"method":"test/request"}})
    )
    .unwrap();
    input.flush().unwrap();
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
    reader.join().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn oversized_utf8_request_id_is_rejected_before_upstream_write() {
    let dir = std::env::temp_dir().join(format!(
        "twinny-ticket-oversize-{}-{}",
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
    let mut input = bridge.0.stdin.take().unwrap();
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
    writeln!(
        input,
        "{}",
        json!({"type":"sendCancelable","ticket":1,"message":{"id":id,"method":"test/request"}})
    )
    .unwrap();
    input.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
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
