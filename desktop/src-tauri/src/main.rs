#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::time::Duration;
use serde_json::{json, Value};
use twinny_core::codex::app_server::{AppServerEvent, AppServerProcess};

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

#[derive(serde::Serialize)]
struct SessionHistory {
    id: String,
    status: Option<String>,
    entries: Vec<HistoryEntry>,
}

#[derive(serde::Serialize)]
struct HistoryEntry {
    kind: String,
    text: String,
}

fn parse_history(value: Value, expected_id: &str) -> Result<SessionHistory, &'static str> {
    let thread = value.pointer("/result/thread").ok_or("invalid_response")?;
    let id = thread.get("id").and_then(Value::as_str).ok_or("invalid_response")?;
    if id != expected_id { return Err("invalid_response"); }
    let turns = thread.get("turns").and_then(Value::as_array).ok_or("invalid_response")?;
    let mut entries = Vec::new();
    for turn in turns {
        if let Some(items) = turn.get("items").and_then(Value::as_array) {
            for item in items {
                let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
                let text = match kind {
                    "userMessage" => item.get("content").and_then(Value::as_array).map(|content| content.iter().filter_map(|part| part.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n")),
                    "agentMessage" => item.get("text").and_then(Value::as_str).map(str::to_owned),
                    _ => None,
                };
                if let Some(text) = text.filter(|text| !text.is_empty()) {
                    entries.push(HistoryEntry { kind: kind.into(), text });
                }
            }
        }
        if let Some(text) = turn.pointer("/error/message").and_then(Value::as_str) {
            entries.push(HistoryEntry { kind: "error".into(), text: text.into() });
        }
    }
    Ok(SessionHistory { id: id.into(), status: thread.pointer("/status/type").and_then(Value::as_str).map(str::to_owned), entries })
}

#[tauri::command]
async fn resume_session(id: String) -> Result<SessionHistory, &'static str> {
    if id.trim().is_empty() || id.len() > 256 { return Err("invalid_session"); }
    let cwd = std::env::current_dir().map_err(|_| "working_directory_unavailable")?;
    let mut process = AppServerProcess::spawn(if cfg!(windows) { "codex.exe" } else { "codex" }, cwd, None)
        .await.map_err(|_| "engine_unavailable")?;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        process.initialize(1, json!({"clientInfo":{"name":"twinny-desktop","version":env!("CARGO_PKG_VERSION")},"capabilities":null})).await.map_err(|_| "connection_failed")?;
        process.request(2, "thread/resume", json!({"threadId": id})).await.map_err(|_| "resume_failed")?;
        let response = process.request(3, "thread/read", json!({"threadId": id, "includeTurns": true})).await.map_err(|_| "read_failed")?;
        parse_history(response, &id)
    }).await.unwrap_or(Err("timeout"));
    if process.terminate_and_wait().await.is_err() { return Err("cleanup_failed"); }
    result
}

fn completed_turn(event: &Value, thread_id: &str, turn_id: &str) -> bool {
    event.get("method").and_then(Value::as_str) == Some("turn/completed")
        && event.pointer("/params/threadId").and_then(Value::as_str) == Some(thread_id)
        && event.pointer("/params/turn/id").and_then(Value::as_str) == Some(turn_id)
}

