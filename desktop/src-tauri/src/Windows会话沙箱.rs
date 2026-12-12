use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use tauri::Manager;
use twinny_core::codex::app_server::{AppServerError, AppServerEvent, AppServerProcess};

#[derive(Default)]
pub(crate) struct 沙箱设置(tokio::sync::Mutex<()>);

#[tauri::command]
pub(crate) async fn windows_session_sandbox_state(
    窗口: tauri::WebviewWindow,
    域: tauri::State<'_, crate::运行域>,
) -> Result<就绪状态, &'static str> {
    crate::attachments::check_window(&窗口)?;
    读取就绪状态(&mut 打开设置引擎(&域).await?).await
}

#[tauri::command]
pub(crate) async fn configure_windows_session_sandbox(
    应用: tauri::AppHandle,
    窗口: tauri::WebviewWindow,
    域: tauri::State<'_, crate::运行域>,
    设置: tauri::State<'_, 沙箱设置>,
) -> Result<(), &'static str> {
    crate::attachments::check_window(&窗口)?;
    let 生命周期 = 应用.state::<crate::desktop_lifecycle::生命周期>();
    let _命令 = 生命周期.接收命令()?;
    let _设置权 = 设置.0.try_lock().map_err(|_| "sandbox_setup_running")?;
    let mut 引擎 = 打开设置引擎(&域).await?;
    if matches!(读取就绪状态(&mut 引擎).await?, 就绪状态::就绪) {
        return Ok(());
    }

    // 固定版本的 App Server 对已经生效的限制令牌后端返回 ready。
    // 只有仍未配置或需要修复时，才发起经确认的隔离账户设置。
    let 响应 = tokio::time::timeout(
        Duration::from_secs(10),
        引擎.request(3, "windowsSandbox/setupStart", json!({"mode": "elevated"})),
    )
    .await
    .map_err(|_| "sandbox_setup_unconfirmed")?
    .map_err(|错误| match 错误 {
        AppServerError::Remote { 错误 }
            if 错误["message"]
                .as_str()
                .is_some_and(|消息| 消息.starts_with("invalid Windows sandbox setup mode:")) =>
        {
            "sandbox_setup_policy"
        }
        _ => "sandbox_setup_failed",
    })?;
    if 响应.pointer("/result/started").and_then(Value::as_bool) != Some(true) {
        return Err("sandbox_setup_failed");
    }
    tokio::time::timeout(Duration::from_secs(180), 等待设置结果(&mut 引擎))
        .await
        .map_err(|_| "sandbox_setup_unconfirmed")??;

    // 重新载入刚写入的本地配置，安装回执本身不代表会话可用。
    drop(引擎);
    let mut 引擎 = 打开设置引擎(&域).await?;
    match 读取就绪状态(&mut 引擎).await? {
        就绪状态::就绪 => Ok(()),
        _ => Err("sandbox_setup_unconfirmed"),
    }
}

async fn 打开设置引擎(域: &crate::运行域) -> Result<AppServerProcess, &'static str> {
    let 引擎目录 = &域.引擎配置目录;
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut 进程 = AppServerProcess::spawn(域.引擎程序()?, 引擎目录, Some(引擎目录))
            .await
            .map_err(|_| "sandbox_setup_failed")?;
        进程
            .initialize(
                1,
                json!({"clientInfo":{"name":"twinny-desktop","version":env!("CARGO_PKG_VERSION")}}),
            )
            .await
            .map_err(|_| "sandbox_setup_failed")?;
        Ok(进程)
    })
    .await
    .map_err(|_| "sandbox_setup_failed")?
}

#[derive(Serialize)]
pub(crate) enum 就绪状态 {
    #[serde(rename = "ready")]
    就绪,
    #[serde(rename = "setupRequired")]
    需要设置,
}

async fn 读取就绪状态(引擎: &mut AppServerProcess) -> Result<就绪状态, &'static str> {
    let 响应 = tokio::time::timeout(
        Duration::from_secs(10),
        引擎.request(2, "windowsSandbox/readiness", Value::Null),
    )
    .await
    .map_err(|_| "sandbox_setup_failed")?
    .map_err(|_| "sandbox_setup_failed")?;
    match 响应.pointer("/result/status").and_then(Value::as_str) {
        Some("ready") => Ok(就绪状态::就绪),
        Some("notConfigured" | "updateRequired") => Ok(就绪状态::需要设置),
        _ => Err("sandbox_setup_failed"),
    }
}

async fn 等待设置结果(引擎: &mut AppServerProcess) -> Result<(), &'static str> {
    loop {
        match 引擎.next_event().await {
            Ok(AppServerEvent::Notification(事件))
                if 事件["method"] == "windowsSandbox/setupCompleted"
                    && 事件["params"]["mode"] == "elevated" =>
            {
                return match 事件["params"]["success"].as_bool() {
                    Some(true) => Ok(()),
                    Some(false) => Err("sandbox_setup_failed"),
                    None => Err("sandbox_setup_unconfirmed"),
                };
            }
            Ok(
                AppServerEvent::Notification(_)
                | AppServerEvent::Response(_)
                | AppServerEvent::Stderr(_)
                | AppServerEvent::StderrClosed,
            ) => {}
            _ => return Err("sandbox_setup_unconfirmed"),
        }
    }
}
