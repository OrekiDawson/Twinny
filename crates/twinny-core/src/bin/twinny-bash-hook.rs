use std::io::{Read, Write};
use std::path::PathBuf;

use serde_json::{Value, json};
use twinny_core::codex::bash_context::处理钩子;

// Codex 的 hook 错误可能放行，因此输入或运行错误也必须输出明确拒绝。
fn 拒绝() -> Value {
    json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"Twinny Bash context unavailable"}})
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut 参数 = std::env::args_os().skip(1);
    let 目录 = 参数.next().map(PathBuf::from);
    let mut 输入 = Vec::new();
    let 读取 = std::io::stdin()
        .lock()
        .take(1024 * 1024 + 1)
        .read_to_end(&mut 输入);
    let 事件 = if 读取.is_ok() && 输入.len() <= 1024 * 1024 {
        serde_json::from_slice::<Value>(&输入).ok()
    } else {
        None
    };
    let 响应 = match (目录, 参数.next(), 事件) {
        (Some(目录), None, Some(事件)) => 处理钩子(&目录, &事件, cfg!(windows)).await,
        _ => Some(拒绝()),
    };
    if let Some(响应) = 响应 {
        let _ = writeln!(std::io::stdout().lock(), "{响应}");
    }
}
