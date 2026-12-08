//! Test-only asset IPC executable; never packaged as the production bridge.
use std::io::{BufReader, Write};
use twinny_core::workspace_file;

#[allow(dead_code)]
mod lark_upload {
    mod actual {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/lark_upload.rs"));

        pub fn fixture(
            base: &str,
            token: &str,
            name: &str,
            mime: &str,
            file: 已验证文件,
            kind: 上传类型,
            timeout: std::time::Duration,
        ) -> Result<serde_json::Value, 上传错误> {
            if !可信地址(base) {
                return Err(上传错误::参数无效);
            }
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
            上传到指定地址(&address, token, name, mime, file, kind, timeout)
        }
    }
    pub use actual::fixture as 上传已验证文件;
    pub use actual::{上传类型, 上传错误, 已验证文件};
}

#[allow(dead_code)]
mod lark_asset_store {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/lark_asset_store.rs"
    ));
}

#[allow(dead_code)]
mod lark_asset_ipc {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/lark_asset_ipc.rs"
    ));
}

fn main() {
    if std::env::args_os().skip(1).collect::<Vec<_>>() != ["--upload-lark-asset"] {
        std::process::exit(2);
    }
    let result = lark_asset_ipc::执行(BufReader::new(std::io::stdin()));
    let _ = writeln!(std::io::stdout().lock(), "{result}");
}
