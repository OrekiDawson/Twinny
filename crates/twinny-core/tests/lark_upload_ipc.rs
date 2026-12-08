use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn 桥接进程拒绝无效输入且不输出令牌() {
    let binary = env!("CARGO_BIN_EXE_twinny-app-server-bridge");
    for request in [
        "{\"baseUrl\":\"https://evil.example\",\"token\":\"test-secret-token\",\"fileName\":\"x.png\",\"contentType\":\"image/png\",\"size\":3,\"kind\":\"image\",\"timeoutMs\":1000}\nabc",
        "{\"baseUrl\":\"https://open.feishu.cn/open-apis\",\"token\":\"test-secret-token\",\"fileName\":\"x.png\",\"contentType\":\"image/png\",\"size\":4,\"kind\":\"image\",\"timeoutMs\":1000}\nabc",
    ] {
        let mut child = Command::new(binary)
            .arg("--upload-lark")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(request.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["status"],
            "invalid"
        );
        assert!(!String::from_utf8_lossy(&output.stdout).contains("test-secret-token"));
        assert!(!String::from_utf8_lossy(&output.stderr).contains("test-secret-token"));
    }
}
