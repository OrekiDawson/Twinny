use std::io::{BufRead, Read};
use std::time::Duration;

use reqwest::blocking::{Client, multipart};
use serde_json::Value;

use crate::lark_upload::上传错误;

const HEADER_LIMIT: u64 = 64 * 1024;
const BODY_LIMIT: usize = 30 * 1024 * 1024;
const RESPONSE_LIMIT: u64 = 1024 * 1024;

struct FilePart {
    field: String,
    name: String,
    mime: String,
    bytes: Vec<u8>,
}

struct Request {
    base: String,
    token: String,
    path: String,
    fields: Vec<(String, String)>,
    query: Vec<(String, String)>,
    files: Vec<FilePart>,
    timeout: Duration,
}

pub fn 执行上传(input: impl BufRead) -> Result<Value, 上传错误> {
    执行使用(input, None, None)
}

fn 执行使用(
    mut input: impl BufRead,
    test_base: Option<&str>,
    test_timeout: Option<Duration>,
) -> Result<Value, 上传错误> {
    let mut header = Vec::new();
    input
        .by_ref()
        .take(HEADER_LIMIT + 1)
        .read_until(b'\n', &mut header)
        .map_err(|_| 上传错误::参数无效)?;
    if header.len() as u64 > HEADER_LIMIT || header.last() != Some(&b'\n') {
        return Err(上传错误::参数无效);
    }
    let value: Value = serde_json::from_slice(&header).map_err(|_| 上传错误::参数无效)?;
    let string = |obj: &Value, key: &str| {
        obj.get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or(上传错误::参数无效)
    };
    let base = string(&value, "baseUrl")?;
    if !matches!(
        base.as_str(),
        "https://open.feishu.cn/open-apis" | "https://open.larksuite.com/open-apis"
    ) {
        return Err(上传错误::参数无效);
    }
    let token = string(&value, "token")?;
    let path = string(&value, "path")?;
    let timeout = value
        .get("timeoutMs")
        .and_then(Value::as_u64)
        .filter(|v| (1..=120_000).contains(v))
        .ok_or(上传错误::参数无效)?;
    let pairs = |key: &str| -> Result<Vec<(String, String)>, 上传错误> {
        value
            .get(key)
            .and_then(Value::as_array)
            .ok_or(上传错误::参数无效)?
            .iter()
            .map(|pair| {
                let parts = pair
                    .as_array()
                    .filter(|a| a.len() == 2)
                    .ok_or(上传错误::参数无效)?;
                Ok((
                    parts[0].as_str().ok_or(上传错误::参数无效)?.to_owned(),
                    parts[1].as_str().ok_or(上传错误::参数无效)?.to_owned(),
                ))
            })
            .collect()
    };
    let fields = pairs("fields")?;
    let query = pairs("query")?;
    let specs = value
        .get("files")
        .and_then(Value::as_array)
        .filter(|v| v.len() <= 100)
        .ok_or(上传错误::参数无效)?;
    let mut files = Vec::new();
    let mut total = 0usize;
    for spec in specs {
        let size = spec
            .get("size")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or(上传错误::参数无效)?;
        total = total
            .checked_add(size)
            .filter(|n| *n <= BODY_LIMIT)
            .ok_or(上传错误::参数无效)?;
        let field = string(spec, "fieldName")?;
        let name = string(spec, "fileName")?;
        let mime = string(spec, "contentType")?;
        let mut bytes = vec![0; size];
        input
            .read_exact(&mut bytes)
            .map_err(|_| 上传错误::参数无效)?;
        files.push(FilePart {
            field,
            name,
            mime,
            bytes,
        });
    }
    let req = Request {
        base,
        token,
        path,
        fields,
        query,
        files,
        timeout: test_timeout.unwrap_or(Duration::from_millis(timeout)),
    };
    发送(req, test_base)
}

