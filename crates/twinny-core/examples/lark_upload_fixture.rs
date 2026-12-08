//! Test-only executable. Never packaged as the production bridge.
use std::io::{BufReader, Write};
use twinny_core::workspace_file;

#[allow(dead_code)]
mod lark_upload {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/lark_upload.rs"));

    pub fn fixture(
        _: &str,
        token: &str,
        name: &str,
        mime: &str,
        file: 已验证文件,
        kind: 上传类型,
        timeout: std::time::Duration,
    ) -> Result<serde_json::Value, 上传错误> {
        let address =
            std::env::var("TWINNY_TEST_LARK_URL").map_err(|_| 上传错误::参数无效)?;
        let url = reqwest::Url::parse(&address).map_err(|_| 上传错误::参数无效)?;
        if url.scheme() != "http"
            || url.host_str() != Some("127.0.0.1")
            || url.port().is_none()
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(上传错误::参数无效);
        }
        let timeout = if std::env::var_os("TWINNY_TEST_SHORT_TIMEOUT").is_some() {
            std::time::Duration::from_millis(100)
        } else {
            timeout
        };
        上传到指定地址(&address, token, name, mime, file, kind, timeout)
    }
}

#[allow(dead_code)]
mod lark_upload_ipc {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/lark_upload_ipc.rs"
    ));

    pub fn fixture(
        input: impl std::io::BufRead,
    ) -> Result<serde_json::Value, crate::lark_upload::上传错误> {
        执行上传使用(input, crate::lark_upload::fixture)
    }
}

#[allow(dead_code)]
mod lark_multipart {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/lark_multipart.rs"));
    pub fn fixture(input: impl std::io::BufRead) -> Result<serde_json::Value, crate::lark_upload::上传错误> {
        let address = std::env::var("TWINNY_TEST_LARK_URL").map_err(|_| 上传错误::参数无效)?;
        let url = reqwest::Url::parse(&address).map_err(|_| 上传错误::参数无效)?;
        if url.scheme() != "http" || url.host_str() != Some("127.0.0.1") || url.port().is_none()
            || url.path() != "/" || url.query().is_some() || url.fragment().is_some()
            || !url.username().is_empty() || url.password().is_some() { return Err(上传错误::参数无效); }
        let timeout = std::env::var_os("TWINNY_TEST_SHORT_TIMEOUT").map(|_| std::time::Duration::from_millis(100));
        执行使用(input, Some(&address), timeout)
    }
}

fn main() {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    if args != ["--upload-lark"] && args != ["--upload-lark-multipart"] {
        std::process::exit(2);
    }
    let result = if args == ["--upload-lark-multipart"] {
        lark_multipart::fixture(BufReader::new(std::io::stdin()))
    } else { lark_upload_ipc::fixture(BufReader::new(std::io::stdin())) };
    let _ = writeln!(
        std::io::stdout().lock(),
        "{}",
        lark_upload_ipc::协议响应(result)
    );
}
