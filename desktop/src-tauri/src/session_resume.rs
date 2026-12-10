use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(windows)]
use tauri::Manager;
use twinny_core::codex::app_server::{AppServerError, AppServerEvent, AppServerProcess};

use crate::{
    ChatScope, SessionHistory, TurnLease, TurnRegistry, attachments, directory_error,
    goal_management, model_settings, parse_history, personal_workspace, 个人助理权限, 准备聊天范围,
    活动线程, 活动聊天,
};

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
pub(crate) struct ResumeTarget {
    provider: String,
    model: String,
    receiver: String,
    binding: String,
}

#[derive(serde::Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub(crate) enum ReconnectResult {
    Confirm { target: ResumeTarget },
    Connected { history: SessionHistory },
}

#[tauri::command]
pub(crate) async fn reconnect_session(
    id: String,
    scope: ChatScope,
    confirmed: Option<ResumeTarget>,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    registry: tauri::State<'_, TurnRegistry>,
    running: tauri::State<'_, 活动聊天>,
) -> Result<ReconnectResult, &'static str> {
    attachments::check_window(&window)?;
    if id.trim().is_empty() || id.len() > 256 {
        return Err("invalid_session");
    }
    #[cfg(windows)]
    let lifecycle = app.state::<crate::windows_lifecycle::生命周期>();
    #[cfg(windows)]
    let _command = lifecycle.接收命令()?;
    #[cfg(not(windows))]
    let _ = app;
    let lease = registry.begin(&id)?;
    if running.0.lock().await.contains_key(&id) {
        return Err("turn_busy");
    }

    let (cwd, permission) = 准备聊天范围(scope).await?;
    let mut process = AppServerProcess::spawn(crate::模型目录程序(), &cwd, None)
        .await
        .map_err(|_| "engine_unavailable")?;
    let result = reconnect(&mut process, &id, &cwd, permission, confirmed, &lease).await;
    let mut history = match result {
        Ok(ReconnectResult::Connected { history }) => history,
        result => {
            process
                .terminate_and_wait()
                .await
                .map_err(|_| "cleanup_failed")?;
            return result;
        }
    };
    let thread = 活动线程 {
        进程: process,
        请求编号: 9,
        助理权限: permission,
        工作目录: cwd,
        配置域: None,
        模型: history.model_settings.clone(),
    };
    history.can_send = true;
    running.0.lock().await.insert(id, thread);
    Ok(ReconnectResult::Connected { history })
}

