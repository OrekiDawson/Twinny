use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn 正式桥忽略测试地址并拒绝本地端点() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let request = serde_json::json!({"baseUrl": address, "token": "test-secret-token", "fileName": "x.png", "contentType": "image/png", "size": 0, "kind": "image", "timeoutMs": 1000});
    let mut child = Command::new(env!("CARGO_BIN_EXE_twinny-app-server-bridge"))
        .arg("--upload-lark")
        .env("TWINNY_TEST_LARK_URL", &address)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["status"],
        "invalid"
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("test-secret-token"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("test-secret-token"));
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn 通用上传正式桥拒绝测试地址且不泄漏令牌() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let request = serde_json::json!({"baseUrl": address, "token": "secret-token", "path": "/drive/v1/upload", "fields": [], "query": [], "files": [], "timeoutMs": 1000});
    let mut child = Command::new(env!("CARGO_BIN_EXE_twinny-app-server-bridge"))
        .arg("--upload-lark-multipart").env("TWINNY_TEST_LARK_URL", &address)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["status"], "invalid");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("secret-token"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("secret-token"));
    assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
}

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
