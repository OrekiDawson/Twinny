use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct Guard(Child);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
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
            .spawn()
            .unwrap(),
    );
    // Keep both pipe ends open: neither EOF nor another message can trigger cleanup.
    let _stdin = bridge.0.stdin.take().unwrap();
    let _stdout = bridge.0.stdout.take().unwrap();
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
            assert!(!status.success(), "unread output must fail closed");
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
