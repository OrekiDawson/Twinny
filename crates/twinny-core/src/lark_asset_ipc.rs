use std::io::{BufRead, Read};
use std::path::{Component, Path};
use std::time::Duration;

use serde_json::{Value, json};
use crate::lark_asset_store::{self, 资源, 资源错误};
use crate::lark_upload::已验证文件;

pub fn 执行(_input: impl BufRead) -> Value {
    // Old clients without a shared lock cannot safely run alongside this IPC.
    json!({"status":"migration_blocked"})
}

#[allow(dead_code)]
fn 未启用的执行(mut input: impl BufRead) -> Value {
    match 处理(&mut input) {
        Ok(key) => json!({"status":"ok","imageKey":key}),
        Err(资源错误::锁忙) => json!({"status":"busy"}),
        Err(资源错误::存储不可用) => json!({"status":"storage"}),
        Err(资源错误::结果未知) => json!({"status":"unknown"}),
        Err(资源错误::未派发) => json!({"status":"invalid"}),
        Err(资源错误::服务端拒绝) => json!({"status":"rejected"}),
    }
}

fn 处理(input: &mut impl BufRead) -> Result<String, 资源错误> {
    let mut header = Vec::new();
    input.by_ref().take(16 * 1024 + 1).read_until(b'\n', &mut header).map_err(|_| 资源错误::未派发)?;
    if header.len() > 16 * 1024 || header.last() != Some(&b'\n') { return Err(资源错误::未派发); }
    let value: Value = serde_json::from_slice(&header).map_err(|_| 资源错误::未派发)?;
    let string = |name: &str| value.get(name).and_then(Value::as_str).ok_or(资源错误::未派发);
    let home = Path::new(string("home")?);
    if !home.is_absolute() || home.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) { return Err(资源错误::未派发); }
    let runtime = home.join("runtime");
    let metadata = std::fs::symlink_metadata(&runtime).map_err(|_| 资源错误::存储不可用)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() { return Err(资源错误::存储不可用); }
    let cache = runtime.join("lark-assets.json");
    for path in [&cache, &runtime.join("lark-assets.json.owner")] {
        match std::fs::symlink_metadata(path) {
            Ok(m) if !m.is_file() || m.file_type().is_symlink() => return Err(资源错误::存储不可用),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(资源错误::存储不可用),
            _ => ()
        }
    }
    let asset = match string("asset")? { "logo" => 资源::Logo, "banner" => 资源::Banner, _ => return Err(资源错误::未派发) };
    let name = match asset { 资源::Logo => "logo.png", 资源::Banner => "banner.png" };
    let size = value.get("size").and_then(Value::as_u64).filter(|n| *n <= 30 * 1024 * 1024).ok_or(资源错误::未派发)? as usize;
    let timeout = value.get("timeoutMs").and_then(Value::as_u64).filter(|n| (1..=120_000).contains(n)).ok_or(资源错误::未派发)?;
    let mut bytes = vec![0; size]; input.read_exact(&mut bytes).map_err(|_| 资源错误::未派发)?;
    let file = 已验证文件::已读取字节(bytes).map_err(|_| 资源错误::未派发)?;
    lark_asset_store::上传资源(&cache, asset, string("baseUrl")?, string("token")?, name, "image/png", file, Duration::from_millis(timeout))
}