#[tauri::command]
async fn send_turn(id: String, text: String) -> Result<SessionHistory, &'static str> {
    if id.trim().is_empty() || id.len() > 256 || text.trim().is_empty() || text.len() > 65536 {
        return Err("invalid_input");
    }
    let cwd = std::env::current_dir().map_err(|_| "working_directory_unavailable")?;
    let mut process = AppServerProcess::spawn(if cfg!(windows) { "codex.exe" } else { "codex" }, cwd, None)
        .await.map_err(|_| "engine_unavailable")?;
    let result = tokio::time::timeout(Duration::from_secs(120), async {
        process.initialize(1, json!({"clientInfo":{"name":"twinny-desktop","version":env!("CARGO_PKG_VERSION")},"capabilities":null})).await.map_err(|_| "connection_failed")?;
        process.request(2, "thread/resume", json!({"threadId": id})).await.map_err(|_| "resume_failed")?;
        let response = process.request(3, "turn/start", json!({"threadId": id, "input": [{"type":"text", "text": text, "text_elements": []}]})).await.map_err(|_| "result_unknown")?;
        let turn_id = response.pointer("/result/turn/id").and_then(Value::as_str).ok_or("result_unknown")?.to_owned();
        loop {
            match process.next_event().await.map_err(|_| "result_unknown")? {
                AppServerEvent::Notification(event) if completed_turn(&event, &id, &turn_id) => break,
                AppServerEvent::Notification(_) | AppServerEvent::Message(_) | AppServerEvent::Response(_) | AppServerEvent::Stderr(_) => {},
                _ => return Err("result_unknown"),
            }
        }
        let response = process.request(4, "thread/read", json!({"threadId": id, "includeTurns": true})).await.map_err(|_| "result_unknown")?;
        parse_history(response, &id).map_err(|_| "result_unknown")
    }).await.unwrap_or(Err("result_unknown"));
    if process.terminate_and_wait().await.is_err() { return Err("cleanup_failed"); }
    result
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

    #[test]
    fn parses_history_and_rejects_mismatched_thread() {
        let response = json!({"result":{"thread":{"id":"a","status":{"type":"idle"},"turns":[{"items":[{"type":"userMessage","content":[{"type":"text","text":"question"}]},{"type":"agentMessage","text":"answer"}],"error":{"message":"failed"}}]}}});
        let history = parse_history(response.clone(), "a").unwrap();
        assert_eq!(history.entries.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(), vec!["question", "answer", "failed"]);
        assert!(parse_history(response, "other").is_err());
        assert!(parse_history(json!({"result":{"thread":{"id":"a"}}}), "a").is_err());
    }

    #[test]
    fn only_matching_turn_completion_is_accepted() {
        let event = json!({"method":"turn/completed","params":{"threadId":"a","turn":{"id":"t"}}});
        assert!(completed_turn(&event, "a", "t"));
        assert!(!completed_turn(&event, "b", "t"));
        assert!(!completed_turn(&event, "a", "other"));
    }

    #[tokio::test]
    async fn missing_engine_is_an_error() {
        let result = AppServerProcess::spawn("twinny-nonexistent-engine-3f5967", std::env::temp_dir(), None).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    #[ignore = "requires an isolated CODEX_HOME with a real persisted session"]
    async fn resumes_real_session_and_reports_missing_session() {
        let id = std::env::var("TWINNY_TEST_SESSION_ID").expect("isolated test session id");
        let history = resume_session(id.clone()).await.expect("real session resumes");
        assert_eq!(history.id, id);
        assert!(history.entries.iter().any(|entry| entry.text == "isolated smoke test"));
        assert!(resume_session("00000000-0000-0000-0000-000000000000".into()).await.is_err());
    }

    #[tokio::test]
    #[ignore = "requires isolated CODEX_HOME and a real persisted session"]
    async fn sends_real_turn_in_isolated_session() {
        let id = std::env::var("TWINNY_TEST_SESSION_ID").expect("isolated test session id");
        let result = tokio::time::timeout(Duration::from_secs(60), send_turn(id, "isolated desktop execution test".into())).await;
        match result {
            Ok(Ok(history)) => {
                assert!(history.entries.iter().any(|entry| entry.text == "isolated desktop execution test"));
                eprintln!("real turn returned history; errors: {}", history.entries.iter().filter(|entry| entry.kind == "error").count());
            }
            Ok(Err(error)) => panic!("real turn did not return history: {error}"),
            Err(_) => panic!("real turn did not complete within test deadline"),
        }
    }
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![desktop_info, list_sessions, resume_session, send_turn])
        .run(tauri::generate_context!())
        .expect("failed to run Twinny desktop");
}
