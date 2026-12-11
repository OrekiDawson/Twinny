use std::path::PathBuf;

use tauri::Manager;
use twinny_core::{
    agent_lan_client::LanClient,
    agent_lan_discovery::{已配对节点, 查询已配对节点},
    agent_lan_query::{QueryReply, RemoteQuery},
};

fn device_directory(window: &tauri::WebviewWindow) -> Result<PathBuf, &'static str> {
    crate::attachments::check_window(window)?;
    if let Some(path) = std::env::var_os("TWINNY_AGENT_DEVICE_DIR").map(PathBuf::from) {
        return path
            .is_absolute()
            .then_some(path)
            .ok_or("trust_unavailable");
    }
    window
        .path()
        .app_local_data_dir()
        .map(|path| path.join("agent-link"))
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
