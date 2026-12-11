use std::{
    fs,
    io::{self, Write},
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use serde_json::json;
use tauri::Emitter;
use twinny_core::codex::{
    app_server::AppServerProcess,
    goal_management,
    会话导入::{会话导入暂存, 暂存会话导入, 读取导入概要},
};

use crate::runtime_domain::{核验配置域名称, 读取有效启动配置域, 运行域};

#[derive(Default)]
pub(crate) struct 配置域修改(tokio::sync::Mutex<()>);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct 配置域条目 {
    id: String,
    created_at: Option<u64>,
    sessions: Option<usize>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct 配置域快照 {
    current: String,
    next: String,
    overridden: bool,
    preference_invalid: bool,
    profiles: Vec<配置域条目>,
}

#[tauri::command]
pub(crate) async fn native_profiles(
    window: tauri::WebviewWindow,
    domain: tauri::State<'_, 运行域>,
) -> Result<配置域快照, &'static str> {
    crate::attachments::check_window(&window)?;
    let 当前 = domain.当前配置域.clone();
    let 启动 = domain.启动配置文件.clone();
    let 配置域根 = domain.配置域根.clone();
    let 强制 = domain.强制配置域;
    tokio::task::spawn_blocking(move || {
        let mut 配置域 = vec![配置域条目 {
            id: "default".into(),
            created_at: None,
            sessions: None,
        }];
        for 项 in fs::read_dir(&配置域根).map_err(|_| "profile_unavailable")? {
            let 项 = 项.map_err(|_| "profile_unavailable")?;
            let Ok(名称) = 项.file_name().into_string() else {
                continue;
            };
            if 名称.starts_with("import-")
                && 核验配置域名称(&名称)
                && 项.file_type().is_ok_and(|类型| 类型.is_dir())
                && let Ok(Some(记录)) = 读取导入概要(&项.path())
            {
                配置域.push(配置域条目 {
                    id: 名称,
                    created_at: Some(记录.created_at),
                    sessions: Some(记录.sessions),
                });
            }
        }
        配置域[1..].sort_by_key(|项| std::cmp::Reverse(项.created_at));
        if !配置域.iter().any(|项| 项.id == 当前) {
            配置域.push(配置域条目 {
                id: 当前.clone(),
                created_at: None,
                sessions: None,
            });
        }
        let (下次, 需修复) = if 强制 {
            (当前.clone(), false)
        } else {
            match 读取有效启动配置域(&启动, &配置域根) {
                Ok(名称) => (名称, false),
                Err(_) => (当前.clone(), true),
            }
        };
        Ok(配置域快照 {
            current: 当前,
            next: 下次,
            overridden: 强制,
            preference_invalid: 需修复,
            profiles: 配置域,
        })
    })
    .await
    .map_err(|_| "profile_unavailable")?
}

#[tauri::command]
pub(crate) async fn select_native_profile(
    id: String,
    window: tauri::WebviewWindow,
    domain: tauri::State<'_, 运行域>,
    gate: tauri::State<'_, 配置域修改>,
) -> Result<(), &'static str> {
    crate::attachments::check_window(&window)?;
    let _占用 = gate.0.try_lock().map_err(|_| "profile_busy")?;
    if domain.强制配置域 {
        return Err("profile_overridden");
    }
    if !核验配置域名称(&id) || (id != "default" && !id.starts_with("import-")) {
        return Err("profile_invalid");
    }
    let 目标 = domain.配置域根.join(&id);
    let 启动 = domain.启动配置文件.clone();
    tokio::task::spawn_blocking(move || {
        if id != "default"
            && !(目标.symlink_metadata().is_ok_and(|属性| 属性.is_dir())
                && 读取导入概要(&目标).is_ok_and(|记录| 记录.is_some()))
        {
            return Err("profile_invalid");
        }
        保存启动选择(&启动, &id).map_err(|_| "profile_save_failed")
    })
    .await
    .map_err(|_| "profile_save_failed")?
}

fn 保存启动选择(目标: &Path, 名称: &str) -> io::Result<()> {
    let 时间 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let 暂存 = 目标.with_extension(format!("{}.{时间}.tmp", std::process::id()));
    let mut 文件 = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&暂存)?;
    let 写入 = writeln!(文件, "{名称}").and_then(|()| 文件.sync_all());
    drop(文件);
    let 保存 = 写入.and_then(|()| fs::rename(&暂存, 目标));
    if 保存.is_err() {
        let _ = fs::remove_file(暂存);
    }
    保存
}

