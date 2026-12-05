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
            json!({"type":"sendCancelable","ticket":format!("ticket-{n}"),"message":{"id":"same","method":"test/hold"}}),
        );
        send(
            &mut input,
            json!({"type":"cancelRequest","ticket":format!("ticket-{n}")}),
        );
        loop {
            if next()["message"]["method"] == "test/held" {
                break;
            }
        }
    }
    send(
        &mut input,
        json!({"type":"sendCancelable","ticket":"new","message":{"id":"same","method":"test/new"}}),
    );
    send(
        &mut input,
        json!({"type":"cancelRequest","ticket":"ticket-0"}),
    );
    send(
        &mut input,
        json!({"type":"send","message":{"method":"test/release"}}),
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
