use std::path::Path;
use std::time::Duration;

use reqwest::blocking::{Client, multipart};
use serde_json::Value;

use crate::workspace_file;

const 文件上限: usize = 30 * 1024 * 1024;
const 响应上限: u64 = 1024 * 1024;

/// 上传时不再打开原路径。字节构造函数的调用方须保证读取权限。
pub struct 已验证文件(Vec<u8>);

impl 已验证文件 {
    pub fn 工作区(root: &Path, relative: &Path) -> std::io::Result<Self> {
        workspace_file::read_workspace_file(root, relative, 文件上限).map(Self)
    }

    pub fn 生成图片(root: &Path, relative: &Path) -> std::io::Result<Self> {
        workspace_file::read_generated_image(root, relative, 文件上限).map(Self)
    }

    /// 接收调用方已经通过受限读取取得的字节，不重新打开文件。
    pub fn 已读取字节(bytes: Vec<u8>) -> Result<Self, 上传错误> {
        if bytes.len() > 文件上限 {
            return Err(上传错误::参数无效);
        }
        Ok(Self(bytes))
    }
}

pub enum 上传类型 {
    图片,
    文件 {
        文件类型: String,
        时长毫秒: Option<u64>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum 上传错误 {
    参数无效,
    /// 请求可能已被服务端处理；调用方不得自动重试。
    结果未知,
    /// 服务端明确返回非零业务错误码。
    服务端拒绝,
    服务端拒绝详情 {
        status: u16,
        code: Option<i64>,
        body: Option<Value>,
        retry_after_ms: Option<u64>,
        retry_after: Option<String>,
    },
}

/// 令牌由调用方管理；同步接口须在异步运行时的阻塞线程中调用。
/// 不记录令牌，也不自动重试或跟随重定向。
pub fn 上传已验证文件(
    基础地址: &str,
    令牌: &str,
    文件名: &str,
    内容类型: &str,
    文件: 已验证文件,
    类型: 上传类型,
    超时: Duration,
) -> Result<Value, 上传错误> {
    if !可信地址(基础地址) {
        return Err(上传错误::参数无效);
    }
    上传到指定地址(基础地址, 令牌, 文件名, 内容类型, 文件, 类型, 超时)
}

fn 可信地址(地址: &str) -> bool {
    matches!(
        地址,
        "https://open.feishu.cn/open-apis" | "https://open.larksuite.com/open-apis"
    )
}

#[cfg(test)]
pub(crate) fn 测试上传到指定地址(
    地址: &str,
    令牌: &str,
    文件名: &str,
    内容类型: &str,
    文件: 已验证文件,
    类型: 上传类型,
    超时: Duration,
) -> Result<Value, 上传错误> {
    上传到指定地址(地址, 令牌, 文件名, 内容类型, 文件, 类型, 超时)
}

fn 上传到指定地址(
    基础地址: &str,
    令牌: &str,
    文件名: &str,
    内容类型: &str,
    文件: 已验证文件,
    类型: 上传类型,
    超时: Duration,
) -> Result<Value, 上传错误> {
    use std::io::Read;
    if 令牌.is_empty()
        || 文件名.is_empty()
        || 超时.is_zero()
        || 文件名
            .chars()
            .any(|c| c.is_control() || c == '/' || c == '\\')
    {
        return Err(上传错误::参数无效);
    }
    let 根地址 = reqwest::Url::parse(基础地址).map_err(|_| 上传错误::参数无效)?;
    if !matches!(根地址.scheme(), "https" | "http")
        || 根地址.host_str().is_none()
        || !根地址.username().is_empty()
        || 根地址.password().is_some()
        || 根地址.query().is_some()
        || 根地址.fragment().is_some()
    {
        return Err(上传错误::参数无效);
    }
    if 根地址.scheme() == "http" && !matches!(根地址.host_str(), Some("127.0.0.1" | "[::1]"))
    {
        return Err(上传错误::参数无效);
    }
    let (路径, 字段, 键, 表单) = match 类型 {
        上传类型::图片 => (
            "im/v1/images",
            "image",
            "image_key",
            multipart::Form::new().text("image_type", "message"),
        ),
        上传类型::文件 {
            文件类型, 时长毫秒
        } => {
            if 文件类型.is_empty() {
                return Err(上传错误::参数无效);
            }
            let mut 表单 = multipart::Form::new()
                .text("file_type", 文件类型)
                .text("file_name", 文件名.to_owned());
            if let Some(时长) = 时长毫秒 {
                表单 = 表单.text("duration", 时长.to_string());
            }
            ("im/v1/files", "file", "file_key", 表单)
        }
    };
    let 地址 = reqwest::Url::parse(&format!("{}/{}", 基础地址.trim_end_matches('/'), 路径))
        .map_err(|_| 上传错误::参数无效)?;
    let part = multipart::Part::bytes(文件.0)
        .file_name(文件名.to_owned())
        .mime_str(内容类型)
        .map_err(|_| 上传错误::参数无效)?;
    let client = Client::builder()
        .timeout(超时)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| 上传错误::参数无效)?;
    let mut response = client
        .post(地址)
        .bearer_auth(令牌)
        .multipart(表单.part(字段, part))
        .send()
        .map_err(|_| 上传错误::结果未知)?;
    if !response.status().is_success() {
        return Err(上传错误::结果未知);
    }
    let mut bytes = Vec::new();
    response
        .by_ref()
        .take(响应上限 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| 上传错误::结果未知)?;
    if bytes.len() as u64 > 响应上限 {
        return Err(上传错误::结果未知);
    }
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| 上传错误::结果未知)?;
    if 包含令牌(&body, 令牌) {
        return Err(上传错误::结果未知);
    }
    match body.get("code").and_then(Value::as_i64) {
        Some(0) => {}
        Some(_) => return Err(上传错误::服务端拒绝),
        None => return Err(上传错误::结果未知),
    }
    body.get("data")
        .and_then(|v| v.get(键))
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or(上传错误::结果未知)?;
    Ok(body)
}

fn 包含令牌(value: &Value, token: &str) -> bool {
    match value {
        Value::String(s) => s.contains(token),
        Value::Array(items) => items.iter().any(|item| 包含令牌(item, token)),
        Value::Object(items) => items
            .iter()
            .any(|(key, value)| key.contains(token) || 包含令牌(value, token)),
        _ => false,
    }
}

#[cfg(test)]
#[path = "lark_upload_tests.rs"]
pub(crate) mod tests;
