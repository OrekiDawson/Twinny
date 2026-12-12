use std::time::Duration;

use serde_json::{Value, json};
use tauri::Manager;
use twinny_core::codex::app_server::{AppServerError, AppServerEvent};

use crate::{TurnRegistry, 个人助理权限, 活动聊天};

#[tauri::command]
pub(crate) async fn update_session_permission(
    id: String,
    permission: 个人助理权限,
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    registry: tauri::State<'_, TurnRegistry>,
    running: tauri::State<'_, 活动聊天>,
) -> Result<个人助理权限, &'static str> {
    crate::attachments::check_window(&window)?;
    if id.trim().is_empty() || id.len() > 256 {
        return Err("invalid_session");
    }
    let lifecycle = app.state::<crate::desktop_lifecycle::生命周期>();
    let _command = lifecycle.接收命令()?;
    let _lease = registry.begin(&id)?;
    let mut thread = running
        .0
        .lock()
        .await
        .remove(&id)
        .ok_or("resume_guard_unavailable")?;
    let result = async {
        if thread.助理权限.is_some() {
            return Err("permission_unavailable");
        }
        let number = thread.请求编号;
        thread.请求编号 = number.checked_add(2).ok_or("permission_unavailable")?;
        #[cfg(windows)]
        if permission != 个人助理权限::完整访问 {
            let result = tokio::time::timeout(
                Duration::from_secs(5),
                permission.核验受限沙箱(&mut thread.进程, number),
            )
            .await;
            if !matches!(result, Ok(Ok(()))) {
                return Err("project_sandbox_not_ready");
            }
        }
        let params = permission.更新线程权限(&id, &thread.工作目录);
        let mut confirmed = false;
        let mut observe = |event| {
            match event {
                AppServerEvent::Notification(event) => {
                    if let Some(matches) = matches_settings(&event, &id, &params) {
                        confirmed = matches;
                    }
                }
                AppServerEvent::ServerRequest(_) => {
                    return Err(AppServerError::UnansweredServerRequest);
                }
                _ => {}
            }
            Ok(None)
        };
        let request = thread.进程.request_with_event_handler(
            number + 1,
            "thread/settings/update",
            params.clone(),
            &mut observe,
        );
        let result = tokio::time::timeout(Duration::from_secs(10), request).await;
        match result {
            Ok(Ok(value)) if value["result"].is_object() => {}
            Ok(Err(AppServerError::Remote { 错误 })) if 错误["code"] == -32601 => {
                return Err("permission_unsupported");
            }
            Ok(Err(AppServerError::Remote { .. })) => {
                thread.权限待核实 = true;
                thread.已核实权限 = None;
                return Err("permission_rejected");
            }
            _ => {
                thread.权限待核实 = true;
                thread.已核实权限 = None;
                return Err("permission_unconfirmed");
            }
        }
        if !confirmed {
            let wait = async {
                loop {
                    match thread.进程.next_event().await {
                        Ok(AppServerEvent::Notification(event)) => {
                            if let Some(matches) = matches_settings(&event, &id, &params) {
                                return matches;
                            }
                        }
                        Ok(
                            AppServerEvent::ServerRequest(_)
                            | AppServerEvent::Exited(_)
                            | AppServerEvent::StdoutClosed,
                        )
                        | Err(_) => return false,
                        _ => {}
                    }
                }
            };
            confirmed = tokio::time::timeout(Duration::from_secs(5), wait)
                .await
                .unwrap_or(false);
        }
        thread.权限待核实 = !confirmed;
        thread.已核实权限 = confirmed.then_some(permission);
        confirmed
            .then_some(permission)
            .ok_or("permission_unconfirmed")
    }
    .await;
    running.0.lock().await.insert(id, thread);
    result
}

fn matches_settings(event: &Value, id: &str, requested: &Value) -> Option<bool> {
    if event["method"] != "thread/settings/updated" || event["params"]["threadId"] != id {
        return None;
    }
    let actual = &event["params"]["threadSettings"];
    let policy = &actual["sandboxPolicy"];
    let expected = &requested["sandboxPolicy"];
    let workspace = expected["type"] == "workspaceWrite";
    Some(
        policy["type"] == expected["type"]
            && actual["approvalPolicy"] == requested["approvalPolicy"]
            && requested["approvalsReviewer"].as_str().is_some_and(|预期| {
                actual["approvalsReviewer"].is_string()
                    && twinny_core::personal_workspace::核验审批方式(
                        &actual["approvalsReviewer"],
                        预期,
                    )
            })
            && (!workspace
                || (policy["networkAccess"] == json!(false)
                    && workspace_root_matches(
                        &actual["cwd"],
                        &policy["writableRoots"],
                        &expected["writableRoots"],
                    ))),
    )
}

fn workspace_root_matches(cwd: &Value, actual: &Value, expected: &Value) -> bool {
    let (Some(cwd), Some(actual), Some(expected)) =
        (cwd.as_str(), actual.as_array(), expected[0].as_str())
    else {
        return false;
    };
    let matches = |path: &str| {
        std::path::Path::new(path) == std::path::Path::new(expected)
            || (cfg!(windows)
                && path
                    .trim_start_matches(r"\\?\")
                    .eq_ignore_ascii_case(expected.trim_start_matches(r"\\?\")))
    };
    // Newer Codex omits the working directory from additional writable roots.
    matches(cwd)
        && (actual.is_empty() || (actual.len() == 1 && actual[0].as_str().is_some_and(matches)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acknowledges_only_matching_thread_and_permission_scope() {
        let expected = json!({"approvalPolicy":"on-request","approvalsReviewer":"user","sandboxPolicy":{
            "type":"workspaceWrite","networkAccess":false,"writableRoots":["/project"]
        }});
        let mut event = json!({"method":"thread/settings/updated","params":{
            "threadId":"target","threadSettings":expected.clone()
        }});
        event["params"]["threadSettings"]["cwd"] = json!("/project");
        let mut 自动审批 = expected.clone();
        自动审批["approvalsReviewer"] = json!("auto_review");
        assert_eq!(matches_settings(&event, "target", &自动审批), Some(false));
        event["params"]["threadSettings"]
            .as_object_mut()
            .unwrap()
            .remove("approvalsReviewer");
        assert_eq!(matches_settings(&event, "target", &expected), Some(false));
        event["params"]["threadSettings"]["approvalsReviewer"] = json!("guardian_subagent");
        assert_eq!(matches_settings(&event, "target", &自动审批), Some(true));
        assert_eq!(matches_settings(&event, "target", &expected), Some(false));
        event["params"]["threadSettings"]["approvalsReviewer"] = json!("user");
        assert_eq!(matches_settings(&event, "other", &expected), None);
        assert_eq!(matches_settings(&event, "target", &expected), Some(true));
        event["params"]["threadSettings"]["sandboxPolicy"]["networkAccess"] = json!(true);
        assert_eq!(matches_settings(&event, "target", &expected), Some(false));
        event["params"]["threadSettings"]["sandboxPolicy"]["networkAccess"] = json!(false);
        event["params"]["threadSettings"]["sandboxPolicy"]["writableRoots"] = json!([]);
        assert_eq!(matches_settings(&event, "target", &expected), Some(true));
        event["params"]["threadSettings"]["cwd"] = json!("/other");
        assert_eq!(matches_settings(&event, "target", &expected), Some(false));
        event["params"]["threadSettings"]["cwd"] = json!("/project");
        event["params"]["threadSettings"]["sandboxPolicy"]["writableRoots"] =
            json!(["/project", "/other"]);
        assert_eq!(matches_settings(&event, "target", &expected), Some(false));
    }
}
