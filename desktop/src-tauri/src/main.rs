#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::time::Duration;
use std::collections::HashSet;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use serde_json::{json, Value};
use tauri::Manager;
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

#[derive(Default)]
struct TurnState { active: HashSet<String>, unknown: HashSet<String> }

struct TurnRegistry { state: Mutex<TurnState>, journal: PathBuf }

impl TurnRegistry {
    fn lock_file(&self, name: &str) -> Result<std::fs::File, &'static str> {
        let path = self.journal.with_extension(format!("jsonl.{name}"));
        std::fs::OpenOptions::new().read(true).write(true).create(true).open(path).map_err(|_| "turn_guard_unavailable")
    }

    fn journal_lock(&self) -> Result<std::fs::File, &'static str> {
        let file = self.lock_file("turn-journal.lock")?;
        file.lock().map_err(|_| "turn_guard_unavailable")?;
        Ok(file)
    }

    fn read_unknown(&self) -> Result<HashSet<String>, &'static str> {
        let _lock = self.journal_lock()?;
        let mut unknown = HashSet::new();
        match std::fs::read_to_string(&self.journal) {
            Ok(contents) => for line in contents.lines() {
                let entry: (String, bool) = serde_json::from_str(line).map_err(|_| "turn_guard_unavailable")?;
                if entry.1 { unknown.insert(entry.0); } else { unknown.remove(&entry.0); }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
            Err(_) => return Err("turn_guard_unavailable"),
        }
        Ok(unknown)
    }

    fn thread_lock(&self, id: &str) -> Result<std::fs::File, &'static str> {
        let hash = id.bytes().fold(0xcbf29ce484222325u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3));
        let file = self.lock_file(&format!("turn-{hash:016x}.lock"))?;
        file.try_lock().map_err(|_| "turn_busy")?;
        Ok(file)
    }

    fn load(journal: PathBuf) -> Result<Self, &'static str> {
        let registry = Self { state: Mutex::new(TurnState::default()), journal };
        registry.read_unknown()?;
        Ok(registry)
    }

    fn append(&self, id: &str, unknown: bool) -> Result<(), &'static str> {
        let _lock = self.journal_lock()?;
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&self.journal).map_err(|_| "turn_guard_unavailable")?;
        writeln!(file, "{}", serde_json::to_string(&(id, unknown)).map_err(|_| "turn_guard_unavailable")?).map_err(|_| "turn_guard_unavailable")?;
        file.sync_all().map_err(|_| "turn_guard_unavailable")
    }

    fn begin(&self, id: &str) -> Result<TurnLease<'_>, &'static str> {
        let mut state = self.state.lock().map_err(|_| "turn_guard_unavailable")?;
        if state.active.contains(id) { return Err("turn_busy"); }
        let file = self.thread_lock(id)?;
        if self.read_unknown()?.contains(id) { return Err("result_unknown"); }
        state.active.insert(id.to_owned());
        Ok(TurnLease { registry: self, id: id.to_owned(), _file: file })
    }
}

#[tauri::command]
fn turn_state(id: String, registry: tauri::State<'_, TurnRegistry>) -> Result<&'static str, &'static str> {
    let state = registry.state.lock().map_err(|_| "turn_guard_unavailable")?;
    if state.active.contains(&id) { return Ok("busy"); }
    let _file = match registry.thread_lock(&id) { Ok(file) => file, Err("turn_busy") => return Ok("busy"), Err(error) => return Err(error) };
    Ok(if registry.read_unknown()?.contains(&id) { "unknown" } else { "ready" })
}

struct TurnLease<'a> { registry: &'a TurnRegistry, id: String, _file: std::fs::File }

impl TurnLease<'_> {
    fn mark_unknown(&self) -> Result<(), &'static str> {
        let mut state = self.registry.state.lock().map_err(|_| "turn_guard_unavailable")?;
        state.unknown.insert(self.id.clone());
        self.registry.append(&self.id, true)
    }

    fn complete(&self) -> Result<(), &'static str> {
        let mut state = self.registry.state.lock().map_err(|_| "turn_guard_unavailable")?;
        self.registry.append(&self.id, false)?;
        state.unknown.remove(&self.id);
        Ok(())
    }
}

