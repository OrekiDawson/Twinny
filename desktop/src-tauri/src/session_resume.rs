use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tauri::Manager;
use twinny_core::codex::app_server::{AppServerError, AppServerEvent, AppServerProcess};
use twinny_core::codex::model_catalog::ModelChoice;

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
    fork: bool,
}

#[derive(serde::Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub(crate) enum ReconnectResult {
    Confirm {
        target: ResumeTarget,
    },
    Connected {
        history: SessionHistory,
        branch_title: Option<String>,
    },
}

#[tauri::command]
pub(crate) async fn reconnect_session(
    id: String,
    scope: ChatScope,
    locale: String,
    confirmed: Option<ResumeTarget>,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    registry: tauri::State<'_, TurnRegistry>,
    running: tauri::State<'_, 活动聊天>,
    domain: tauri::State<'_, crate::运行域>,
) -> Result<ReconnectResult, &'static str> {
    attachments::check_window(&window)?;
    if id.trim().is_empty() || id.len() > 256 {
        return Err("invalid_session");
    }
    let lifecycle = app.state::<crate::desktop_lifecycle::生命周期>();
    let _command = lifecycle.接收命令()?;
    let lease = registry.begin(&id)?;
    if running.0.lock().await.contains_key(&id) {
        return Err("turn_busy");
    }

    let (cwd, permission) = 准备聊天范围(scope, &domain).await?;
    let program = domain.引擎程序()?;
    let mut process = AppServerProcess::spawn(&program, &cwd, Some(&domain.引擎配置目录))
        .await
        .map_err(|_| "engine_unavailable")?;
    let 分支名称后缀 = if locale == "zh-CN" {
        "（分支）"
    } else {
        " (branch)"
    };
    let 授权目录 = domain.配置域目录.join("会话接收方授权");
    let result = reconnect(
        &mut process,
        &id,
        &cwd,
        permission,
        confirmed,
        &lease,
        分支名称后缀,
        &授权目录,
    )
    .await;
    let (mut history, branch_title) = match result {
        Ok(ReconnectResult::Connected {
            history,
            branch_title,
        }) => (history, branch_title),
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
        请求编号: 20,
        助理权限: permission,
        已核实权限: history.permission,
        权限待核实: false,
        工作目录: cwd,
        配置域: Some(domain.引擎配置目录.clone()),
        程序: program,
        模型: history.model_settings.clone(),
        计划模式: history.planning,
    };
    history.can_send = true;
    running.0.lock().await.insert(history.id.clone(), thread);
    Ok(ReconnectResult::Connected {
        history,
        branch_title,
    })
}

