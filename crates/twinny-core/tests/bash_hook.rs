use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

fn 运行钩子(目录: &std::path::Path, 输入: &[u8]) -> Value {
    let mut 进程 = Command::new(env!("CARGO_BIN_EXE_twinny-bash-hook"))
        .arg(目录)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    进程.stdin.take().unwrap().write_all(输入).unwrap();
    let 输出 = 进程.wait_with_output().unwrap();
    assert!(输出.status.success());
    serde_json::from_slice(&输出.stdout).unwrap()
}

#[test]
fn 独立进程处理输入并在异常时拒绝() {
    let 目录 = tempfile::tempdir().unwrap();
    let 事件 = json!({"tool_name":"Bash","session_id":"thread","turn_id":"turn","tool_input":{"command":"echo ok"}});
    let 响应 = 运行钩子(目录.path(), 事件.to_string().as_bytes());
    assert_eq!(响应["hookSpecificOutput"]["permissionDecision"], "allow");
    let 命令 = 响应["hookSpecificOutput"]["updatedInput"]["command"]
        .as_str()
        .unwrap();
    assert!(命令.contains("TWINNY_THREAD_ID"));
    assert!(命令.ends_with("echo ok"));
    let 响应 = 运行钩子(目录.path(), b"{");
    assert_eq!(响应["hookSpecificOutput"]["permissionDecision"], "deny");
    let 响应 = 运行钩子(目录.path(), b"{}");
    assert_eq!(响应["hookSpecificOutput"]["permissionDecision"], "deny");
}

#[tokio::test]
#[ignore = "requires official Codex and configured IKunCode home; no model request"]
async fn 官方进程识别原生钩子命令() {
    use twinny_core::codex::app_server::AppServerProcess;

    let 二进制 = std::env::var_os("TWINNY_TEST_CODEX").expect("test Codex binary");
    let 主目录 = std::env::var_os("TWINNY_TEST_LIVE_HOME").expect("configured IKunCode home");
    let 目录 = tempfile::tempdir().unwrap();
    let 钩子 = env!("CARGO_BIN_EXE_twinny-bash-hook");
    let 路径 = 目录.path().to_str().unwrap();
    let 命令 = if cfg!(windows) {
        format!(
            "& '{}' '{}'",
            钩子.replace('\'', "''"),
            路径.replace('\'', "''")
        )
    } else {
        format!(
            "'{}' '{}'",
            钩子.replace('\'', "'\\''"),
            路径.replace('\'', "'\\''")
        )
    };
    let 配置 = format!(
        "hooks.PreToolUse=[{{matcher=\"^Bash$\",hooks=[{{type=\"command\",command={},timeout=10}}]}}]",
        serde_json::to_string(&命令).unwrap()
    );
    let mut 进程 = AppServerProcess::使用配置启动(
        二进制,
        目录.path(),
        Some(std::path::Path::new(&主目录)),
        &["features.hooks=true".into(), 配置.into()],
    )
    .await
    .unwrap();
    进程.initialize(1, json!({"clientInfo":{"name":"twinny-hook-smoke","version":"0.1.0"},"capabilities":{"experimentalApi":true}})).await.unwrap();
    let 结果 = 进程
        .request(2, "hooks/list", json!({"cwds":[路径]}))
        .await
        .unwrap();
    let 找到 = 结果
        .pointer("/result/data")
        .and_then(Value::as_array)
        .is_some_and(|条目| {
            条目.iter().any(|项| {
                项["hooks"].as_array().is_some_and(|列表| {
                    列表.iter().any(|钩子| {
                        钩子["command"] == 命令
                            && 钩子["source"] == "sessionFlags"
                            && 钩子["enabled"] == true
                    })
                })
            })
        });
    进程.terminate_and_wait().await.unwrap();
    assert!(找到);
}