fn 发送(req: Request, test_base: Option<&str>) -> Result<Value, 上传错误> {
    if req.token.is_empty()
        || req.path.is_empty()
        || req.path.contains(['?', '#', '\\'])
        || req.path.chars().any(char::is_control)
    {
        return Err(上传错误::参数无效);
    }
    let base = test_base.unwrap_or(&req.base);
    let path = req.path.trim_start_matches('/');
    let mut url = reqwest::Url::parse(&format!("{}/{path}", base.trim_end_matches('/')))
        .map_err(|_| 上传错误::参数无效)?;
    if test_base.is_none()
        && (!url.path().starts_with("/open-apis/")
            || url.host_str()
                != reqwest::Url::parse(&req.base)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_owned))
                    .as_deref())
    {
        return Err(上传错误::参数无效);
    }
    if !req.query.is_empty() {
        url.query_pairs_mut().extend_pairs(req.query);
    }
    let mut form = multipart::Form::new();
    for (name, value) in req.fields {
        form = form.text(name, value);
    }
    for file in req.files {
        let part = multipart::Part::bytes(file.bytes)
            .file_name(file.name)
            .mime_str(&file.mime)
            .map_err(|_| 上传错误::参数无效)?;
        form = form.part(file.field, part);
    }
    let client = Client::builder()
        .timeout(req.timeout)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| 上传错误::参数无效)?;
    let mut response = client
        .post(url)
        .bearer_auth(&req.token)
        .multipart(form)
        .send()
        .map_err(|_| 上传错误::结果未知)?;
    let status = response.status();
    let retry_after_ms = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .and_then(|v| v.checked_mul(1000));
    let retry_after = response.headers().get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()).filter(|v| !v.contains(&req.token)).map(str::to_owned);
    let mut bytes = Vec::new();
    response
        .by_ref()
        .take(RESPONSE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| 上传错误::结果未知)?;
    if bytes.len() as u64 > RESPONSE_LIMIT {
        return Err(上传错误::结果未知);
    }
    let body: Value = match serde_json::from_slice(&bytes) {
        Ok(body) => body,
        Err(_) if status.is_client_error() => {
            Value::String(String::from_utf8_lossy(&bytes).into_owned())
        }
        Err(_) => return Err(上传错误::结果未知),
    };
    if status.is_client_error()
        || (status.is_success()
            && body
                .get("code")
                .and_then(Value::as_i64)
                .is_some_and(|code| code != 0))
    {
        let code = body
            .get("code")
            .and_then(Value::as_i64)
            .filter(|code| !code.to_string().contains(&req.token));
        let safe_body = (!包含令牌(&body, &req.token)).then_some(body);
        return Err(上传错误::服务端拒绝详情 {
            status: status.as_u16(),
            code,
            body: safe_body,
            retry_after_ms,
            retry_after,
        });
    }
    if !status.is_success() {
        return Err(上传错误::结果未知);
    }
    if 包含令牌(&body, &req.token) {
        return Err(上传错误::结果未知);
    }
    Ok(body)
}

fn 包含令牌(value: &Value, token: &str) -> bool {
    match value {
        Value::String(s) => s.contains(token),
        Value::Array(items) => items.iter().any(|v| 包含令牌(v, token)),
        Value::Object(items) => items
            .iter()
            .any(|(k, v)| k.contains(token) || 包含令牌(v, token)),
        _ => value.to_string().contains(token),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn header(base: &str) -> Value {
        serde_json::json!({"baseUrl":base,"token":"secret","path":"/drive/v1/upload",
            "fields":[["enabled","false"],["count","12"]],"query":[["q","a b"]],"timeoutMs":5000,
            "files":[{"fieldName":"a","fileName":"a.txt","contentType":"text/plain","size":3},
                     {"fieldName":"b","fileName":"b.txt","contentType":"text/plain","size":3}]})
    }

    #[test]
    fn 多文件字段查询和原始结果() {
        let (address, server) =
            crate::lark_upload::tests::fixture(r#"{"code":0,"extra":"kept"}"#, Duration::ZERO);
        let input = format!("{}\nabcdef", header("https://open.feishu.cn/open-apis"));
        let result = 执行使用(Cursor::new(input), Some(&address), None).unwrap();
        assert_eq!(result["extra"], "kept");
        let request = String::from_utf8(server.join().unwrap()).unwrap();
        assert!(request.starts_with("POST /drive/v1/upload?q=a+b "));
        for part in [
            "name=\"enabled\"",
            "false",
            "name=\"count\"",
            "12",
            "filename=\"a.txt\"",
            "abc",
            "filename=\"b.txt\"",
            "def",
        ] {
            assert!(request.contains(part));
        }
    }

    #[test]
    fn 拒绝不可信地址截断和业务错误() {
        let input = format!("{}\nabcdef", header("https://evil.example/open-apis"));
        assert_eq!(执行上传(Cursor::new(input)), Err(上传错误::参数无效));
        let input = format!("{}\nabc", header("https://open.feishu.cn/open-apis"));
        assert_eq!(执行上传(Cursor::new(input)), Err(上传错误::参数无效));
        let (address, server) =
            crate::lark_upload::tests::fixture(r#"{"code":42}"#, Duration::ZERO);
        let input = format!("{}\nabcdef", header("https://open.feishu.cn/open-apis"));
        assert!(matches!(
            执行使用(Cursor::new(input), Some(&address), None),
            Err(上传错误::服务端拒绝详情 { code: Some(42), .. })
        ));
        server.join().unwrap();
    }
}