#[tauri::command]
pub(crate) async fn import_native_sessions(
    title: String,
    window: tauri::WebviewWindow,
    domain: tauri::State<'_, 运行域>,
    gate: tauri::State<'_, 配置域修改>,
) -> Result<Option<配置域条目>, &'static str> {
    crate::attachments::check_window(&window)?;
    let _占用 = gate.0.try_lock().map_err(|_| "profile_busy")?;
    let 引擎 = domain.引擎程序()?;
    let Some(来源) = crate::select_directory(window.clone(), title).await? else {
        return Ok(None);
    };
    let 根 = domain.配置域根.clone();
    let 待发布 = tokio::task::spawn_blocking(move || 暂存会话导入(&来源, &根))
        .await
        .map_err(|_| "session_import_unavailable")?
        .map_err(导入错误)?;
    验证引擎可读(&引擎, &待发布).await?;
    let (id, 记录) = tokio::task::spawn_blocking(move || 待发布.发布())
        .await
        .map_err(|_| "session_import_unavailable")?
        .map_err(导入错误)?;
    let _ = window.emit("twinny:profiles-changed", ());
    Ok(Some(配置域条目 {
        id,
        created_at: Some(记录.created_at),
        sessions: Some(记录.sessions),
    }))
}

fn 导入错误(错误: io::Error) -> &'static str {
    match 错误.kind() {
        io::ErrorKind::Interrupted => "session_import_changed",
        io::ErrorKind::NotFound => "session_import_missing",
        io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput => "session_import_format",
        _ => "session_import_unavailable",
    }
}

async fn 验证引擎可读(
    引擎: &Path, 导入: &会话导入暂存
) -> Result<(), &'static str> {
    let 配置域 = 导入.引擎目录();
    let 有目标 = 配置域.join("goals_1.sqlite").is_file();
    let mut 服务 = AppServerProcess::spawn(引擎, &配置域, Some(&配置域))
        .await
        .map_err(|_| "session_import_unavailable")?;
    let 单次上限 = Duration::from_secs(30);
    let 总上限 = Duration::from_secs(
        (导入.会话编号().len() as u64)
            .saturating_mul(5)
            .saturating_add(30),
    );
    let 读取 = tokio::time::timeout(总上限, async {
        tokio::time::timeout(
            单次上限,
            服务.initialize(
                1,
                json!({
                    "clientInfo":{"name":"twinny-import","version":env!("CARGO_PKG_VERSION")},
                    "capabilities":{"experimentalApi":true}
                }),
            ),
        )
        .await
        .map_err(|_| "session_import_unavailable")?
        .map_err(|_| "session_import_unavailable")?;
        for (序号, 原编号) in 导入.会话编号().iter().enumerate() {
            // 让官方引擎读取每条会话历史，仅传回最新一页摘要。
            let 编号 = 原编号.to_string();
            let 响应 = tokio::time::timeout(
                单次上限,
                服务.request(
                    3 + 序号 as u64,
                    "thread/turns/list",
                    json!({"threadId":编号,"limit":1}),
                ),
            )
            .await
            .map_err(|_| "session_import_unavailable")?
            .map_err(|_| "session_import_unavailable")?;
            if !响应
                .pointer("/result/data")
                .is_some_and(serde_json::Value::is_array)
            {
                return Err("session_import_format");
            }
        }
        if 有目标 {
            let 代表编号 = 导入.会话编号()[0].to_string();
            tokio::time::timeout(单次上限, goal_management::read(&mut 服务, 2, &代表编号))
                .await
                .map_err(|_| "session_import_unavailable")?
                .map_err(|_| "session_import_format")?;
        }
        Ok(())
    })
    .await
    .unwrap_or(Err("session_import_unavailable"));
    服务
        .terminate_and_wait()
        .await
        .map_err(|_| "session_import_unavailable")?;
    读取
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[tokio::test]
    #[ignore = "使用真实 Codex App Server 与独立的离线验收来源"]
    async fn 真引擎读取导入的原编号和暂停目标() {
        let 来源 = PathBuf::from(std::env::var_os("TWINNY_TEST_IMPORT_SOURCE").unwrap());
        let 目标 = PathBuf::from(std::env::var_os("TWINNY_TEST_IMPORT_TARGET").unwrap());
        let 引擎 = PathBuf::from(std::env::var_os("TWINNY_TEST_CODEX_BINARY").unwrap());
        let 原目标 = std::env::var("TWINNY_TEST_IMPORT_GOAL").unwrap();
        let 导入 = 暂存会话导入(&来源, &目标).unwrap();
        验证引擎可读(&引擎, &导入).await.unwrap();
        let 编号 = 导入.会话编号()[0].to_string();
        let (配置域, 记录) = 导入.发布().unwrap();
        assert!(记录.sessions > 0);
        let 配置域 = 目标.join(配置域).join("codex");
        assert!(!配置域.join("auth.json").exists());
        let 历史 = crate::resume_session_inner(编号.clone(), Some((&引擎, &配置域)))
            .await
            .unwrap();
        assert_eq!(历史.id, 编号);
        let 目标 = crate::read_goal_in(&编号, &引擎, &配置域)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(目标.objective, 原目标);
        assert_eq!(目标.status, "paused");
    }
}
