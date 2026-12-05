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
    #[cfg(not(windows))]
    {
        assert_eq!(响应["hookSpecificOutput"]["permissionDecision"], "allow");
        let 命令 = 响应["hookSpecificOutput"]["updatedInput"]["command"]
            .as_str()
            .unwrap();
        assert!(命令.contains("TWINNY_THREAD_ID"));
        assert!(命令.ends_with("echo ok"));
    }
    #[cfg(windows)]
    assert_eq!(响应["hookSpecificOutput"]["permissionDecision"], "deny");
    let 响应 = 运行钩子(目录.path(), b"{");
    assert_eq!(响应["hookSpecificOutput"]["permissionDecision"], "deny");
    let 响应 = 运行钩子(目录.path(), b"{}");
    assert_eq!(响应["hookSpecificOutput"]["permissionDecision"], "deny");
}

#[tokio::test]
#[ignore = "requires official Codex and configured IKunCode home; no model request"]
async fn 官方进程识别原生钩子命令() {
    use twinny_core::codex::app_server::AppServerProcess;
    use twinny_core::codex::bash_context::{查询钩子信任, 钩子启动配置};
    use twinny_core::codex::connection::Codex连接;
    use twinny_core::codex::thread::Codex会话;

    let 二进制 = std::env::var_os("TWINNY_TEST_CODEX").expect("test Codex binary");
    let 主目录 = std::env::var_os("TWINNY_TEST_LIVE_HOME").expect("configured IKunCode home");
    let 目录 = tempfile::tempdir().unwrap();
    let 钩子 = env!("CARGO_BIN_EXE_twinny-bash-hook");
    let 路径 = 目录.path().to_str().unwrap();
    let (命令, 配置) =
        钩子启动配置(std::path::Path::new(钩子), 目录.path(), cfg!(windows)).unwrap();
    let mut 进程 = AppServerProcess::使用配置启动(
        二进制,
        目录.path(),
        Some(std::path::Path::new(&主目录)),
        &配置,
    )
    .await
    .unwrap();
    进程.initialize(1, json!({"clientInfo":{"name":"twinny-hook-smoke","version":"0.1.0"},"capabilities":{"experimentalApi":true}})).await.unwrap();
    let (连接, _事件) = Codex连接::启动(进程);
    let 有效配置 = 连接.请求("config/read", json!({"cwd":路径})).await.unwrap();
    assert!(
        有效配置
            .pointer("/config/hooks/PreToolUse")
            .and_then(Value::as_array)
            .is_some_and(|组| {
                组.iter().any(|项| {
                    项["hooks"].as_array().is_some_and(|钩子| {
                        钩子.iter().any(|处理器| {
                            处理器["command"] == 命令 && 处理器["onFailure"] == "block"
                        })
                    })
                })
            }),
        "official Codex did not expose the required hook failure policy"
    );
    let 信任 = 查询钩子信任(&连接, 目录.path(), &命令).await.unwrap();
    assert_eq!(信任["hooks.state"].as_object().unwrap().len(), 1);
    let (_, 响应) = Codex会话::新建(
        连接.clone(),
        json!({"cwd":路径,"ephemeral":true,"config":信任})
            .as_object()
            .unwrap()
            .clone(),
    )
    .await
    .unwrap();
    assert!(响应.pointer("/thread/id").and_then(Value::as_str).is_some());
    连接.关闭().await.unwrap();
}

