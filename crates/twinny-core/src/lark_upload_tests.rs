use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{
    上传到指定地址, 上传已验证文件, 上传类型, 上传错误, 可信地址, 已验证文件
};

pub(crate) fn fixture(
    response: &'static str,
    delay: Duration,
) -> (String, std::thread::JoinHandle<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut request = Vec::new();
        let mut buffer = [0; 4096];
        let body_start = loop {
            let n = stream.read(&mut buffer).unwrap();
            assert_ne!(n, 0);
            request.extend_from_slice(&buffer[..n]);
            if let Some(index) = request.windows(4).position(|x| x == b"\r\n\r\n") {
                break index + 4;
            }
        };
        let headers = String::from_utf8_lossy(&request[..body_start]);
        let length: usize = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse().unwrap())
            })
            .unwrap();
        while request.len() - body_start < length {
            let n = stream.read(&mut buffer).unwrap();
            assert_ne!(n, 0);
            request.extend_from_slice(&buffer[..n]);
        }
        std::thread::sleep(delay);
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            response.len(),
            response
        );
        request
    });
    (address, worker)
}

fn 文件() -> (std::path::PathBuf, 已验证文件) {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("twinny-upload-{}-{unique}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("image.png"), b"verified-original-bytes").unwrap();
    let file = 已验证文件::工作区(&root, Path::new("image.png")).unwrap();
    std::fs::write(root.join("image.png"), b"changed-after-read").unwrap();
    (root, file)
}

#[test]
fn 上传图片使用读取时字节及显式令牌() {
    let (root, file) = 文件();
    let (address, server) = fixture(r#"{"code":0,"data":{"image_key":"key-1"}}"#, Duration::ZERO);
    let key = 上传到指定地址(
        &address,
        "test-token",
        "image.png",
        "image/png",
        file,
        上传类型::图片,
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(key["data"]["image_key"], "key-1");
    let request = String::from_utf8(server.join().unwrap()).unwrap();
    assert!(request.starts_with("POST /im/v1/images "));
    assert!(
        request
            .to_ascii_lowercase()
            .contains("authorization: bearer test-token")
    );
    assert!(request.contains("name=\"image_type\""));
    assert!(request.contains("name=\"image\"; filename=\"image.png\""));
    assert!(request.contains("verified-original-bytes"));
    assert!(!request.contains("changed-after-read"));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn 文件上传和超时不会伪造成功() {
    let (root, file) = 文件();
    let (address, server) = fixture(r#"{"code":0,"data":{"file_key":"key-2"}}"#, Duration::ZERO);
    let kind = 上传类型::文件 {
        文件类型: "pdf".into(),
        时长毫秒: Some(123),
    };
    assert_eq!(
        上传到指定地址(
            &address,
            "token",
            "x.pdf",
            "application/pdf",
            file,
            kind,
            Duration::from_secs(5)
        )
        .unwrap()["data"]["file_key"],
        "key-2"
    );
    let request = String::from_utf8(server.join().unwrap()).unwrap();
    assert!(request.starts_with("POST /im/v1/files "));
    assert!(request.contains("name=\"duration\""));
    assert!(request.contains("123"));
    let file = 已验证文件::工作区(&root, Path::new("image.png")).unwrap();
    let (address, server) = fixture(
        r#"{"code":0,"data":{"image_key":"late"}}"#,
        Duration::from_millis(300),
    );
    assert_eq!(
        上传到指定地址(
            &address,
            "token",
            "image.png",
            "image/png",
            file,
            上传类型::图片,
            Duration::from_millis(80)
        ),
        Err(上传错误::结果未知)
    );
    server.join().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn 受限读取拒绝越界() {
    let (root, _) = 文件();
    assert!(已验证文件::工作区(&root, Path::new("../secret")).is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn 拒绝明文远程地址并区分服务端拒绝和无效响应() {
    let (root, file) = 文件();
    assert_eq!(
        上传已验证文件(
            "http://example.com",
            "secret",
            "x.png",
            "image/png",
            file,
            上传类型::图片,
            Duration::from_secs(1)
        ),
        Err(上传错误::参数无效)
    );
    for (body, expected) in [
        (r#"{"code":42}"#, 上传错误::服务端拒绝),
        (r#"{"code":0,"data":{}}"#, 上传错误::结果未知),
    ] {
        let file = 已验证文件::工作区(&root, Path::new("image.png")).unwrap();
        let (address, server) = fixture(body, Duration::ZERO);
        assert_eq!(
            上传到指定地址(
                &address,
                "token",
                "x.png",
                "image/png",
                file,
                上传类型::图片,
                Duration::from_secs(5)
            ),
            Err(expected)
        );
        server.join().unwrap();
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn 生产地址严格匹配并拒绝向本机发送令牌() {
    assert!(可信地址("https://open.feishu.cn/open-apis"));
    assert!(可信地址("https://open.larksuite.com/open-apis"));
    for address in [
        "https://evil.example/open-apis",
        "https://open.feishu.cn.evil.example/open-apis",
        "https://open.feishu.cn@evil.example/open-apis",
        "https://open.feishu.cn/open-apis?x=1",
        "http://open.feishu.cn/open-apis",
        "https://open.feishu.cn:443/open-apis",
    ] {
        assert!(!可信地址(address));
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let (root, file) = 文件();
    let address = format!("http://{}", listener.local_addr().unwrap());
    assert_eq!(
        上传已验证文件(
            &address,
            "sensitive-token",
            "x.png",
            "image/png",
            file,
            上传类型::图片,
            Duration::from_secs(1)
        ),
        Err(上传错误::参数无效)
    );
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    std::fs::remove_dir_all(root).unwrap();
}