async fn reconnect(
    process: &mut AppServerProcess,
    id: &str,
    cwd: &Path,
    permission: Option<个人助理权限>,
    confirmed: Option<ResumeTarget>,
    lease: &TurnLease<'_>,
) -> Result<ReconnectResult, &'static str> {
    let directory = cwd.to_str().ok_or("directory_invalid")?;
    let mut dispatched = false;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        process.initialize(1, json!({"clientInfo":{"name":"twinny-desktop","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}}))
            .await.map_err(|_| "connection_failed")?;
        let summary = process.request(2, "thread/read", json!({"threadId":id,"includeTurns":false}))
            .await.map_err(|_| "read_failed")?;
        let stored = summary.pointer("/result/thread").ok_or("invalid_response")?;
        if stored["id"].as_str() != Some(id) || stored["ephemeral"].as_bool() != Some(false)
            || !matches!(stored.pointer("/status/type").and_then(Value::as_str), Some("idle" | "notLoaded"))
            || !same_directory(stored.get("cwd"), cwd).await
        {
            return Err("resume_unavailable");
        }
        let selection = model_settings(stored).ok_or("resume_unavailable")?;
        let config = process.request(3, "config/read", json!({"cwd":directory}))
            .await.map_err(|_| "resume_unavailable")?;
        let config = config.pointer("/result/config").and_then(Value::as_object).ok_or("invalid_response")?;
        let configured = match config.get("model_provider") {
            None | Some(Value::Null) => "openai",
            Some(value) => value.as_str().ok_or("invalid_response")?,
        };
        if selection.provider.as_deref() != Some(configured) { return Err("resume_provider_changed"); }
        let goal = goal_management::read(process, 4, id).await.map_err(|_| "resume_unavailable")?;
        if goal.as_ref().is_some_and(|goal| !matches!(goal.status.as_str(), "paused" | "complete" | "blocked" | "budgetLimited" | "usageLimited")) {
            return Err("resume_goal_active");
        }
        // Stored threads expose a provider ID but do not record its base URL.
        // Confirm the current receiver explicitly, even if the ID is unchanged.
        let provider = config.get("model_providers").and_then(|providers| providers.get(configured));
        let provider = provider.filter(|entry| entry.is_object()).ok_or("resume_endpoint_unverified")?;
        let target = resume_target(id, configured, &selection.model, provider).ok_or("resume_endpoint_unverified")?;
        if confirmed.as_ref() != Some(&target) {
            return Ok(ReconnectResult::Confirm { target });
        }
        #[cfg(windows)]
        if let Some(permission) = permission { permission.核验受限沙箱(process, 5).await?; }
        let mut params = match permission {
            Some(permission) => permission.codex新线程参数(cwd).map_err(directory_error)?,
            None => json!({"cwd":directory}),
        };
        params["threadId"] = json!(id);
        params["excludeTurns"] = json!(true);
        params["config"] = json!({"model_providers":{(configured):{"base_url":provider["base_url"]}}});
        selection.apply_to_thread(&mut params).map_err(|_| "invalid_response")?;

        // Resume can release persisted work before replying. Journal that boundary
        // and keep it until the same runtime confirms the original thread is idle.
        lease.mark_unknown()?;
        dispatched = true;
        let guard = |event| observe_resume_event(event, id, lease);
        let resumed = process.request_with_event_handler(6, "thread/resume", params, guard).await;
        if matches!(&resumed, Err(AppServerError::Remote { 错误 }) if 错误.pointer("/data/type").and_then(Value::as_str) == Some("modelProviderMismatch")) {
            lease.complete()?;
            dispatched = false;
            return Err("resume_provider_changed");
        }
        let response = resumed.map_err(|_| "result_unknown")?;
        let result = response.get("result").ok_or("result_unknown")?;
        if result.pointer("/thread/id").and_then(Value::as_str) != Some(id)
            || result.pointer("/thread/status/type").and_then(Value::as_str) != Some("idle")
            || !same_directory(result.get("cwd"), cwd).await
            || !same_directory(result.pointer("/thread/cwd"), cwd).await
            || !model_settings(result).is_some_and(|actual| {
                actual.provider == selection.provider && selection.matches(Some(&actual.model), actual.effort.as_deref())
            })
            || permission.is_some_and(|permission| !permission.核对线程权限(result))
        {
            return Err("result_unknown");
        }

        let restored_goal = process.request_with_event_handler(7, "thread/goal/get", json!({"threadId":id}), guard)
            .await.map_err(|_| "result_unknown")?;
        if crate::GoalSnapshot::from_response(&restored_goal, id).map_err(|_| "result_unknown")? != goal {
            return Err("result_unknown");
        }
        let history = process.request_with_event_handler(8, "thread/read", json!({"threadId":id,"includeTurns":true}), guard)
            .await.map_err(|_| "result_unknown")?;
        let mut history = parse_history(history, id).map_err(|_| "result_unknown")?;
        if history.status.as_deref() != Some("idle") { return Err("result_unknown"); }
        history.model_settings = model_settings(result);
        lease.complete()?;
        Ok(ReconnectResult::Connected { history })
    }).await;
    result.unwrap_or_else(|_| {
        Err(if dispatched {
            "result_unknown"
        } else {
            "timeout"
        })
    })
}

fn resume_target(id: &str, provider: &str, model: &str, config: &Value) -> Option<ResumeTarget> {
    let base = config.get("base_url")?.as_str()?;
    let url = url::Url::parse(base).ok()?;
    let path = url.path().trim_end_matches('/');
    // Only show endpoints whose path is empty or a public API version.
    // Some gateway URLs carry private routing tokens in arbitrary paths.
    let displayable_path = path.is_empty()
        || path.strip_prefix("/v").is_some_and(|version| {
            !version.is_empty() && version.bytes().all(|byte| byte.is_ascii_digit())
        });
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.host().is_none()
        || !displayable_path
        || !config.get("query_params").is_none_or(|value| {
            value.is_null() || value.as_object().is_some_and(|params| params.is_empty())
        })
    {
        return None;
    }
    let identity = serde_json::to_vec(&(id, provider, model, base)).ok()?;
    Some(ResumeTarget {
        provider: provider.to_owned(),
        model: model.to_owned(),
        receiver: url.to_string(),
        binding: format!("{:x}", Sha256::digest(identity)),
    })
}

async fn same_directory(value: Option<&Value>, expected: &Path) -> bool {
    let Some(path) = value.and_then(Value::as_str).map(PathBuf::from) else {
        return false;
    };
    tokio::task::spawn_blocking(move || personal_workspace::核验工作目录(&path))
        .await
        .is_ok_and(|path| path.is_ok_and(|path| path == expected))
}

fn observe_resume_event(
    event: AppServerEvent,
    id: &str,
    lease: &TurnLease<'_>,
) -> Result<Option<Value>, AppServerError> {
    let unexpected = AppServerError::UnansweredServerRequest;
    match event {
        AppServerEvent::ServerRequest(_) => Err(unexpected),
        AppServerEvent::Notification(value)
            if value.pointer("/params/threadId").and_then(Value::as_str) == Some(id) =>
        {
            let method = value
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if matches!(method, "turn/started" | "turn/completed") || method.starts_with("item/") {
                if let Some(turn) = value
                    .pointer("/params/turn/id")
                    .or_else(|| value.pointer("/params/turnId"))
                    .and_then(Value::as_str)
                    .filter(|turn| !turn.is_empty())
                {
                    lease
                        .record_turn(turn)
                        .map_err(|_| AppServerError::UnansweredServerRequest)?;
                }
                return Err(unexpected);
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_binds_the_confirmation_to_thread_and_endpoint() {
        let base = json!({"base_url":"https://example.test/v1"});
        let first = resume_target("a", "provider", "model", &base).unwrap();
        assert_eq!(first.receiver, "https://example.test/v1");
        assert!(resume_target("b", "provider", "model", &base).is_some_and(|other| other != first));
        let changed = json!({"base_url":"https://example.test/v2"});
        assert!(
            resume_target("a", "provider", "model", &changed).is_some_and(|other| other != first)
        );
        for url in [
            "https://name:key@example.test/v1",
            "https://example.test/private-key/v1",
            "https://example.test/v1?key=secret",
        ] {
            assert!(resume_target("a", "provider", "model", &json!({"base_url":url})).is_none());
        }
    }

    #[test]
    fn reconnect_does_not_accept_an_early_turn() {
        let journal = std::env::temp_dir().join(format!(
            "twinny-reconnect-turn-{}.jsonl",
            std::process::id()
        ));
        let registry = TurnRegistry::load(journal.clone()).unwrap();
        let lease = registry.begin("restoring").unwrap();
        lease.mark_unknown().unwrap();
        let started = |thread| {
            AppServerEvent::Notification(json!({
                "method":"turn/started", "params":{"threadId":thread,"turn":{"id":"early"}}
            }))
        };
        assert!(observe_resume_event(started("other"), "restoring", &lease).is_ok());
        assert_eq!(
            registry.read_unknown().unwrap().get("restoring"),
            Some(&None)
        );
        assert!(observe_resume_event(started("restoring"), "restoring", &lease).is_err());
        drop(lease);
        let reloaded = TurnRegistry::load(journal).unwrap();
        assert_eq!(
            reloaded
                .read_unknown()
                .unwrap()
                .get("restoring")
                .and_then(Option::as_deref),
            Some("early")
        );
        assert!(matches!(reloaded.begin("restoring"), Err("result_unknown")));
    }
}
