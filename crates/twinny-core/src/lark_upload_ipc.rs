use std::io::{BufRead, Read};
use std::time::Duration;

use serde_json::Value;

use crate::lark_upload::{上传已验证文件, 上传类型, 上传错误, 已验证文件};

const 请求头上限: u64 = 16 * 1024;
const 文件上限: usize = 30 * 1024 * 1024;

/// 请求头为一行 JSON，随后是声明长度的受限读取字节。不得记录请求头。
pub fn 执行上传(输入: impl BufRead) -> Result<Value, 上传错误> {
    执行上传使用(输入, 上传已验证文件)
}

pub fn 协议响应(result: Result<Value, 上传错误>) -> Value {
    match result {
        Ok(raw) => serde_json::json!({"status": "ok", "raw": raw}),
        Err(上传错误::参数无效) => serde_json::json!({"status": "invalid"}),
        Err(上传错误::服务端拒绝) => serde_json::json!({"status": "rejected"}),
        Err(上传错误::服务端拒绝详情 {
            status,
            code,
            body,
            retry_after_ms,
            retry_after,
        }) => {
            serde_json::json!({"status":"rejected", "detail":{"status":status,"code":code,"responseBody":body,"retryAfterMs":retry_after_ms,"retryAfter":retry_after}})
        }
        Err(上传错误::结果未知) => serde_json::json!({"status": "unknown"}),
    }
}

fn 执行上传使用(
    mut 输入: impl BufRead,
    upload: impl FnOnce(
        &str,
        &str,
        &str,
        &str,
        已验证文件,
        上传类型,
        Duration,
    ) -> Result<Value, 上传错误>,
) -> Result<Value, 上传错误> {
    let mut header = Vec::new();
    输入
        .by_ref()
        .take(请求头上限 + 1)
        .read_until(b'\n', &mut header)
        .map_err(|_| 上传错误::参数无效)?;
    if header.len() as u64 > 请求头上限 || header.last() != Some(&b'\n') {
        return Err(上传错误::参数无效);
    }
    let value: Value = serde_json::from_slice(&header).map_err(|_| 上传错误::参数无效)?;
    let string = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_str)
            .ok_or(上传错误::参数无效)
    };
    let size = value
        .get("size")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n <= 文件上限)
        .ok_or(上传错误::参数无效)?;
    let timeout = value
        .get("timeoutMs")
        .and_then(Value::as_u64)
        .filter(|n| (1..=120_000).contains(n))
        .ok_or(上传错误::参数无效)?;
    let kind = match string("kind")? {
        "image" => 上传类型::图片,
        "file" => 上传类型::文件 {
            文件类型: string("fileType")?.to_owned(),
            时长毫秒: match value.get("durationMs") {
                None | Some(Value::Null) => None,
                Some(v) => Some(v.as_u64().ok_or(上传错误::参数无效)?),
            },
        },
        _ => return Err(上传错误::参数无效),
    };
    let mut bytes = vec![0; size];
    输入
        .read_exact(&mut bytes)
        .map_err(|_| 上传错误::参数无效)?;
    upload(
        string("baseUrl")?,
        string("token")?,
        string("fileName")?,
        string("contentType")?,
        已验证文件::已读取字节(bytes)?,
        kind,
        Duration::from_millis(timeout),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn 协议解析后使用原始字节上传并保留完整响应() {
        for (kind, key, response) in [
            (
                "image",
                "image_key",
                r#"{"code":0,"data":{"image_key":"img"},"extra":"retained"}"#,
            ),
            (
                "file",
                "file_key",
                r#"{"code":0,"data":{"file_key":"file"},"extra":"retained"}"#,
            ),
        ] {
            let (address, server) = crate::lark_upload::tests::fixture(response, Duration::ZERO);
            let header = serde_json::json!({"size": 8, "timeoutMs": 5000, "kind": kind,
                "fileType": "pdf", "durationMs": 123, "baseUrl": address,
                "token": "fixture-token", "fileName": "x.pdf", "contentType": "application/pdf"});
            let input = format!("{header}\noriginal");
            let raw =
                执行上传使用(Cursor::new(input), crate::lark_upload::测试上传到指定地址).unwrap();
            assert_eq!(raw["extra"], "retained");
            assert!(raw["data"][key].is_string());
            let request = String::from_utf8(server.join().unwrap()).unwrap();
            assert!(
                request
                    .to_ascii_lowercase()
                    .contains("authorization: bearer fixture-token")
            );
            assert!(request.contains("original"));
            if kind == "file" {
                assert!(request.contains("name=\"file_type\""));
                assert!(request.contains("name=\"duration\""));
            }
        }
    }

    #[test]
    fn 拒绝截断超限及不可信目的地() {
        for input in [
            br#"{"size":4,"timeoutMs":100,"kind":"image","baseUrl":"https://evil.example","token":"secret","fileName":"x","contentType":"image/png"}
abc"#.as_slice(),
            br#"{"size":31457281,"timeoutMs":100,"kind":"image"}
"#.as_slice(),
            br#"{"size":0,"timeoutMs":100,"kind":"image","baseUrl":"https://evil.example","token":"secret","fileName":"x","contentType":"image/png"}
"#.as_slice(),
        ] {
            assert_eq!(执行上传(Cursor::new(input)), Err(上传错误::参数无效));
        }
    }
}
