use std::path::PathBuf;

use tauri::Manager;
use twinny_core::{
    agent_lan_client::LanClient,
    agent_lan_discovery::{已配对节点, 查询已配对节点},
    agent_lan_query::{QueryReply, RemoteQuery},
};

#[tauri::command]
pub async fn local_agent_activity(
    id: String,
    turn_id: Option<String>,
    cursor: u64,
    runtime_confirmed: Option<bool>,
    window: tauri::WebviewWindow,
    domain: tauri::State<'_, crate::运行域>,
) -> Result<twinny_core::本机活动读取, &'static str> {
    crate::attachments::check_window(&window)?;
    let 配置域 = domain.引擎配置目录.clone();
    tokio::task::spawn_blocking(move || {
        twinny_core::读取本机活动(
            &配置域,
            &id,
            turn_id.as_deref(),
            cursor,
            runtime_confirmed.unwrap_or(false),
        )
    })
    .await
    .map_err(|_| "activity_unavailable")?
    .map_err(|_| "activity_unavailable")
}

fn device_directory(window: &tauri::WebviewWindow) -> Result<PathBuf, &'static str> {
    crate::attachments::check_window(window)?;
    if let Some(path) = std::env::var_os("TWINNY_AGENT_DEVICE_DIR").map(PathBuf::from) {
        return path
            .is_absolute()
            .then_some(path)
            .ok_or("trust_unavailable");
    }
    window
        .state::<crate::运行域>()
        .设备信任目录()
        .map_err(|_| "trust_unavailable")
}

#[tauri::command]
pub async fn paired_devices(
    window: tauri::WebviewWindow,
) -> Result<Vec<已配对节点>, &'static str> {
    let directory = device_directory(&window)?;
    查询已配对节点(&directory, None)
        .await
        .map_err(|_| "trust_unavailable")
}

#[tauri::command]
pub async fn agent_query(
    window: tauri::WebviewWindow,
    device_id: String,
    request: RemoteQuery,
    client: tauri::State<'_, LanClient>,
) -> Result<QueryReply, &'static str> {
    let directory = device_directory(&window)?;
    client.query(&directory, &device_id, &request).await
}
