use std::{path::PathBuf, time::Duration};

use serde_json::{Value, json};

use super::app_server::AppServerProcess;

#[derive(serde::Serialize)]
pub struct Session {
    pub id: String,
    pub preview: String,
    pub status: Option<String>,
}

#[derive(serde::Serialize)]
pub struct SessionPage {
    pub sessions: Vec<Session>,
    pub next_cursor: Option<String>,
}

pub async fn 查询聊天列表(
    cwd: Option<PathBuf>,
    cursor: Option<String>,
    search: Option<String>,
    archived: bool,
) -> Result<SessionPage, &'static str> {
    if cursor
        .as_ref()
        .is_some_and(|v| v.is_empty() || v.len() > 16384)
    {
        return Err("invalid_cursor");
    }
    if search.as_ref().is_some_and(|v| v.len() > 2048) {
        return Err("invalid_input");
    }
    let launch_directory = std::env::current_dir().map_err(|_| "working_directory_unavailable")?;
    let mut process = AppServerProcess::spawn(
        if cfg!(windows) { "codex.exe" } else { "codex" },
        launch_directory,
        None,
    )
    .await
    .map_err(|_| "engine_unavailable")?;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        process.initialize(1, json!({"clientInfo":{"name":"twinny","version":env!("CARGO_PKG_VERSION")},"capabilities":null})).await.map_err(|_| "connection_failed")?;
        let mut params = json!({"limit": 50, "cursor": cursor, "sourceKinds": ["cli", "vscode", "exec", "appServer", "unknown"]});
        if let Some(term) = search.filter(|term| !term.is_empty()) {
            params["searchTerm"] = json!(term);
        }
        if archived { params["archived"] = json!(true); }
        if let Some(cwd) = cwd {
            params["cwd"] = json!(cwd);
            params["modelProviders"] = json!([]);
        }
        let response = process.request(2, "thread/list", params).await.map_err(|_| "request_failed")?;
        parse_sessions(response)
    }).await.unwrap_or(Err("timeout"));
    if process.terminate_and_wait().await.is_err() {
        return Err("cleanup_failed");
    }
    result
}

pub(crate) fn is_subagent(thread: &Value) -> bool {
    thread["threadSource"] == "subagent"
        || thread.pointer("/source/subAgent").is_some()
}

fn parse_sessions(value: Value) -> Result<SessionPage, &'static str> {
    let data = value
        .pointer("/result/data")
        .and_then(Value::as_array)
        .ok_or("invalid_response")?;
    let next_cursor = match value.pointer("/result/nextCursor") {
        None | Some(Value::Null) => None,
        Some(Value::String(cursor)) if !cursor.is_empty() && cursor.len() <= 16384 => {
            Some(cursor.clone())
        }
        _ => return Err("invalid_response"),
    };
    let sessions = data
        .iter()
        .filter(|item| !is_subagent(item))
        .map(|item| {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .ok_or("invalid_response")?;
            Ok(Session {
                id: id.to_owned(),
                preview: item["name"]
                    .as_str()
                    .filter(|name| !name.trim().is_empty())
                    .or_else(|| item["preview"].as_str())
                    .unwrap_or("")
                    .chars()
                    .take(200)
                    .collect(),
                status: item
                    .pointer("/status/type")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            })
        })
        .collect::<Result<Vec<_>, &'static str>>()?;
    Ok(SessionPage {
        sessions,
        next_cursor,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rpc_envelope_and_rejects_errors() {
        let sessions = parse_sessions(json!({"result": {"data": [
            {"id": "real-id", "preview": "hello", "status": {"type": "idle"}},
            {"id": "other", "name":"branch", "preview":"original", "forkedFromId": "real-id"},
            {"id": "child", "source": {"subAgent": {"thread_spawn": {"parent_thread_id": "real-id", "depth": 1}}}}
        ]}}))
        .unwrap();
        assert_eq!(sessions.sessions.len(), 2);
        assert_eq!(sessions.sessions[0].id, "real-id");
        assert_eq!(sessions.sessions[0].status.as_deref(), Some("idle"));
        assert_eq!(sessions.sessions[1].status, None);
        assert_eq!(sessions.sessions[1].preview, "branch");
        assert!(sessions.next_cursor.is_none());
        assert_eq!(
            parse_sessions(json!({"result":{"data":[],"nextCursor":"opaque"}}))
                .unwrap()
                .next_cursor
                .as_deref(),
            Some("opaque")
        );
        assert!(parse_sessions(json!({"result":{"data":[],"nextCursor":7}})).is_err());
        assert!(parse_sessions(json!({"error": {"code": -1}})).is_err());
        assert!(parse_sessions(json!({"result": {"data": [{"id": ""}]}})).is_err());
    }
}