impl Drop for TurnLease<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.registry.state.lock() { state.active.remove(&self.id); }
    }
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
async fn send_turn(id: String, text: String, registry: tauri::State<'_, TurnRegistry>) -> Result<SessionHistory, &'static str> {
    send_turn_inner(id, text, &registry).await
}

async fn send_turn_inner(id: String, text: String, registry: &TurnRegistry) -> Result<SessionHistory, &'static str> {
    if id.trim().is_empty() || id.len() > 256 || text.trim().is_empty() || text.len() > 65536 {
        return Err("invalid_input");
    }
    let lease = registry.begin(&id)?;
    let cwd = std::env::current_dir().map_err(|_| "working_directory_unavailable")?;
    let mut process = AppServerProcess::spawn(if cfg!(windows) { "codex.exe" } else { "codex" }, cwd, None)
        .await.map_err(|_| "engine_unavailable")?;
    let result = tokio::time::timeout(Duration::from_secs(120), async {
        process.initialize(1, json!({"clientInfo":{"name":"twinny-desktop","version":env!("CARGO_PKG_VERSION")},"capabilities":null})).await.map_err(|_| "connection_failed")?;
        process.request(2, "thread/resume", json!({"threadId": id})).await.map_err(|_| "resume_failed")?;
        lease.mark_unknown()?;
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
    if result.is_ok() { lease.complete()?; }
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

    #[test]
    fn turn_guard_rejects_parallel_and_persists_unknown() {
        let path = std::env::temp_dir().join(format!("twinny-guard-{}.jsonl", std::process::id()));
        let registry = TurnRegistry::load(path.clone()).unwrap();
        let other_instance = TurnRegistry::load(path.clone()).unwrap();
        let first = registry.begin("thread-a").unwrap();
        assert!(matches!(registry.begin("thread-a"), Err("turn_busy")));
        assert!(matches!(other_instance.begin("thread-a"), Err("turn_busy")));
        assert!(registry.begin("thread-b").is_ok());
        first.mark_unknown().unwrap();
        drop(first);
        assert!(matches!(registry.begin("thread-a"), Err("result_unknown")));
        assert!(matches!(other_instance.begin("thread-a"), Err("result_unknown")));
        drop(registry);
        let reloaded = TurnRegistry::load(path.clone()).unwrap();
        assert!(matches!(reloaded.begin("thread-a"), Err("result_unknown")));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn completed_turn_can_be_submitted_again_after_reload() {
        let path = std::env::temp_dir().join(format!("twinny-complete-{}.jsonl", std::process::id()));
        let registry = TurnRegistry::load(path.clone()).unwrap();
        let lease = registry.begin("thread-a").unwrap();
        lease.mark_unknown().unwrap();
        lease.complete().unwrap();
        drop(lease);
        drop(registry);
        assert!(TurnRegistry::load(path.clone()).unwrap().begin("thread-a").is_ok());
        std::fs::remove_file(path).unwrap();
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
        let registry = TurnRegistry::load(std::env::temp_dir().join(format!("twinny-turn-test-{}.jsonl", std::process::id()))).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(60), send_turn_inner(id, "isolated desktop execution test".into(), &registry)).await;
        match result {
            Ok(Ok(history)) => {
                assert!(history.entries.iter().any(|entry| entry.text == "isolated desktop execution test"));
                eprintln!("real turn returned history; errors: {}", history.entries.iter().filter(|entry| entry.kind == "error").count());
            }
            Ok(Err(error)) => panic!("real turn did not return history: {error}"),
            Err(_) => panic!("real turn did not complete within test deadline"),
        }
    }

    #[tokio::test]
    #[ignore = "requires fixture codex.exe on PATH and TWINNY_FIXTURE_MODE=approval"]
    async fn approval_is_unknown_and_cannot_be_retried() {
        let path = std::env::temp_dir().join(format!("twinny-approval-{}.jsonl", std::process::id()));
        let registry = TurnRegistry::load(path.clone()).unwrap();
        assert!(matches!(send_turn_inner("fixture-session".into(), "test".into(), &registry).await, Err("result_unknown")));
        assert!(matches!(send_turn_inner("fixture-session".into(), "test".into(), &registry).await, Err("result_unknown")));
        drop(registry);
        assert!(matches!(TurnRegistry::load(path.clone()).unwrap().begin("fixture-session"), Err("result_unknown")));
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    #[ignore = "requires blocking fixture codex.exe on PATH and TWINNY_FIXTURE_PIDS"]
    async fn simultaneous_submissions_are_rejected() {
        let path = std::env::temp_dir().join(format!("twinny-parallel-{}.jsonl", std::process::id()));
        let registry = std::sync::Arc::new(TurnRegistry::load(path.clone()).unwrap());
        let first_registry = registry.clone();
        let task = tokio::spawn(async move { send_turn_inner("fixture-session".into(), "first".into(), &first_registry).await });
        let pids = std::env::var("TWINNY_FIXTURE_PIDS").unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while !std::path::Path::new(&pids).exists() { tokio::time::sleep(Duration::from_millis(25)).await; }
        }).await.expect("fixture reached blocked turn");
        assert!(matches!(send_turn_inner("fixture-session".into(), "second".into(), &registry).await, Err("turn_busy")));
        task.abort();
        let _ = task.await;
        assert!(matches!(registry.begin("fixture-session"), Err("result_unknown")));
        std::fs::remove_file(path).unwrap();
    }
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let directory = app.path().app_local_data_dir()?;
            std::fs::create_dir_all(&directory)?;
            let registry = TurnRegistry::load(directory.join("turn-journal.jsonl"))
                .map_err(std::io::Error::other)?;
            app.manage(registry);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![desktop_info, list_sessions, resume_session, send_turn, turn_state])
        .run(tauri::generate_context!())
        .expect("failed to run Twinny desktop");
}
