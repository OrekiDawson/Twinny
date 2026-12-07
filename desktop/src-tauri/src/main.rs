#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::time::Duration;
use serde_json::{json, Value};
use twinny_core::codex::app_server::AppServerProcess;

#[derive(serde::Serialize)]
struct DesktopInfo {
    version: &'static str,
}

#[tauri::command]
fn desktop_info() -> DesktopInfo {
    DesktopInfo { version: env!("CARGO_PKG_VERSION") }
}

#[derive(serde::Serialize)]
struct Session {
    id: String,
    preview: String,
    status: Option<String>,
}

fn parse_sessions(value: Value) -> Result<Vec<Session>, &'static str> {
    let data = value.pointer("/result/data").and_then(Value::as_array).ok_or("invalid_response")?;
    data.iter().map(|item| {
        let id = item.get("id").and_then(Value::as_str).filter(|v| !v.is_empty()).ok_or("invalid_response")?;
        Ok(Session {
            id: id.to_owned(),
            preview: item.get("preview").and_then(Value::as_str).unwrap_or("").chars().take(200).collect(),
            status: item.pointer("/status/type").and_then(Value::as_str).map(str::to_owned),
        })
    }).collect()
}

#[tauri::command]
async fn list_sessions() -> Result<Vec<Session>, &'static str> {
    let cwd = std::env::current_dir().map_err(|_| "working_directory_unavailable")?;
    let mut process = AppServerProcess::spawn(if cfg!(windows) { "codex.exe" } else { "codex" }, cwd, None)
        .await.map_err(|_| "engine_unavailable")?;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        process.initialize(1, json!({"clientInfo":{"name":"twinny-desktop","version":env!("CARGO_PKG_VERSION")},"capabilities":null})).await.map_err(|_| "connection_failed")?;
        let response = process.request(2, "thread/list", json!({"limit": 50})).await.map_err(|_| "request_failed")?;
        parse_sessions(response)
    }).await.unwrap_or(Err("timeout"));
    if process.terminate_and_wait().await.is_err() {
        return Err("cleanup_failed");
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rpc_envelope_and_rejects_errors() {
        let sessions = parse_sessions(json!({"result": {"data": [
            {"id": "real-id", "preview": "hello", "status": {"type": "idle"}},
            {"id": "other"}
        ]}})).unwrap();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].id, "real-id");
        assert_eq!(sessions[0].status.as_deref(), Some("idle"));
        assert_eq!(sessions[1].status, None);
        assert!(parse_sessions(json!({"error": {"code": -1}})).is_err());
        assert!(parse_sessions(json!({"result": {"data": [{"id": ""}]}})).is_err());
    }

    #[tokio::test]
    async fn missing_engine_is_an_error() {
        let result = AppServerProcess::spawn("twinny-nonexistent-engine-3f5967", std::env::temp_dir(), None).await;
        assert!(result.is_err());
    }
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![desktop_info, list_sessions])
        .run(tauri::generate_context!())
        .expect("failed to run Twinny desktop");
}