#[tokio::test]
#[ignore = "requires an authorized IKunCode model request and official Codex"]
async fn 官方轮次实际执行身份钩子() {
    use std::time::Duration;
    use twinny_core::codex::app_server::{AppServerEvent, AppServerProcess};
    use twinny_core::codex::bash_context::{Bash上下文, 查询钩子信任, 钩子启动配置};
    use twinny_core::codex::connection::Codex连接;
    use twinny_core::codex::thread::Codex会话;

    assert_eq!(
        std::env::var("TWINNY_TEST_ALLOW_MODEL_REQUEST").as_deref(),
        Ok("1"),
        "explicit model test authorization required"
    );
    let 二进制 = std::env::var_os("TWINNY_TEST_CODEX").expect("test Codex binary");
    let 主目录 = std::env::var_os("TWINNY_TEST_LIVE_HOME").expect("configured IKunCode home");
    let 工作目录 = tempfile::tempdir().unwrap();
    let 上下文 = Bash上下文::新建().unwrap();
    let (命令, 配置) = 钩子启动配置(
        std::path::Path::new(env!("CARGO_BIN_EXE_twinny-bash-hook")),
        上下文.目录(),
        cfg!(windows),
    )
    .unwrap();
    let mut 进程 = AppServerProcess::使用配置启动(
        二进制,
        工作目录.path(),
        Some(std::path::Path::new(&主目录)),
        &配置,
    )
    .await
    .unwrap();
    进程.initialize(1, json!({"clientInfo":{"name":"twinny-hook-live","version":"0.1.0"},"capabilities":{"experimentalApi":true}})).await.unwrap();
    let (连接, mut 事件) = Codex连接::启动(进程);
    let 信任 = 查询钩子信任(&连接, 工作目录.path(), &命令).await.unwrap();
    let 参数 = json!({"cwd":工作目录.path().to_str().unwrap(),"ephemeral":true,"model":"gpt-6.1-terra","modelProvider":"custom","sandbox":"read-only","approvalPolicy":"never","config":信任});
    let (会话, 响应) = Codex会话::新建(连接.clone(), 参数.as_object().unwrap().clone())
        .await
        .unwrap();
    assert_eq!(响应["modelProvider"], "custom");
    assert_eq!(响应["model"], "gpt-6.1-terra");
    assert_eq!(响应["reasoningEffort"], "high");
    let mut 守卫 = 上下文.开始(会话.标识(), "twinny-hook-acceptance").unwrap();
    let 标识 = 会话.标识().to_owned();
    let 消费 = tokio::spawn(async move {
        let mut 输出 = String::new();
        let mut 事件类型 = Vec::new();
        let mut 模型答复 = String::new();
        while let Some(收到) = 事件.recv().await {
            if let AppServerEvent::Notification(消息) = 收到 {
                let 参数 = &消息["params"];
                if 参数["threadId"] != 标识 {
                    continue;
                }
                if let Some(方法) = 消息["method"].as_str() {
                    事件类型.push(format!(
                        "{}:{}",
                        方法,
                        参数["item"]["type"].as_str().unwrap_or("")
                    ));
                }
                if 消息["method"] == "hook/completed" {
                    let 执行 = &参数["run"];
                    eprintln!(
                        "hook 类型：event={:?} handler={:?} status={:?} entries={}",
                        执行["eventName"].as_str(),
                        执行["handlerType"].as_str(),
                        执行["status"].as_str(),
                        执行["entries"].as_array().map_or(0, Vec::len)
                    );
                }
                if 消息["method"] == "item/completed"
                    && let Some(内容) = 参数["item"]["aggregatedOutput"].as_str()
                {
                    输出.push_str(内容);
                }
                if 消息["method"] == "item/agentMessage/delta"
                    && let Some(片段) = 参数["delta"].as_str()
                    && 模型答复.len() < 8192
                {
                    模型答复.push_str(片段);
                }
                if 消息["method"] == "turn/completed" {
                    let 状态 = 参数["turn"]["status"].clone();
                    return (状态, 输出, 模型答复, 事件类型, 事件);
                }
            }
        }
        panic!("event stream closed before turn completed");
    });
    let shell命令 = if cfg!(windows) {
        "Write-Output $env:TWINNY_TRIGGER_OPEN_ID"
    } else {
        "printf '%s' \"$TWINNY_TRIGGER_OPEN_ID\""
    };
    let 提示 = format!("Run exactly this shell command once, then report its output: {shell命令}");
    let 启动响应 = 会话
        .开始轮次(
            json!({"effort":"high","input":[{"type":"text","text":提示,"text_elements":[]}]})
                .as_object()
                .unwrap()
                .clone(),
        )
        .await
        .unwrap();
    let 轮次 = 启动响应
        .pointer("/turn/id")
        .and_then(Value::as_str)
        .expect("turn id");
    守卫.登记轮次(轮次).unwrap();
    let 结果 = tokio::time::timeout(Duration::from_secs(90), 消费).await;
    连接.关闭().await.unwrap();
    let (状态, 输出, 模型答复, 事件类型, _事件) = 结果.expect("live hook turn timed out").unwrap();
    守卫.结束().unwrap();
    assert_eq!(状态, "completed");
    assert!(
        输出.contains("twinny-hook-acceptance"),
        "official tool output did not contain injected identity; model mentioned test token={}, shell={}, tool={}; event types: {事件类型:?}",
        模型答复.contains("twinny-hook-acceptance"),
        模型答复.to_lowercase().contains("shell"),
        模型答复.to_lowercase().contains("tool")
    );
}