async fn reconnect(
    process: &mut AppServerProcess,
    id: &str,
    cwd: &Path,
    permission: Option<个人助理权限>,
    confirmed: Option<ResumeTarget>,
    lease: &TurnLease<'_>,
    分支名称后缀: &str,
    授权目录: &Path,
) -> Result<ReconnectResult, &'static str> {
    let directory = cwd.to_str().ok_or("directory_invalid")?;
    let mut dispatched = false;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        process.initialize(1, json!({"clientInfo":{"name":"twinny-desktop","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}}))
            .await.map_err(|_| "connection_failed")?;
        let summary = process.request(2, "thread/read", json!({"threadId":id,"includeTurns":true}))
            .await.map_err(|_| "read_failed")?;
        let stored = summary.pointer("/result/thread").ok_or("invalid_response")?;
        if stored["id"].as_str() != Some(id) || stored["ephemeral"].as_bool() != Some(false)
            || !matches!(stored.pointer("/status/type").and_then(Value::as_str), Some("idle" | "notLoaded"))
            || !same_directory(stored.get("cwd"), cwd).await
        {
            return Err("resume_unavailable");
        }
        if let Some(source) = stored["forkedFromId"].as_str()
            && lease.registry.read_unknown()?.contains_key(source)
        {
            return Err("resume_unverified_fork");
        }
        let mut selection = model_settings(stored).ok_or("resume_unavailable")?;
        let config = process.request(3, "config/read", json!({"cwd":directory}))
            .await.map_err(|_| "resume_unavailable")?;
        let config = config.pointer("/result/config").and_then(Value::as_object).ok_or("invalid_response")?;
        let configured = match config.get("model_provider") {
            None | Some(Value::Null) => "openai",
            Some(value) => value.as_str().ok_or("invalid_response")?,
        };
        let fork = selection.provider.as_deref() != Some(configured);
        if fork {
            selection = ModelChoice {
                provider: Some(configured.to_owned()),
                model: config.get("model").and_then(Value::as_str).filter(|value| !value.is_empty())
                    .ok_or("resume_provider_model_required")?.to_owned(),
                effort: config.get("model_reasoning_effort").and_then(Value::as_str).map(str::to_owned),
            };
        }
        let goal = goal_management::read(process, 4, id).await.map_err(|_| "resume_unavailable")?;
        if goal.as_ref().is_some_and(|goal| !matches!(goal.status.as_str(), "paused" | "complete" | "blocked" | "budgetLimited" | "usageLimited")) {
            return Err("resume_goal_active");
        }
        // Stored threads expose a provider ID but do not record its base URL.
        // Confirm the current receiver explicitly, even if the ID is unchanged.
        let provider = config.get("model_providers").and_then(|providers| providers.get(configured));
        let provider = provider.filter(|entry| entry.is_object()).ok_or("resume_endpoint_unverified")?;
        let turns = stored.get("turns").and_then(Value::as_array).ok_or("invalid_response")?;
        let mut target = resume_target(id, configured, &selection.model, provider).ok_or("resume_endpoint_unverified")?;
        if fork {
            可分支历史末轮(turns)?;
            核验无待转移资料(process, id, 6, |_| Ok(None)).await?;
            let history_binding = serde_json::to_vec(&(&target.binding, &goal, turns)).map_err(|_| "invalid_response")?;
            target.binding = format!("{:x}", Sha256::digest(history_binding));
            target.fork = true;
        }
        let 明确授权 = confirmed.as_ref() == Some(&target);
        let 授权路径 = 授权目录.join(format!("{}.approved", target.binding));
        if !明确授权 && (fork || !授权路径.is_file()) {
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
        if fork {
            params["lastTurnId"] = json!(可分支历史末轮(turns)?);
            params["deferGoalContinuation"] = json!(true);
        }

        // Resume can release persisted work before replying. Journal that boundary
        // and keep it until the same runtime confirms the original thread is idle.
        lease.mark_unknown()?;
        dispatched = true;
        let guard = |event| observe_resume_event(event, id, lease, fork);
        let method = if fork { "thread/fork" } else { "thread/resume" };
        let resumed = process.request_with_event_handler(8, method, params, guard).await;
        if !fork && matches!(&resumed, Err(AppServerError::Remote { 错误 }) if 错误.pointer("/data/type").and_then(Value::as_str) == Some("modelProviderMismatch")) {
            lease.complete()?;
            dispatched = false;
            return Err("resume_provider_changed");
        }
        let response = resumed.map_err(|_| "result_unknown")?;
        let result = response.get("result").ok_or("result_unknown")?;
        let resumed_id = result.pointer("/thread/id").and_then(Value::as_str)
            .filter(|value| !value.is_empty() && value.len() <= 256).ok_or("result_unknown")?;
        let identity_valid = if fork {
            resumed_id != id && result.pointer("/thread/forkedFromId").and_then(Value::as_str) == Some(id)
        } else { resumed_id == id };
        if !identity_valid
            || result.pointer("/thread/status/type").and_then(Value::as_str) != Some("idle")
            || !same_directory(result.get("cwd"), cwd).await
            || !same_directory(result.pointer("/thread/cwd"), cwd).await
            || !model_settings(result).is_some_and(|actual| {
                actual.provider == selection.provider && selection.matches(Some(&actual.model), actual.effort.as_deref())
            })
            || permission.is_some_and(|permission| !permission.核对线程权限(result, cwd))
        {
            return Err("result_unknown");
        }

        let restored_goal = process.request_with_event_handler(9, "thread/goal/get", json!({"threadId":resumed_id}), guard)
            .await.map_err(|_| "result_unknown")?;
        if crate::GoalSnapshot::from_response(&restored_goal, resumed_id).map_err(|_| "result_unknown")? != goal {
            return Err("result_unknown");
        }
        let history = process.request_with_event_handler(10, "thread/read", json!({"threadId":resumed_id,"includeTurns":true}), guard)
            .await.map_err(|_| "result_unknown")?;
        let branch_title = if fork {
            if history.pointer("/result/thread/turns").and_then(Value::as_array) != Some(turns) {
                return Err("result_unknown");
            }
            let original = process.request_with_event_handler(11, "thread/goal/get", json!({"threadId":id}), guard)
                .await.map_err(|_| "result_unknown")?;
            if crate::GoalSnapshot::from_response(&original, id).map_err(|_| "result_unknown")? != goal {
                return Err("result_unknown");
            }
            核验无待转移资料(process, id, 12, guard).await.map_err(|_| "result_unknown")?;
            let source_title = stored["name"].as_str().filter(|name| !name.trim().is_empty())
                .or_else(|| stored["preview"].as_str()).unwrap_or_default();
            let source_title: String = attachments::prompt_preview(source_title).lines().next().unwrap_or_default().trim().chars().take(72).collect();
            let branch_title = format!("{source_title}{分支名称后缀}");
            process.request_with_event_handler(14, "thread/name/set", json!({"threadId":resumed_id,"name":branch_title}), guard).await
                .map_err(|_| "result_unknown")?;
            let saved = process.request_with_event_handler(15, "thread/read", json!({"threadId":resumed_id,"includeTurns":false}), guard).await
                .map_err(|_| "result_unknown")?;
            if saved.pointer("/result/thread/id").and_then(Value::as_str) != Some(resumed_id)
                || saved.pointer("/result/thread/name").and_then(Value::as_str) != Some(branch_title.as_str())
                || saved.pointer("/result/thread/status/type").and_then(Value::as_str) != Some("idle")
            {
                return Err("result_unknown");
            }
            Some(branch_title)
        } else { None };
        let mut history = parse_history(history, resumed_id).map_err(|_| "result_unknown")?;
        if history.status.as_deref() != Some("idle") { return Err("result_unknown"); }
        history.model_settings = model_settings(result);
        history.permission = 个人助理权限::从线程回执读取(result, cwd);
        history.planning = result.pointer("/collaborationMode/mode").and_then(Value::as_str) == Some("plan");
        lease.complete()?;
        if 明确授权 && !fork {
            // Only a successful, explicitly approved resume creates this scoped receipt.
            if let Err(错误) = std::fs::create_dir_all(授权目录)
                .and_then(|()| std::fs::OpenOptions::new().write(true).create_new(true).open(授权路径))
                && 错误.kind() != std::io::ErrorKind::AlreadyExists
            {
                eprintln!("Twinny 保存会话接收方授权失败：{:?}", 错误.kind());
            }
        }
        Ok(ReconnectResult::Connected { history, branch_title })
    }).await;
    result.unwrap_or_else(|_| {
        Err(if dispatched {
            "result_unknown"
        } else {
            "timeout"
        })
    })
}

fn 可分支历史末轮(turns: &[Value]) -> Result<&str, &'static str> {
    let last = turns.last().ok_or("resume_fork_empty")?;
    if !turns.iter().all(|turn| {
        matches!(
            turn["status"].as_str(),
            Some("completed" | "failed" | "interrupted")
        ) && turn["completedAt"].as_i64().is_some_and(|time| time > 0)
    }) {
        return Err("resume_fork_pending");
    }
    last["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("invalid_response")
}

async fn 核验无待转移资料(
    process: &mut AppServerProcess,
    id: &str,
    编号: u64,
    guard: impl FnMut(AppServerEvent) -> Result<Option<Value>, AppServerError> + Copy,
) -> Result<(), &'static str> {
    for (编号, 方法, 错误) in [
        (编号, "thread/queue/list", "resume_fork_queue"),
        (
            编号 + 1,
            "thread/attachment/list",
            "resume_fork_attachments",
        ),
    ] {
        let reply = process
            .request_with_event_handler(编号, 方法, json!({"threadId":id,"limit":1}), guard)
            .await
            .map_err(|_| "resume_fork_unsupported")?;
        if !reply
            .pointer("/result/data")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
            || reply.pointer("/result/nextCursor") != Some(&Value::Null)
        {
            return Err(错误);
        }
    }
    Ok(())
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
    // Bind effective authenticated routing as well as the visible endpoint.
    let identity = serde_json::to_vec(&(id, provider, model, config)).ok()?;
    Some(ResumeTarget {
        provider: provider.to_owned(),
        model: model.to_owned(),
        receiver: url.to_string(),
        binding: format!("{:x}", Sha256::digest(identity)),
        fork: false,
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
    fork: bool,
) -> Result<Option<Value>, AppServerError> {
    let unexpected = AppServerError::UnansweredServerRequest;
    match event {
        AppServerEvent::ServerRequest(_) => Err(unexpected),
        AppServerEvent::Notification(value)
            if fork || value.pointer("/params/threadId").and_then(Value::as_str) == Some(id) =>
        {
            let method = value
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if matches!(method, "turn/started" | "turn/completed") || method.starts_with("item/") {
                if !fork
                    && let Some(turn) = value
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
    fn 跨供应商分支需要已确认的末轮终态() {
        let completed = json!({"id":"a","status":"failed","completedAt":40});
        assert_eq!(可分支历史末轮(std::slice::from_ref(&completed)), Ok("a"));
        for other in [
            json!({"id":"b","status":"interrupted"}),
            json!({"id":"b","status":"inProgress","completedAt":40}),
        ] {
            assert_eq!(
                可分支历史末轮(&[completed.clone(), other]),
                Err("resume_fork_pending")
            );
        }
    }

    #[test]
    fn reconnect_binds_the_confirmation_to_thread_and_endpoint() {
        let base = json!({"base_url":"https://example.test/v1"});
        let first = resume_target("a", "provider", "model", &base).unwrap();
        assert_eq!(first.receiver, "https://example.test/v1");
        assert!(resume_target("b", "provider", "model", &base).is_some_and(|other| other != first));
        let changed_auth = json!({"base_url":"https://example.test/v1","env_key":"OTHER_KEY"});
        assert!(
            resume_target("a", "provider", "model", &changed_auth)
                .is_some_and(|other| other != first)
        );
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
        assert!(observe_resume_event(started("other"), "restoring", &lease, false).is_ok());
        assert!(observe_resume_event(started("new-fork"), "restoring", &lease, true).is_err());
        assert_eq!(
            registry.read_unknown().unwrap().get("restoring"),
            Some(&None)
        );
        assert!(observe_resume_event(started("restoring"), "restoring", &lease, false).is_err());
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
