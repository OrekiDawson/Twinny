use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct Guard(Child);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match self.0.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                result => {
                    eprintln!("fixture cleanup unconfirmed: {result:?}");
                    return;
                }
            }
        }
    }
}

#[test]
fn single_frame_with_unread_stdout_has_bounded_shutdown() {
    let dir = std::env::temp_dir().join(format!(
        "twinny-stalled-{}-{}",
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
            .args(["tests/fixtures/bridge_stalled_output_upstream.rs", "-o"])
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
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    // Keep both pipe ends open: neither EOF nor another message can trigger cleanup.
    let _stdin = bridge.0.stdin.take().unwrap();
    let _stdout = bridge.0.stdout.take().unwrap();
    let _stderr = bridge.0.stderr.take().unwrap();
    let deadline = Instant::now() + Duration::from_secs(45);
    while !dir.join("sent").exists() {
        assert!(
            Instant::now() < deadline,
            "fixture did not send the large frame"
        );
        assert!(
            bridge.0.try_wait().unwrap().is_none(),
            "bridge exited before frame was sent"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    loop {
        if let Some(status) = bridge.0.try_wait().unwrap() {
            assert_eq!(
                status.code(),
                Some(2),
                "expected dedicated stdout stall exit code: {status:?}"
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "bridge remained stuck on a single output frame"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn 其他桥接错误不使用输出停滞退出码() {
    let mut 桥 = Guard(
        Command::new(env!("CARGO_BIN_EXE_twinny-app-server-bridge"))
            .arg("--invalid")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let 截止 = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(状态) = 桥.0.try_wait().unwrap() {
            assert_eq!(状态.code(), Some(1));
            break;
        }
        assert!(
            Instant::now() < 截止,
            "invalid arguments did not terminate bridge"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn 清理未知不使用输出停滞退出码() {
    let 目录 = std::env::temp_dir().join(format!(
        "twinny-cleanup-code-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&目录).unwrap();
    let 夹具 = 目录.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    assert!(
        Command::new("rustc")
            .args(["tests/fixtures/bridge_ticket_limit_upstream.rs", "-o"])
            .arg(&夹具)
            .status()
            .unwrap()
            .success()
    );
    let mut 桥 = Guard(
        Command::new(env!("CARGO_BIN_EXE_twinny-app-server-bridge"))
            .arg("--codex")
            .arg(&夹具)
            .arg("--cwd")
            .arg(&目录)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut 输入 = 桥.0.stdin.take().unwrap();
    writeln!(输入, "{{\"type\":\"close\"}}").unwrap();
    输入.flush().unwrap();
    let 截止 = Instant::now() + Duration::from_secs(45);
    loop {
        if let Some(状态) = 桥.0.try_wait().unwrap() {
            assert_eq!(状态.code(), Some(1), "清理未知必须保留普通失败码");
            break;
        }
        assert!(Instant::now() < 截止, "bridge did not close");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(输入);
    drop(桥);
    let _ = std::fs::remove_dir_all(目录);
}
