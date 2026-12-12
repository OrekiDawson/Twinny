#![cfg_attr(windows, windows_subsystem = "windows")]

mod about;
mod appearance;
#[path = "会话活动.rs"]
mod 会话活动;
mod approval;
mod attachments;
mod firewall;
mod privilege;
mod launch_intent;
mod native_menu;
mod network;
#[path = "网络设置.rs"]
mod 网络设置;
mod retry;
mod runtime_domain;
#[path = "配置域导入.rs"]
mod 配置域导入;
mod session_permission;
mod session_resume;
mod source_control;
mod subagents;
mod window_chrome;
mod window_layout;
mod desktop_lifecycle;
#[cfg(windows)]
#[path = "Windows会话沙箱.rs"]
mod windows_session_sandbox;

use runtime_domain::运行域;
use twinny_core::codex::thread_catalog::{SessionPage, 查询聊天列表};
use twinny_core::codex::会话轮次锁::{会话轮次锁, 获取会话轮次锁, 获取轮次日志锁, 未确认轮次索引, 轮次日志文件};

use std::time::Duration;
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use serde_json::{json, Value};
use tauri::Manager;
use approval::{审批展示, 桌面审批};
use tauri::ipc::Channel;
use twinny_core::codex::app_server::{AppServerEvent, AppServerProcess};
use twinny_core::codex::goal_management::{self, GoalChange, GoalError, GoalSnapshot};
use twinny_core::codex::model_catalog::{self, ModelCatalog, ModelChoice};
use twinny_core::codex::plan_interaction::{self, PlanProgress, 计划执行目标};
use twinny_core::Kody服务::{Kody服务, Kody运行上下文, Kody调用者};
use twinny_core::command_router::{解析斜杠命令, 命令, Kody命令};
use twinny_core::personal_workspace::{self, 个人助理权限};
use twinny_core::provider_catalog;

#[tauri::command]
fn provider_presets() -> Result<Value, &'static str> {
    serde_json::from_str(provider_catalog::内置供应商目录).map_err(|_| "catalog_unavailable")
}

#[tauri::command]
fn preview_provider(
    provider: String, endpoint: String, model: Option<String>, effort: Option<String>,
) -> Result<provider_catalog::Provider配置预览, &'static str> {
    provider_catalog::生成供应商预览(&provider, &endpoint, model.as_deref(), effort.as_deref())
}
use twinny_core::kody_appearance::{Kody外观快照, Kody外观操作, Kody外观存储};

#[tauri::command]
async fn kody_appearance(
    domain: tauri::State<'_, 运行域>,
    operation: Kody外观操作,
) -> Result<Kody外观快照, &'static str> {
    let directory = domain.数据目录.clone();
    tokio::task::spawn_blocking(move || {
        Kody外观存储::打开(&directory)
            .and_then(|store| store.执行(operation))
            .map_err(|_| "appearance_settings_unavailable")
    })
    .await
    .map_err(|_| "appearance_settings_unavailable")?
}

#[tauri::command]
async fn project_repositories(
    workspace: String, window: tauri::WebviewWindow, service: tauri::State<'_, Kody服务>,
) -> Result<Vec<(String, String)>, &'static str> {
    attachments::check_window(&window)?;
    let directory = tokio::task::spawn_blocking(move || {
        personal_workspace::核验工作目录(&PathBuf::from(workspace))
    }).await.map_err(|_| "invalid_target")?.map_err(|_| "invalid_target")?;
    match service.工作树GitHub仓库(&directory).await {
        Ok(repositories) => Ok(repositories),
        Err(error) => {
            if let Ok(directory) = window.path().app_log_dir() {
                tauri::async_runtime::spawn_blocking(move || {
                    let result = std::fs::create_dir_all(&directory).and_then(|()| {
                        let mut log = std::fs::OpenOptions::new().append(true).create(true)
                            .open(directory.join("kody.log"))?;
                        let time = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
                        writeln!(log, "{time} Kody Git remote lookup: {error}")
                    });
                    if result.is_err() { eprintln!("Kody Git remote lookup: {error}"); }
                });
            }
            Err("repository_unavailable")
        }
    }
}

#[tauri::command]
fn copy_message_code(window: tauri::WebviewWindow, text: String) -> Result<(), &'static str> {
    use tauri_plugin_clipboard_manager::ClipboardExt;

    attachments::check_window(&window)?;
    if text.len() > 4 * 1024 * 1024 {
        return Err("clipboard_content_too_large");
    }
    window.clipboard().write_text(text).map_err(|_| "clipboard_unavailable")
}

#[tauri::command]
fn paste_composer_text(window: tauri::WebviewWindow) -> Result<String, &'static str> {
    use tauri_plugin_clipboard_manager::ClipboardExt;

    attachments::check_window(&window)?;
    let text = window.clipboard().read_text().map_err(|_| "clipboard_unavailable")?;
    if text.len() > 4 * 1024 * 1024 {
        return Err("clipboard_content_too_large");
    }
    Ok(text)
}

#[tauri::command]
fn open_external_link(window: tauri::WebviewWindow, address: String) -> Result<(), &'static str> {
    use tauri_plugin_opener::OpenerExt;

    attachments::check_window(&window)?;
    let 链接 = url::Url::parse(&address).map_err(|_| "invalid_review_link")?;
    if !matches!(链接.scheme(), "https" | "http") || 链接.host().is_none()
        || !链接.username().is_empty() || 链接.password().is_some()
    {
        return Err("invalid_review_link");
    }
    window.opener().open_url(链接.as_str(), None::<&str>).map_err(|_| "review_link_unavailable")
}

#[tauri::command]
async fn kody_workbench_context(
    workspace: String,
    service: tauri::State<'_, Kody服务>,
) -> Result<Value, &'static str> {
    let 工作树 = personal_workspace::核验工作目录(&PathBuf::from(workspace))
        .map_err(|_| "invalid_target")?;
    let 上下文 = Kody运行上下文 {
        工作树,
        配置指纹: String::new(),
        范围指纹: String::new(),
        调用者: Kody调用者::宿主,
        截止时间: std::time::Instant::now() + Duration::from_secs(120),
        审查写入启动截止时间: None,
    };
    service.工作台定位(&上下文).await.map_err(|_| "review_unavailable")
}

#[tauri::command]
async fn read_kody(
    workspace: String,
    repository: String,
    pr: u64,
    kind: String,
    next: Option<String>,
    service: tauri::State<'_, Kody服务>,
) -> Result<Value, &'static str> {
    let directory = personal_workspace::核验工作目录(&PathBuf::from(&workspace))
        .map_err(|_| "invalid_target")?;
    let repositories = service.工作树GitHub仓库(&directory).await.map_err(|_| "repository_unavailable")?;
    if pr == 0 || !repositories.iter().any(|(_, name)| name == &repository) {
        return Err("invalid_target");
    }
    read_scoped_kody(directory, Some(&repository), Some(pr), kind, next, &service).await
}

#[cfg(test)]
async fn read_kody_inner(
    workspace: String,
    pr: Option<u64>,
    kind: String,
    next: Option<String>,
    service: &Kody服务,
) -> Result<Value, &'static str> {
    read_scoped_kody(PathBuf::from(workspace), None, pr, kind, next, service).await
}

async fn read_scoped_kody(
    根目录: PathBuf, repository: Option<&str>, pr: Option<u64>, kind: String,
    next: Option<String>, service: &Kody服务,
) -> Result<Value, &'static str> {
    if !根目录.is_absolute() || !根目录.is_dir() || pr == Some(0) { return Err("invalid_target"); }
    let repo_argument = repository.map(|name| format!(" --repo {name}")).unwrap_or_default();
    let pr_argument = pr.map(|n| format!(" --pr {n}")).unwrap_or_default();
    let 输入 = match (kind.as_str(), next) {
        ("status", None) => format!("/kody status{repo_argument}{pr_argument}"),
        ("findings", None) => format!("/kody findings{repo_argument}{pr_argument}"),
        ("findings", Some(续页)) if matches!(
            解析斜杠命令(&续页),
            Ok(命令::Kody(Kody命令::意见 { 目标, 筛选 })) if 筛选.快照.is_some()
                && repository.is_none_or(|name| {
                    目标.仓库.as_ref().is_some_and(|repo| repo.全名() == name)
                })
                && pr.is_none_or(|number| 目标.拉取请求 == Some(number))
        ) => 续页,
        _ => return Err("invalid_request"),
    };
    let 上下文 = Kody运行上下文 {
        工作树: 根目录,
        配置指纹: String::new(),
        范围指纹: String::new(),
        调用者: Kody调用者::宿主,
        截止时间: std::time::Instant::now() + Duration::from_secs(120),
        审查写入启动截止时间: None,
    };
    let mut 结果 = service.执行(&输入, &上下文).await.map_err(|_| "review_unavailable")?;
    if kind == "findings" {
        twinny_core::Kody服务::投影工作台意见(&mut 结果);
    }
    Ok(结果)
}

#[derive(serde::Serialize)]
struct DesktopInfo {
    can_send: bool,
    integrated_title_bar: bool,
    workbench_menu: bool,
    platform: &'static str,
    profile: String,
    imported_projects: Vec<PathBuf>,
}

#[tauri::command]
async fn desktop_info(chrome: tauri::State<'_, window_chrome::WindowChrome>, domain: tauri::State<'_, 运行域>) -> Result<DesktopInfo, &'static str> {
    let 配置域目录 = domain.配置域目录.clone();
    let 导入项目 = tokio::task::spawn_blocking(move || {
        twinny_core::codex::会话导入::读取导入项目(&配置域目录).ok().flatten().unwrap_or_default()
    }).await.unwrap_or_default();
    Ok(DesktopInfo {
        can_send: true,
        integrated_title_bar: chrome.enabled(),
        workbench_menu: native_menu::uses_workbench_menu(&chrome),
        platform: std::env::consts::OS,
        profile: domain.当前配置域.clone(),
        imported_projects: 导入项目,
    })
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
enum 数据位置 {
    Data,
    Sessions,
    Previous,
}

fn 解析数据位置(运行域: &运行域, 位置: 数据位置) -> Option<PathBuf> {
    match 位置 {
        数据位置::Data => Some(运行域.数据目录.clone()),
        数据位置::Sessions => Some(运行域.引擎配置目录.join("sessions")),
        数据位置::Previous => 运行域.迁移候选.clone(),
    }
}

#[tauri::command]
fn data_locations(window: tauri::WebviewWindow, domain: tauri::State<'_, 运行域>) -> Result<Value, &'static str> {
    attachments::check_window(&window)?;
    Ok(json!({
        "data": appearance::项目根目录显示路径(domain.数据目录.clone()),
        "sessions": appearance::项目根目录显示路径(domain.引擎配置目录.join("sessions")),
        "previous": domain.迁移候选.clone().map(appearance::项目根目录显示路径),
    }))
}

#[tauri::command]
async fn open_data_location(window: tauri::WebviewWindow, domain: tauri::State<'_, 运行域>, kind: 数据位置) -> Result<(), &'static str> {
    use tauri_plugin_opener::OpenerExt;
    attachments::check_window(&window)?;
    let 路径 = 解析数据位置(&domain, kind).ok_or("directory_unavailable")?;
    tokio::task::spawn_blocking(move || {
        let 路径 = appearance::项目根目录显示路径(路径);
        let 路径 = 路径.to_str().ok_or("directory_invalid")?;
        window.opener().open_path(路径, None::<&str>).map_err(|_| "directory_unavailable")
    }).await.map_err(|_| "directory_unavailable")?
}

#[tauri::command]
async fn open_project_location(
    window: tauri::WebviewWindow, domain: tauri::State<'_, 运行域>, directory: PathBuf, terminal: bool,
) -> Result<(), &'static str> {
    use tauri_plugin_opener::OpenerExt;
    attachments::check_window(&window)?;
    let 路径 = chat_scope_directory(ChatScope::Project { directory }, &domain).await?;
    let 路径 = appearance::项目根目录显示路径(路径);
    if terminal {
        let 命令 = tokio::task::spawn_blocking(move || 项目终端命令(&路径))
            .await.map_err(|_| "terminal_unavailable")??;
        return tokio::process::Command::from(命令).spawn()
            .map(|_| ()).map_err(|_| "terminal_unavailable");
    }
    tokio::task::spawn_blocking(move || {
        let 路径 = 路径.to_str().ok_or("directory_invalid")?;
        window.opener().open_path(路径, None::<&str>).map_err(|_| "directory_unavailable")
    }).await.map_err(|_| "directory_unavailable")?
}

fn 项目终端命令(路径: &std::path::Path) -> Result<std::process::Command, &'static str> {
    use std::process::Command;
    #[cfg(windows)]
    let mut 命令 = {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NEW_CONSOLE;
        let 系统 = std::env::var_os("SystemRoot").map(PathBuf::from)
            .filter(|路径| 路径.is_absolute()).ok_or("terminal_unavailable")?;
        let mut 命令 = Command::new(系统.join("System32/WindowsPowerShell/v1.0/powershell.exe"));
        命令.creation_flags(CREATE_NEW_CONSOLE).arg("-NoLogo");
        命令
    };
    #[cfg(target_os = "linux")]
    let mut 命令 =
        if std::path::Path::new("/usr/bin/konsole").is_file() {
            let mut 终端 = Command::new("/usr/bin/konsole");
            终端.arg("--workdir").arg(路径);
            终端
        } else if std::path::Path::new("/usr/bin/gnome-terminal").is_file() {
            let mut 终端 = Command::new("/usr/bin/gnome-terminal");
            终端.arg("--working-directory").arg(路径);
            终端
        } else {
            Command::new("/usr/bin/x-terminal-emulator")
        };
    #[cfg(target_os = "macos")]
    let mut 命令 = {
        let mut 命令 = Command::new("/usr/bin/open");
        命令.args(["-a", "Terminal", "--"]).arg(路径);
        命令
    };
    命令.current_dir(路径);
    Ok(命令)
}

#[tauri::command]
fn request_quit(window: tauri::WebviewWindow) -> Result<(), &'static str> {
    attachments::check_window(&window)?;
    desktop_lifecycle::请求退出(window.app_handle());
    Ok(())
}

#[tauri::command]
fn respond_to_quit(window: tauri::WebviewWindow, accepted: bool) -> Result<(), &'static str> {
    attachments::check_window(&window)?;
    desktop_lifecycle::提交退出确认(window.app_handle(), accepted)
}

#[tauri::command]
fn configure_native_menu(app: tauri::AppHandle, locale: String) -> Result<(), &'static str> {
    let locale = if locale == "zh-CN" { "zh-CN" } else { "en-US" };
    native_menu::install(&app, locale).map_err(|_| "native_menu_unavailable")
}

#[cfg(test)]
fn parse_goal(value: Value, id: &str) -> Result<Option<GoalSnapshot>, &'static str> {
    GoalSnapshot::from_response(&value, id).map_err(|_| "invalid_response")
}

#[tauri::command]
async fn read_goal(id: String, domain: tauri::State<'_, 运行域>) -> Result<Option<GoalSnapshot>, &'static str> {
    read_goal_in(&id, &domain.引擎程序()?, &domain.引擎配置目录).await
}

async fn read_goal_in(id: &str, program: &std::path::Path, home: &std::path::Path) -> Result<Option<GoalSnapshot>, &'static str> {
    if id.trim().is_empty() || id.len() > 256 { return Err("invalid_session"); }
    let mut process = AppServerProcess::spawn(program, home, Some(home))
        .await.map_err(|_| "engine_unavailable")?;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        process.initialize(1, json!({"clientInfo":{"name":"twinny-desktop","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}})).await.map_err(|_| "connection_failed")?;
        goal_management::read(&mut process, 2, id).await.map_err(|_| "goal_unavailable")
    }).await.unwrap_or(Err("timeout"));
    if process.terminate_and_wait().await.is_err() { return Err("cleanup_failed"); }
    result
}

fn goal_error(error: GoalError) -> &'static str {
    match error {
        GoalError::Stale => "goal_changed",
        GoalError::InvalidObjective => "goal_invalid",
        GoalError::ReadTimedOut => "goal_read_timed_out",
        GoalError::WriterUnavailable => "goal_writer_unavailable",
        GoalError::WriteDisconnected => "goal_connection_lost",
        GoalError::InvalidResponse | GoalError::Unconfirmed | GoalError::Request(_) => "goal_unconfirmed",
    }
}

#[tauri::command]
async fn manage_goal(
    id: String, change: GoalChange, window: tauri::WebviewWindow, app: tauri::AppHandle,
    registry: tauri::State<'_, TurnRegistry>, running: tauri::State<'_, 活动聊天>,
) -> Result<Option<GoalSnapshot>, &'static str> {
    attachments::check_window(&window)?;
    if id.trim().is_empty() || id.len() > 256 { return Err("invalid_session"); }
    let lifecycle = app.state::<desktop_lifecycle::生命周期>();
    let _command = lifecycle.接收命令()?;
    let _lease = registry.begin(&id)?;
    let mut 线程 = running.0.lock().await.remove(&id).ok_or("goal_writer_unavailable")?;
    let 编号 = 线程.请求编号;
    线程.请求编号 = 编号.checked_add(4).ok_or("goal_connection_lost")?;
    let 结果 = goal_management::change(&mut 线程.进程, 编号, &id, &change).await;
    let 连接无效 = match &结果 {
        Err(GoalError::ReadTimedOut | GoalError::WriteDisconnected | GoalError::WriterUnavailable) => true,
        Err(GoalError::Request(error)) => !matches!(error, twinny_core::codex::app_server::AppServerError::Remote { .. }),
        _ => false,
    };
    if 连接无效 {
        线程.进程.terminate_and_wait().await.map_err(|_| "goal_connection_lost")?;
        return match 结果 {
            Err(GoalError::ReadTimedOut) => Err("goal_read_timed_out"),
            Err(GoalError::WriterUnavailable) => Err("goal_writer_unavailable"),
            _ => Err("goal_connection_lost"),
        };
    }
    running.0.lock().await.insert(id, 线程);
    结果.map_err(goal_error)
}

#[derive(serde::Serialize)]
struct SessionHistory {
    id: String,
    status: Option<String>,
    recovered_turn_status: Option<String>,
    #[serde(skip)]
    recovered_user_text: Option<String>,
    recovered_draft_matches: bool,
    can_send: bool,
    preserve_draft: bool,
    model_settings: Option<ModelChoice>,
    model_selection_applied: Option<bool>,
    permission: Option<个人助理权限>,
    executable_plan: Option<计划执行目标>,
    planning: bool,
    entries: Vec<HistoryEntry>,
    subagent_events: Vec<subagents::SubagentEvent>,
}

#[derive(serde::Serialize)]
struct HistoryEntry {
    kind: String,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    problem: Option<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<attachments::AttachedText>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plan_target: Option<计划执行目标>,
    #[serde(skip_serializing_if = "Option::is_none")]
    activity: Option<会话活动::活动展示>,
}

struct TurnRegistry {
    indexes: Mutex<Vec<未确认轮次索引>>,
    journals: Vec<PathBuf>,
}

impl TurnRegistry {
    fn journal_lock(&self) -> Result<Vec<会话轮次锁>, &'static str> {
        self.journals.iter().map(|日志| {
            获取轮次日志锁(日志, true).map_err(|_| "turn_guard_unavailable")
        }).collect()
    }

    fn read_unknown(&self) -> Result<HashMap<String, Option<String>>, &'static str> {
        let _lock = self.journal_lock()?;
        let mut combined = HashMap::new();
        let mut indexes = self.indexes.lock().map_err(|_| "turn_guard_unavailable")?;
        for (journal, index) in self.journals.iter().zip(indexes.iter_mut()) {
            for (id, turn) in index.读取(journal).map_err(|_| "turn_guard_unavailable")? {
                combined.entry(id.clone()).and_modify(|existing| { if *existing != *turn { *existing = None; } }).or_insert_with(|| turn.clone());
            }
        }
        Ok(combined)
    }

    fn result_unknown(&self, id: &str) -> Result<bool, &'static str> {
        if self.read_unknown()?.contains_key(id) { return Ok(true); }
        for domain in self.journals.iter().filter_map(|path| path.parent()) {
            if twinny_core::codex::goal_unknown_store::is_blocked(domain, id)
                .map_err(|_| "turn_guard_unavailable")?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn thread_lock(&self, id: &str) -> Result<Vec<会话轮次锁>, &'static str> {
        self.journals.iter().map(|日志| {
            获取会话轮次锁(日志, id).map_err(|错误| match 错误 {
                std::fs::TryLockError::WouldBlock => "turn_busy",
                std::fs::TryLockError::Error(_) => "turn_guard_unavailable",
            })
        }).collect()
    }

    #[cfg(test)]
    fn load(journal: PathBuf) -> Result<Self, &'static str> {
        Self::load_many(vec![journal])
    }

    fn load_many(mut journals: Vec<PathBuf>) -> Result<Self, &'static str> {
        journals.sort(); journals.dedup();
        let indexes = Mutex::new(journals.iter().map(|_| 未确认轮次索引::default()).collect());
        let registry = Self { indexes, journals };
        registry.read_unknown()?;
        Ok(registry)
    }

    fn append(&self, id: &str, unknown: bool, turn: Option<&str>) -> Result<(), &'static str> {
        let _lock = self.journal_lock()?;
        for journal in &self.journals {
            let mut file = std::fs::OpenOptions::new().create(true).append(true).open(journal).map_err(|_| "turn_guard_unavailable")?;
            writeln!(file, "{}", serde_json::to_string(&(id, unknown, turn)).map_err(|_| "turn_guard_unavailable")?).map_err(|_| "turn_guard_unavailable")?;
            file.sync_all().map_err(|_| "turn_guard_unavailable")?;
        }
        Ok(())
    }

    fn clear_unknown(&self, id: &str, turn: Option<&str>) -> Result<(), &'static str> {
        // Each journal must contain an unknown record before any one is cleared.
        // A crash partway through the clear then leaves another journal blocking.
        self.append(id, true, turn)?;
        self.append(id, false, None)
    }

    fn begin(&self, id: &str) -> Result<TurnLease<'_>, &'static str> {
        let file = self.thread_lock(id)?;
        if self.result_unknown(id)? { return Err("result_unknown"); }
        Ok(TurnLease { registry: self, id: id.to_owned(), _file: file })
    }
}

#[derive(serde::Serialize)]
struct 会话轮次快照 {
    state: &'static str,
    revision: Vec<Option<String>>,
}

impl TurnRegistry {
    fn 核验就绪版本(&self, 会话: &str) -> Result<Vec<Option<String>>, &'static str> {
        if 会话.trim().is_empty() || 会话.len() > 256 {
            return Err("invalid_session");
        }
        let 锁 = self.thread_lock(会话)?;
        if self.result_unknown(会话)? {
            return Err("result_unknown");
        }
        锁.iter().map(会话轮次锁::历史版本).collect::<std::io::Result<Vec<_>>>()
            .map_err(|_| "turn_guard_unavailable")
    }
}

async fn 取得会话历史版本(app: tauri::AppHandle, 会话: String) -> Result<Vec<Option<String>>, &'static str> {
    tokio::task::spawn_blocking(move || app.state::<TurnRegistry>().核验就绪版本(&会话))
        .await.map_err(|_| "turn_guard_unavailable")?
}

#[tauri::command]
async fn turn_state(id: String, app: tauri::AppHandle) -> Result<会话轮次快照, &'static str> {
    match 取得会话历史版本(app, id).await {
        Ok(版本) => Ok(会话轮次快照 { state: "ready", revision: 版本 }),
        Err("turn_busy") => Ok(会话轮次快照 { state: "busy", revision: Vec::new() }),
        Err("result_unknown") => Ok(会话轮次快照 { state: "unknown", revision: Vec::new() }),
        Err(错误) => Err(错误),
    }
}

struct TurnLease<'a> { registry: &'a TurnRegistry, id: String, _file: Vec<会话轮次锁> }

impl TurnLease<'_> {
    fn mark_unknown(&self) -> Result<(), &'static str> {
        self.registry.append(&self.id, true, None)
    }

    fn record_turn(&self, turn: &str) -> Result<(), &'static str> {
        self.registry.append(&self.id, true, Some(turn))
    }

    fn complete(&self) -> Result<(), &'static str> {
        for 锁 in &self._file {
            if let Err(错误) = 锁.更新历史版本() {
                eprintln!("Twinny 会话历史版本更新失败：{:?}", 错误.kind());
            }
        }
        self.registry.clear_unknown(&self.id, None)
    }
}

fn 用户消息文本(item: &Value) -> Option<String> {
    let content = item.get("content")?.as_array()?;
    Some(content.iter().filter_map(|part| part.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n"))
}

fn parse_history(value: Value, expected_id: &str) -> Result<SessionHistory, &'static str> {
    let thread = value.pointer("/result/thread").ok_or("invalid_response")?;
    let id = thread.get("id").and_then(Value::as_str).ok_or("invalid_response")?;
    if id != expected_id { return Err("invalid_response"); }
    let turns = thread.get("turns").and_then(Value::as_array).ok_or("invalid_response")?;
    let mut entries = Vec::new();
    let mut 活动预算 = 512 * 1024;
    // Allocate previews newest first so old output cannot hide the latest work.
    let mut 活动预览: Vec<_> = turns.iter().rev()
        .filter_map(|轮次| 轮次["items"].as_array())
        .flat_map(|条目| 条目.iter().rev())
        .map(|条目| 会话活动::活动展示::从条目(条目, &mut 活动预算, None))
        .collect();
    let mut subagent_events = Vec::new();
    let 最近成功 = turns.iter().rposition(twinny_core::codex::重试状态::已完成模型响应);
    for (位置, turn) in turns.iter().enumerate() {
        if let Some(items) = turn.get("items").and_then(Value::as_array) {
            for item in items {
                subagent_events.extend(subagents::events(item, id));
                if let Some(activity) = 活动预览.pop().flatten() {
                    entries.push(HistoryEntry { kind: "activity".into(), text: String::new(), problem: None,
                        attachments: Vec::new(), plan_target: None, activity: Some(activity) });
                    continue;
                }
                let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
                let text = match kind {
                    "userMessage" => 用户消息文本(item),
                    "agentMessage" | "plan" => item.get("text").and_then(Value::as_str).map(str::to_owned),
                    _ => None,
                };
                if let Some(text) = text.filter(|text| !text.is_empty()) {
                    let (prompt, attachments) = if kind == "userMessage" {
                        attachments::split_attached_text(&text)
                    } else {
                        (text.as_str(), Vec::new())
                    };
                    let plan_target = if kind == "plan" {
                        turn["id"].as_str().zip(item["id"].as_str()).map(|(turn_id, item_id)| 计划执行目标 {
                            thread_id: id.to_owned(),
                            turn_id: turn_id.to_owned(),
                            item_id: item_id.to_owned(),
                        })
                    } else { None };
                    entries.push(HistoryEntry { kind: kind.into(), text: prompt.to_owned(), problem: None, attachments, plan_target, activity: None });
                }
            }
        }
        if turn.get("error").is_some_and(Value::is_object) {
            let problem = twinny_core::codex::重试状态::会话供应商故障(turn, 最近成功.is_some_and(|之后| 之后 > 位置));
            entries.push(HistoryEntry { kind: "error".into(), text: String::new(), problem: Some(problem), attachments: Vec::new(), plan_target: None, activity: None });
        }
    }
    Ok(SessionHistory {
        id: id.into(), status: thread.pointer("/status/type").and_then(Value::as_str).map(str::to_owned),
        recovered_turn_status: None, recovered_user_text: None, recovered_draft_matches: false,
        can_send: false, preserve_draft: false, model_settings: model_settings(thread), model_selection_applied: None, permission: None,
        executable_plan: plan_interaction::最新可执行计划(thread, expected_id), planning: false, entries, subagent_events,
    })
}

fn retain_unexecuted_draft(thread: Option<&Value>, turn_id: &str) -> bool {
    let Some(turn) = thread.and_then(|thread| thread.get("turns"))
        .and_then(Value::as_array).and_then(|turns| turns.last()) else { return false; };
    if turn["id"].as_str() != Some(turn_id) || turn["status"] != "failed" {
        return false;
    }
    twinny_core::codex::重试状态::会话供应商故障(turn, false)["preserveDraft"].as_bool() == Some(true)
}

fn model_settings(value: &Value) -> Option<ModelChoice> {
    let provider = value["modelProvider"].as_str().filter(|name| !name.is_empty())?;
    let model = value["model"].as_str().filter(|name| !name.is_empty())?;
    Some(ModelChoice { provider: Some(provider.to_owned()), model: model.to_owned(),
        effort: value["reasoningEffort"].as_str().map(str::to_owned) })
}

#[tauri::command]
async fn resume_session(id: String, read_only: Option<bool>, 窗口: tauri::WebviewWindow, registry: tauri::State<'_, TurnRegistry>, 运行时: tauri::State<'_, 活动聊天>, domain: tauri::State<'_, 运行域>) -> Result<SessionHistory, &'static str> {
    attachments::check_window(&窗口)?;
    let 引擎 = domain.引擎程序()?;
    let 运行域 = Some((引擎.as_path(), domain.引擎配置目录.as_path()));
    if read_only == Some(true) {
        // 查询不会接管执行租约。即使其他进程仍持有租约，也可以查看已持久化的消息。
        return resume_session_inner(id, 运行域).await;
    }
    let mut 历史 = resume_session_checked(id, &registry, 运行域).await?;
    if let Some(thread) = 运行时.0.lock().await.get(&历史.id) {
        历史.can_send = true;
        历史.permission = thread.已核实权限;
    }
    Ok(历史)
}

#[tauri::command]
async fn refresh_session_history(
    id: String,
    revision: Vec<Option<String>>,
    应用: tauri::AppHandle,
    domain: tauri::State<'_, 运行域>,
    运行时: tauri::State<'_, 活动聊天>,
) -> Result<SessionHistory, &'static str> {
    // 读历史期间允许发送或接收任务，完成后再核对快照是否仍有效。
    if 取得会话历史版本(应用.clone(), id.clone()).await? != revision {
        return Err("history_changed");
    }
    let mut 历史 = resume_session_inner(id.clone(), Some((&domain.引擎程序()?, &domain.引擎配置目录))).await?;
    if 取得会话历史版本(应用, id).await? != revision {
        return Err("history_changed");
    }
    if let Some(线程) = 运行时.0.lock().await.get(&历史.id) {
        历史.can_send = true;
        历史.permission = 线程.已核实权限;
    }
    Ok(历史)
}

async fn resume_session_checked(id: String, registry: &TurnRegistry, domain: Option<(&std::path::Path, &std::path::Path)>) -> Result<SessionHistory, &'static str> {
    if id.trim().is_empty() || id.len() > 256 { return Err("invalid_session"); }
    let _lock = registry.thread_lock(&id)?;
    if registry.result_unknown(&id)? { return Err("result_unknown"); }
    resume_session_inner(id, domain).await
}

async fn resume_session_inner(id: String, domain: Option<(&std::path::Path, &std::path::Path)>) -> Result<SessionHistory, &'static str> {
    if id.trim().is_empty() || id.len() > 256 { return Err("invalid_session"); }
    let (program, cwd, home) = match domain {
        Some((program, home)) => (program, home.to_path_buf(), Some(home)),
        #[cfg(test)]
        None => (测试运行程序(), std::env::current_dir().map_err(|_| "working_directory_unavailable")?, None),
        #[cfg(not(test))]
        None => return Err("domain_unavailable"),
    };
    let mut process = AppServerProcess::spawn(program, cwd, home)
        .await.map_err(|_| "engine_unavailable")?;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        process.initialize(1, json!({"clientInfo":{"name":"twinny-desktop","version":env!("CARGO_PKG_VERSION")},"capabilities":null})).await.map_err(|_| "connection_failed")?;
        let response = process.request(2, "thread/read", json!({"threadId": id, "includeTurns": true})).await.map_err(|_| "read_failed")?;
        parse_history(response, &id)
    }).await.unwrap_or(Err("timeout"));
    if process.terminate_and_wait().await.is_err() { return Err("cleanup_failed"); }
    result
}

fn recovery_history(value: Value, thread_id: &str, turn_id: &str) -> Result<SessionHistory, &'static str> {
    let thread = value.pointer("/result/thread").ok_or("result_unknown")?;
    if thread.get("id").and_then(Value::as_str) != Some(thread_id)
        || !matches!(thread.pointer("/status/type").and_then(Value::as_str), Some("idle" | "notLoaded")) {
        return Err("result_unknown");
    }
    let turns = thread.get("turns").and_then(Value::as_array).ok_or("result_unknown")?;
    let mut matching = turns.iter().filter(|turn| turn.get("id").and_then(Value::as_str) == Some(turn_id));
    let turn = matching.next().ok_or("result_unknown")?;
    let status = turn.get("status").and_then(Value::as_str).ok_or("result_unknown")?;
    // Codex can project an unfinished historical turn as interrupted, or a
    // non-retryable error as failed, before a terminal event is persisted.
    if matching.next().is_some()
        || !matches!(status, "completed" | "failed" | "interrupted")
        || !turn.get("completedAt").and_then(Value::as_i64).is_some_and(|时间| 时间 > 0) {
        return Err("result_unknown");
    }
    let status = status.to_owned();
    let 已核验消息 = turn.get("items").and_then(Value::as_array).and_then(|items| {
        let mut 用户消息 = items.iter().filter(|item| item.get("type").and_then(Value::as_str) == Some("userMessage"));
        let 首条 = 用户消息.next()?;
        if 用户消息.next().is_some() {
            return None;
        }
        用户消息文本(首条)
    });
    let mut history = parse_history(value, thread_id).map_err(|_| "result_unknown")?;
    history.recovered_turn_status = Some(status);
    history.recovered_user_text = 已核验消息;
    Ok(history)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TurnDraft {
    text: String,
    attachment_ids: Vec<u32>,
    model: Option<ModelChoice>,
    #[serde(default)]
    plan: bool,
    execute_plan: Option<计划执行目标>,
}

#[tauri::command]
async fn recover_turn(
    id: String, draft: Option<TurnDraft>, registry: tauri::State<'_, TurnRegistry>,
    attachments: tauri::State<'_, attachments::DraftAttachments>, window: tauri::WebviewWindow,
    domain: tauri::State<'_, 运行域>,
) -> Result<SessionHistory, &'static str> {
    attachments::check_window(&window)?;
    let expected = draft.and_then(|draft| attachments.prepare(&draft.text, &draft.attachment_ids).ok());
    let mut history = recover_turn_inner(id, &registry, Some((&domain.引擎程序()?, &domain.引擎配置目录))).await?;
    history.recovered_draft_matches = expected.is_some() && history.recovered_user_text == expected;
    Ok(history)
}

async fn recover_turn_inner(id: String, registry: &TurnRegistry, domain: Option<(&std::path::Path, &std::path::Path)>) -> Result<SessionHistory, &'static str> {
    if id.trim().is_empty() || id.len() > 256 { return Err("invalid_session"); }
    let _lock = registry.thread_lock(&id)?;
    let turn = registry.read_unknown()?.get(&id).cloned().flatten().ok_or("result_unknown")?;
    let (program, cwd, home) = match domain {
        Some((program, home)) => (program, home.to_path_buf(), Some(home)),
        #[cfg(test)]
        None => (测试运行程序(), std::env::current_dir().map_err(|_| "working_directory_unavailable")?, None),
        #[cfg(not(test))]
        None => return Err("domain_unavailable"),
    };
    let mut process = AppServerProcess::spawn(program, cwd, home)
        .await.map_err(|_| "engine_unavailable")?;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        process.initialize(1, json!({"clientInfo":{"name":"twinny-desktop","version":env!("CARGO_PKG_VERSION")},"capabilities":null})).await.map_err(|_| "result_unknown")?;
        let response = process.request(2, "thread/read", json!({"threadId": id, "includeTurns": true})).await.map_err(|_| "result_unknown")?;
        recovery_history(response, &id, &turn)
    }).await.unwrap_or(Err("result_unknown"));
    if process.terminate_and_wait().await.is_err() { return Err("cleanup_failed"); }
    let history = result?;
    registry.clear_unknown(&id, Some(&turn))?;
    Ok(history)
}

fn completed_turn(event: &Value, thread_id: &str, turn_id: &str) -> bool {
    event.get("method").and_then(Value::as_str) == Some("turn/completed")
        && event.pointer("/params/threadId").and_then(Value::as_str) == Some(thread_id)
        && event.pointer("/params/turn/id").and_then(Value::as_str) == Some(turn_id)
}

#[derive(Clone, serde::Serialize)]
struct LiveEvent {
    thread_id: String,
    turn_id: String,
    kind: &'static str,
    item_id: Option<String>,
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    approval: Option<审批展示>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plan: Option<PlanProgress>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    subagents: Vec<subagents::SubagentEvent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    activity: Option<会话活动::活动展示>,
}

fn live_notification(event: &Value, thread_id: &str, turn_id: &str) -> Option<LiveEvent> {
    if event.pointer("/params/threadId").and_then(Value::as_str) != Some(thread_id) { return None; }
    let method = event.get("method").and_then(Value::as_str)?;
    if let Some(plan) = plan_interaction::匹配计划进度(event, thread_id, turn_id) {
        return Some(LiveEvent { thread_id: thread_id.into(), turn_id: turn_id.into(), kind: "plan_progress", item_id: None, text: None, approval: None, plan: Some(plan), subagents: Vec::new(), activity: None });
    }
    let 同一轮次 = event.pointer("/params/turnId").and_then(Value::as_str) == Some(turn_id);
    if matches!(method, "item/started" | "item/completed") && 同一轮次 {
        let 条目 = event.pointer("/params/item")?;
        let subagents = subagents::events(条目, thread_id);
        if !subagents.is_empty() {
            return Some(LiveEvent { thread_id: thread_id.into(), turn_id: turn_id.into(),
                kind: "subagents", item_id: None, text: None, approval: None, plan: None, subagents, activity: None });
        }
        let mut 余量 = 48 * 1024;
        if let Some(activity) = 会话活动::活动展示::从条目(条目, &mut 余量, Some(method == "item/completed")) {
            let 编号 = 条目["id"].as_str().filter(|编号| !编号.is_empty() && 编号.len() <= 1024)?;
            return Some(LiveEvent { thread_id: thread_id.into(), turn_id: turn_id.into(),
                kind: "activity", item_id: Some(编号.into()), text: None, approval: None, plan: None,
                subagents: Vec::new(), activity: Some(activity) });
        }
    }
    if method == "turn/diff/updated" && 同一轮次 {
        let 差异 = event.pointer("/params/diff")?.as_str()?;
        return Some(LiveEvent { thread_id: thread_id.into(), turn_id: turn_id.into(),
            kind: "activity", item_id: None, text: None, approval: None, plan: None,
            subagents: Vec::new(), activity: Some(会话活动::活动展示::轮次差异(差异)) });
    }
    let (kind, item_id, text) = match method {
        "item/agentMessage/delta" if 同一轮次 =>
            ("delta", Some(event.pointer("/params/itemId")?.as_str()?.to_owned()), Some(event.pointer("/params/delta")?.as_str()?.to_owned())),
        "item/commandExecution/outputDelta" if 同一轮次 => {
            let 编号 = event.pointer("/params/itemId")?.as_str().filter(|编号| !编号.is_empty() && 编号.len() <= 1024)?;
            ("command_output", Some(编号.into()), Some(event.pointer("/params/delta")?.as_str()?.to_owned()))
        }
        "error" if event.pointer("/params/turnId").and_then(Value::as_str) == Some(turn_id)
            && event.pointer("/params/willRetry").and_then(Value::as_bool) == Some(true) => ("retry_wait", None, None),
        "turn/completed" if completed_turn(event, thread_id, turn_id) => {
            let status = event.pointer("/params/turn/status")?.as_str()?;
            if !matches!(status, "completed" | "failed" | "interrupted") { return None; }
            ("terminal", None, Some(status.to_owned()))
        },
        _ => return None,
    };
    Some(LiveEvent { thread_id: thread_id.into(), turn_id: turn_id.into(), kind, item_id, text, approval: None, plan: None, subagents: Vec::new(), activity: None })
}

fn is_approval(value: &Value) -> bool {
    matches!(value.get("method").and_then(Value::as_str), Some("item/commandExecution/requestApproval" | "item/fileChange/requestApproval" | "execCommandApproval" | "applyPatchApproval"))
}

struct 待中断轮次 {
    轮次: String,
    发送: tokio::sync::oneshot::Sender<()>,
}

#[derive(Default)]
struct 轮次中断(Mutex<HashMap<String, 待中断轮次>>);

struct 中断登记<'a> {
    中断: &'a 轮次中断,
    聊天: &'a str,
}

impl Drop for 中断登记<'_> {
    fn drop(&mut self) {
        if let Ok(mut 活动) = self.中断.0.lock() {
            活动.remove(self.聊天);
        }
    }
}

impl 轮次中断 {
    fn 登记<'a>(
        &'a self, 聊天: &'a str, 轮次: &str,
    ) -> Result<(中断登记<'a>, tokio::sync::oneshot::Receiver<()>), &'static str> {
        let mut 活动 = self.0.lock().map_err(|_| "result_unknown")?;
        let (发送, 接收) = tokio::sync::oneshot::channel();
        match 活动.entry(聊天.to_owned()) {
            std::collections::hash_map::Entry::Vacant(空位) => {
                空位.insert(待中断轮次 { 轮次: 轮次.to_owned(), 发送 });
                Ok((中断登记 { 中断: self, 聊天 }, 接收))
            }
            std::collections::hash_map::Entry::Occupied(_) => Err("result_unknown"),
        }
    }

    fn 请求(&self, 聊天: &str, 轮次: &str) -> Result<(), &'static str> {
        let mut 活动 = self.0.lock().map_err(|_| "interrupt_unavailable")?;
        if !活动.get(聊天).is_some_and(|登记| 登记.轮次 == 轮次) {
            return Err("interrupt_unavailable");
        }
        活动.remove(聊天).ok_or("interrupt_unavailable")?.发送.send(())
            .map_err(|_| "interrupt_unavailable")
    }
}

#[tauri::command]
fn interrupt_turn(id: String, turn_id: String, 中断: tauri::State<'_, 轮次中断>) -> Result<(), &'static str> {
    中断.请求(&id, &turn_id)
}

struct 活动线程 {
    进程: AppServerProcess,
    请求编号: u64,
    助理权限: Option<个人助理权限>,
    已核实权限: Option<个人助理权限>,
    权限待核实: bool,
    工作目录: PathBuf,
    配置域: Option<PathBuf>,
    程序: PathBuf,
    模型: Option<ModelChoice>,
    计划模式: bool,
}

impl 活动线程 {
    async fn 发送(
        &mut self, 租约: &TurnLease<'_>, 聊天: &str, 文本: &str, 中断: &轮次中断, 审批: &桌面审批,
        草稿: &TurnDraft, 回调: &(impl Fn(LiveEvent) + Sync),
    ) -> Result<SessionHistory, &'static str> {
        let 编号 = self.请求编号;
        self.请求编号 = 编号.checked_add(5).ok_or("turn_guard_unavailable")?;
        let 状态 = tokio::time::timeout(Duration::from_secs(30), self.进程.request(
            编号, "thread/read", json!({"threadId": 聊天, "includeTurns": 草稿.execute_plan.is_some()}),
        )).await.map_err(|_| "resume_guard_unavailable")?
            .map_err(|_| "resume_guard_unavailable")?;
        if 状态.pointer("/result/thread/id").and_then(Value::as_str) != Some(聊天) {
            return Err("resume_guard_unavailable");
        }
        match 状态.pointer("/result/thread/status/type").and_then(Value::as_str) {
            Some("idle") => {}
            Some("active") => return Err("turn_busy"),
            _ => return Err("resume_guard_unavailable"),
        }
        let mut 参数 = turn_start_params(聊天, 文本);
        let 选定 = 草稿.model.as_ref();
        if let Some(选定) = 选定 {
            let 当前 = 状态.pointer("/result/thread").and_then(model_settings)
                .or_else(|| self.模型.clone()).ok_or("modelSelectionChanged")?;
            if 选定.provider != 当前.provider {
                return Err("modelSelectionChanged");
            }
            let 目录模型 = model_catalog::read(&self.程序, &self.工作目录, self.配置域.as_deref(), Some(&当前))
                .await.map_err(|_| "modelListUnavailable")?;
            if !目录模型.supports(选定) { return Err("modelSelectionChanged"); }
            选定.apply_to_turn(&mut 参数);
        }
        if let Some(预期) = 草稿.execute_plan.as_ref()
            && !状态.pointer("/result/thread").is_some_and(|线程| plan_interaction::计划确认仍有效(线程, 聊天, 预期))
        { return Err("plan_changed"); }
        if 草稿.plan || self.计划模式 || 草稿.execute_plan.is_some() {
            let 当前 = 状态.pointer("/result/thread").and_then(model_settings).or_else(|| self.模型.clone());
            let 模型 = 选定.or(当前.as_ref()).ok_or("plan_unavailable")?;
            if 草稿.plan {
                let 能力 = tokio::time::timeout(Duration::from_secs(10), self.进程.request(编号 + 1, "collaborationMode/list", json!({})))
                    .await.map_err(|_| "resume_guard_unavailable")?;
                match 能力 {
                    Ok(能力) if plan_interaction::支持计划(&能力) => {}
                    Ok(_) | Err(twinny_core::codex::app_server::AppServerError::Remote { .. }) => return Err("plan_unavailable"),
                    Err(_) => return Err("resume_guard_unavailable"),
                }
            }
            参数["collaborationMode"] = plan_interaction::官方协作模式(草稿.plan, &模型.model, 模型.effort.as_deref());
        }
        租约.mark_unknown()?;
        let mut 历史 = 运行已绑定轮次(
            &mut self.进程, 租约, 聊天, 参数, 编号 + 2, 中断, Some(审批), 回调,
        ).await?;
        self.计划模式 = 草稿.plan;
        历史.planning = self.计划模式;
        历史.model_selection_applied = 选定.map(|选定| 历史.model_settings.as_ref().is_some_and(|实际| {
            选定.provider == 实际.provider && 选定.matches(Some(&实际.model), 实际.effort.as_deref())
        }));
        if 历史.model_settings.is_some() {
            self.模型.clone_from(&历史.model_settings);
        } else if 选定.is_none() {
            历史.model_settings.clone_from(&self.模型);
        }
        Ok(历史)
    }
}

#[derive(Default)]
struct 活动聊天(tokio::sync::Mutex<HashMap<String, 活动线程>>);

#[derive(Default)]
struct 模型目录查询(Mutex<HashMap<u32, Option<tokio::sync::oneshot::Sender<()>>>>);

impl 模型目录查询 {
    fn 登记(&self, 编号: u32) -> Result<tokio::sync::oneshot::Receiver<()>, &'static str> {
        let mut 请求 = self.0.lock().map_err(|_| "modelListUnavailable")?;
        if 请求.len() >= 4 || 请求.contains_key(&编号) {
            return Err("modelListUnavailable");
        }
        let (发送, 接收) = tokio::sync::oneshot::channel();
        请求.insert(编号, Some(发送));
        Ok(接收)
    }

    fn 取消(&self, 编号: u32) {
        if let Ok(mut 请求) = self.0.lock()
            && let Some(发送) = 请求.get_mut(&编号).and_then(Option::take)
        {
            let _ = 发送.send(());
        }
    }
}

#[cfg(test)]
fn 测试运行程序() -> &'static std::path::Path {
    std::path::Path::new(if cfg!(windows) { "codex.exe" } else { "codex" })
}

#[tauri::command]
async fn composer_models(
    id: Option<String>, scope: Option<ChatScope>, parent: Option<PathBuf>, window: tauri::WebviewWindow,
    运行时: tauri::State<'_, 活动聊天>, appearance: tauri::State<'_, appearance::Appearance>,
    gate: tauri::State<'_, 模型目录查询>, domain: tauri::State<'_, 运行域>,
    request: u32, started: Channel<()>,
) -> Result<ModelCatalog, &'static str> {
    attachments::check_window(&window)?;
    let cancelled = gate.登记(request)?;
    let result = if started.send(()).is_ok() {
        tokio::select! {
            _ = cancelled => Err("modelListCancelled"),
            result = 读取输入区模型(id, scope, parent, &运行时, &appearance, &domain) => result,
        }
    } else {
        Err("modelListCancelled")
    };
    if let Ok(mut 请求) = gate.0.lock() { 请求.remove(&request); }
    result
}

#[tauri::command]
fn cancel_composer_models(window: tauri::WebviewWindow, gate: tauri::State<'_, 模型目录查询>, request: u32)
    -> Result<(), &'static str> {
    attachments::check_window(&window)?;
    gate.取消(request);
    Ok(())
}

async fn 读取输入区模型(
    id: Option<String>, scope: Option<ChatScope>, parent: Option<PathBuf>,
    运行时: &活动聊天, appearance: &appearance::Appearance, domain: &运行域,
) -> Result<ModelCatalog, &'static str> {
    let (path, profile, program, model) = if let Some(id) = id {
        let active = 运行时.0.lock().await;
        let thread = active.get(&id).ok_or("modelListUnavailable")?;
        let model = thread.模型.clone().ok_or("modelListUnavailable")?;
        (thread.工作目录.clone(), thread.配置域.clone(), thread.程序.clone(), Some(model))
    } else {
        let path = match scope {
            Some(ChatScope::Project { directory }) => chat_scope_directory(ChatScope::Project { directory }, domain).await?,
            Some(ChatScope::PersonalAssistant) => {
                personal_workspace::个人助理目录::独立配置域(&domain.配置域目录).工作目录
            }
            None => parent.or(appearance.project_root()?)
                .or_else(|| twinny_core::project_directory::默认项目根目录().ok())
                .unwrap_or_else(|| domain.配置域目录.clone()),
        };
        let path = tokio::task::spawn_blocking(move || {
            if !path.is_absolute() { return Err("directory_invalid"); }
            for candidate in path.ancestors() {
                match candidate.metadata() {
                    Ok(info) if info.is_dir() => return Ok(candidate.to_path_buf()),
                    Ok(_) => return Err("directory_invalid"),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(directory_error(error)),
                }
            }
            Err("modelListUnavailable")
        }).await.map_err(|_| "modelListUnavailable")??;
        (path, Some(domain.引擎配置目录.clone()), domain.引擎程序()?, None)
    };
    model_catalog::read(&program, &path, profile.as_deref(), model.as_ref())
        .await.map_err(|_| "modelListUnavailable")
}

#[tauri::command]
async fn send_turn(
    id: String, draft: TurnDraft, registry: tauri::State<'_, TurnRegistry>,
    attachments: tauri::State<'_, attachments::DraftAttachments>,
    运行时: tauri::State<'_, 活动聊天>, 中断: tauri::State<'_, 轮次中断>, 审批: tauri::State<'_, 桌面审批>, on_event: Channel<LiveEvent>,
    app: tauri::AppHandle, window: tauri::WebviewWindow,
) -> Result<SessionHistory, &'static str> {
    attachments::check_window(&window)?;
    if id.trim().is_empty() || id.len() > 256 || draft.text.trim().is_empty() || draft.text.len() > 65536 {
        return Err("invalid_input");
    }
    if draft.execute_plan.as_ref().is_some_and(|target| {
        target.thread_id != id || target.turn_id.is_empty() || target.turn_id.len() > 256
            || target.item_id.is_empty() || target.item_id.len() > 256
            || draft.plan || !draft.attachment_ids.is_empty()
    }) {
        return Err("invalid_input");
    }
    let text = attachments.prepare(&draft.text, &draft.attachment_ids)?;
    let 生命周期 = app.state::<desktop_lifecycle::生命周期>();
    let _命令名额 = 生命周期.接收命令()?;
    let 租约 = registry.begin(&id)?;
    let 工作树状态 = app.state::<source_control::工作树操作>();
    let 当前目录 = 运行时.0.lock().await.get(&id).ok_or("resume_guard_unavailable")?.工作目录.clone();
    let 工作树位置 = source_control::工作树位置::从目录(当前目录).await;
    let _工作树租约 = 工作树状态.进入(工作树位置, false)?;
    let mut 线程 = 运行时.0.lock().await.remove(&id).ok_or("resume_guard_unavailable")?;
    if 线程.权限待核实 {
        运行时.0.lock().await.insert(id, 线程);
        return Err("permission_unconfirmed");
    }
    if let Some(现行权限) = 线程.助理权限 {
        let scope = app.state::<运行域>();
        let 设置权限 = personal_workspace::个人助理目录::独立配置域(&scope.配置域目录).读取权限();
        if !matches!(设置权限, Ok(选择) if 选择 == 现行权限) {
            线程.进程.terminate_and_wait().await.map_err(|_| "cleanup_failed")?;
            return Err("assistant_permission_changed");
        }
    }

    let 发送 = |事件| { let _ = on_event.send(事件); };
    let result = {
        let 轮次 = 线程.发送(&租约, &id, &text, &中断, &审批, &draft, &发送);
        tokio::select! {
            结果 = 轮次 => 结果,
            _ = 生命周期.等待退出() => Err("result_unknown"),
        }
    };

    match result {
        Ok(mut 历史) => {
            if let Err(错误) = 租约.complete() {
                线程.进程.terminate_and_wait().await.map_err(|_| "cleanup_failed")?;
                return Err(错误);
            }
            历史.can_send = true;
            历史.permission = 线程.已核实权限;
            运行时.0.lock().await.insert(id, 线程);
            Ok(历史)
        }
        Err(错误 @ ("turn_busy" | "modelSelectionChanged" | "modelListUnavailable" | "plan_changed" | "plan_unavailable")) => {
            运行时.0.lock().await.insert(id, 线程);
            Err(错误)
        }
        Err(错误) => {
            线程.进程.terminate_and_wait().await.map_err(|_| "cleanup_failed")?;
            Err(错误)
        }
    }
}

#[cfg(test)]
async fn send_turn_inner(id: String, text: String, registry: &TurnRegistry) -> Result<SessionHistory, &'static str> {
    send_turn_stream(id, text, registry, &|_| {}).await
}

#[cfg(test)]
async fn send_turn_stream(id: String, text: String, registry: &TurnRegistry, emit: &(impl Fn(LiveEvent) + Sync)) -> Result<SessionHistory, &'static str> {
    if id.trim().is_empty() || id.len() > 256 || text.trim().is_empty() || text.len() > 65536 {
        return Err("invalid_input");
    }
    let lease = registry.begin(&id)?;
    let cwd = std::env::current_dir().map_err(|_| "working_directory_unavailable")?;
    let mut process = AppServerProcess::spawn(if cfg!(windows) { "codex.exe" } else { "codex" }, cwd, None)
        .await.map_err(|_| "engine_unavailable")?;
    let resumed = tokio::time::timeout(Duration::from_secs(30), async {
        process.initialize(1, json!({"clientInfo":{"name":"twinny-desktop","version":env!("CARGO_PKG_VERSION")},"capabilities":null})).await.map_err(|_| "connection_failed")?;
        lease.mark_unknown()?;
        process.request_with_event_handler(2, "thread/resume", json!({"threadId": id}), |event| {
            match event {
                AppServerEvent::Notification(value) if value.get("method").and_then(Value::as_str) == Some("turn/started") =>
                    Err(twinny_core::codex::app_server::AppServerError::UnansweredServerRequest),
                AppServerEvent::ServerRequest(_) => Err(twinny_core::codex::app_server::AppServerError::UnansweredServerRequest),
                _ => Ok(None),
            }
        }).await.map_err(|_| "result_unknown")?;
        Ok(())
    }).await.unwrap_or(Err("result_unknown"));
    let result = match resumed {
        Ok(()) => 运行已绑定轮次(&mut process, &lease, &id, turn_start_params(&id, &text), 3, &轮次中断::default(), None, emit).await,
        Err(error) => Err(error),
    };
    if process.terminate_and_wait().await.is_err() { return Err("cleanup_failed"); }
    if result.is_ok() { lease.complete()?; }
    result
}

fn turn_start_params(id: &str, text: &str) -> Value {
    json!({"threadId": id, "input": [{"type":"text", "text": text, "text_elements": []}]})
}

async fn 运行已绑定轮次(
    process: &mut AppServerProcess, lease: &TurnLease<'_>, id: &str, params: Value,
    编号: u64, 中断: &轮次中断, 审批: Option<&桌面审批>, emit: &(impl Fn(LiveEvent) + Sync),
) -> Result<SessionHistory, &'static str> {
    let mut early = Vec::new();
    let mut early_bytes = 0usize;
    let mut approval = false;
    let start = process.request_with_event_handler(编号, "turn/start", params, |event| {
        match event {
            AppServerEvent::ServerRequest(value) => {
                approval = is_approval(&value);
                Err(twinny_core::codex::app_server::AppServerError::UnansweredServerRequest)
            },
            AppServerEvent::Notification(value) => {
                early_bytes = early_bytes.saturating_add(value.to_string().len());
                if early_bytes > 1024 * 1024 { return Err(twinny_core::codex::app_server::AppServerError::UnansweredServerRequest); }
                early.push(value); Ok(None)
            },
            _ => Ok(None),
        }
    });
    let response = tokio::time::timeout(Duration::from_secs(30), start)
        .await.map_err(|_| "result_unknown")?
        .map_err(|_| if approval { "approval_unhandled" } else { "result_unknown" })?;
    let turn_id = response.pointer("/result/turn/id").and_then(Value::as_str).ok_or("result_unknown")?.to_owned();
    if turn_id.is_empty() { return Err("result_unknown"); }
    lease.record_turn(&turn_id).map_err(|_| "result_unknown")?;
    let (_登记, mut 中断请求) = 中断.登记(id, &turn_id)?;
    let 通知 = |kind, approval| emit(LiveEvent {
        thread_id: id.to_owned(), turn_id: turn_id.clone(), kind, item_id: None, text: None, approval, plan: None, subagents: Vec::new(), activity: None,
    });
    通知("running", None);
    let mut 已结束 = false;
    let mut 已处理中断 = false;
    let mut 等中断回执 = false;
    let mut 待决策: Option<(approval::审批登记<'_>, tokio::sync::oneshot::Receiver<approval::审批决定>, Value)> = None;
    let mut 等审批确认 = None;
    let mut 文件预览 = HashMap::new();
    for event in early {
        已结束 |= 转发轮次通知(&event, id, &turn_id, emit, &mut 文件预览);
    }
    while !已结束 {
        let 事件 = tokio::select! {
            biased;
            事件 = process.next_event() => 事件.map_err(|_| "result_unknown")?,
            请求 = &mut 中断请求, if !已处理中断 => {
                已处理中断 = true;
                if 请求.is_ok() {
                    process.send(&json!({
                        "id":编号 + 1, "method":"turn/interrupt", "params":{"threadId": id, "turnId": turn_id}
                    })).await.map_err(|_| "result_unknown")?;
                    等中断回执 = true;
                }
                continue;
            }
            决策 = async {
                if let Some((_, 接收, _)) = &mut 待决策 { 接收.await.ok() }
                else { std::future::pending().await }
            }, if 待决策.is_some() && !等中断回执 => {
                let (_审批登记, _, 请求编号) = 待决策.take().ok_or("approval_unhandled")?;
                let 决策 = 决策.ok_or("approval_unhandled")?;
                process.send(&json!({"id":请求编号,"result":决策.回复()}))
                    .await.map_err(|_| "result_unknown")?;
                等审批确认 = Some(请求编号);
                continue;
            }
        };
        match 事件 {
            AppServerEvent::Notification(event) => {
                if event.get("method").and_then(Value::as_str) == Some("serverRequest/resolved")
                    && event.pointer("/params/threadId").and_then(Value::as_str) == Some(id)
                {
                    let 请求 = event.pointer("/params/requestId");
                    if 待决策.as_ref().is_some_and(|(_, _, 编号)| 请求 == Some(编号)) {
                        待决策.take();
                        通知("approval_resolved", None);
                    } else if 等审批确认.is_some() && 请求 == 等审批确认.as_ref() {
                        等审批确认 = None;
                        通知("approval_resolved", None);
                    }
                }
                已结束 = 转发轮次通知(&event, id, &turn_id, emit, &mut 文件预览);
            }
            AppServerEvent::Response(event) if 等中断回执 && event["id"].as_u64() == Some(编号 + 1) => {
                等中断回执 = false;
                match (event.get("result"), event.get("error")) {
                    (Some(结果), None) if 结果.is_object() => {}
                    (None, Some(错误)) if 错误.is_object() => 通知("interrupt_rejected", None),
                    _ => return Err("result_unknown"),
                }
            }
            AppServerEvent::ServerRequest(请求) => {
                if 待决策.is_some() || 等审批确认.is_some() || 等中断回执 { return Err("approval_unhandled"); }
                let 服务 = 审批.ok_or(if is_approval(&请求) { "approval_unhandled" } else { "result_unknown" })?;
                let 文件 = 请求.pointer("/params/itemId").and_then(Value::as_str)
                    .and_then(|条目| 文件预览.remove(条目));
                let 展示 = 审批展示::解析(&请求, id, &turn_id, 文件.as_deref()).ok_or("approval_unhandled")?;
                let (登记, 接收) = 服务.登记(id, &turn_id, &展示)?;
                待决策 = Some((登记, 接收, 展示.request_id.clone()));
                通知("approval", Some(展示));
            }
            AppServerEvent::Exited(_) | AppServerEvent::StdoutClosed => return Err("result_unknown"),
            _ => {}
        }
    }
    drop(待决策);
    let 历史编号 = if 已处理中断 { 编号 + 2 } else { 编号 + 1 };
    let response = tokio::time::timeout(Duration::from_secs(30),
        process.request(历史编号, "thread/read", json!({"threadId": id, "includeTurns": true})),
    ).await.map_err(|_| "result_unknown")?.map_err(|_| "result_unknown")?;
    let preserve_draft = retain_unexecuted_draft(response.pointer("/result/thread"), &turn_id);
    let mut history = parse_history(response, id).map_err(|_| "result_unknown")?;
    history.preserve_draft = preserve_draft;
    Ok(history)
}

fn 转发轮次通知(
    事件: &Value, 聊天: &str, 轮次: &str, 回调: &(impl Fn(LiveEvent) + Sync),
    文件预览: &mut HashMap<String, String>,
) -> bool {
    if 事件.pointer("/params/threadId").and_then(Value::as_str) == Some(聊天)
        && 事件.pointer("/params/turnId").and_then(Value::as_str) == Some(轮次)
        && let Some(条目) = 事件.pointer("/params/item")
        && let Some(编号) = 条目["id"].as_str().filter(|编号| !编号.is_empty() && 编号.len() <= 1024)
    {
        match 事件["method"].as_str() {
            Some("item/started") if 文件预览.len() < 8 => {
                if let Some(预览) = approval::文件审批预览(条目) { 文件预览.insert(编号.into(), 预览); }
            }
            Some("item/completed") => { 文件预览.remove(编号); }
            _ => {}
        }
    }
    if let Some(消息) = live_notification(事件, 聊天, 轮次) {
        let 结束 = 消息.kind == "terminal";
        回调(消息);
        return 结束;
    }
    false
}

#[derive(serde::Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
enum ChatScope {
    PersonalAssistant,
    Project { directory: PathBuf },
}

async fn chat_scope_directory(scope: ChatScope, domain: &运行域) -> Result<PathBuf, &'static str> {
    let assistant = personal_workspace::个人助理目录::独立配置域(&domain.配置域目录);
    tokio::task::spawn_blocking(move || match scope {
        ChatScope::PersonalAssistant => assistant.准备工作目录(),
        ChatScope::Project { directory } => twinny_core::project_directory::核验项目与助理隔离(&directory, &assistant.工作目录),
    })
    .await
    .map_err(|_| "working_directory_unavailable")?
    .map_err(directory_error)
}

fn directory_error(error: std::io::Error) -> &'static str {
    match error.kind() {
        std::io::ErrorKind::NotFound => "directory_missing",
        std::io::ErrorKind::PermissionDenied => "directory_denied",
        std::io::ErrorKind::InvalidInput | std::io::ErrorKind::NotADirectory => "directory_invalid",
        std::io::ErrorKind::AlreadyExists => "directory_exists",
        _ => "working_directory_unavailable",
    }
}

#[tauri::command]
async fn scoped_chats(scope: ChatScope, cursor: Option<String>, search: Option<String>, archived: Option<bool>, domain: tauri::State<'_, 运行域>) -> Result<SessionPage, &'static str> {
    let directory = chat_scope_directory(scope, &domain).await?;
    let mut page = 查询聊天列表(&domain.引擎程序()?, &domain.引擎配置目录, Some(directory), cursor, search, archived.unwrap_or(false)).await?;
    for session in &mut page.sessions {
        let length = attachments::prompt_preview(&session.preview).len();
        session.preview.truncate(length);
    }
    Ok(page)
}

#[tauri::command]
async fn pick_project(window: tauri::WebviewWindow, title: String, domain: tauri::State<'_, 运行域>) -> Result<Option<PathBuf>, &'static str> {
    if window.label() != "main" { return Err("invalid_window"); }
    let Some(directory) = select_directory(window, title).await? else { return Ok(None); };
    chat_scope_directory(ChatScope::Project { directory }, &domain).await.map(Some)
}

async fn select_directory(window: tauri::WebviewWindow, title: String) -> Result<Option<PathBuf>, &'static str> {
    use tauri_plugin_dialog::DialogExt;
    let selected = tokio::task::spawn_blocking(move || {
        window.dialog().file().set_parent(&window).set_title(title).blocking_pick_folder()
    }).await.map_err(|_| "directory_unavailable")?;
    selected.map(|path| path.into_path().map_err(|_| "directory_invalid")).transpose()
}

#[tauri::command]
async fn pick_project_parent(window: tauri::WebviewWindow, title: String, domain: tauri::State<'_, 运行域>) -> Result<Option<PathBuf>, &'static str> {
    if window.label() != "main" { return Err("invalid_window"); }
    let Some(directory) = select_directory(window, title).await? else { return Ok(None); };
    let assistant = personal_workspace::个人助理目录::独立配置域(&domain.配置域目录);
    tokio::task::spawn_blocking(move || twinny_core::project_directory::核验项目根与助理隔离(&directory, &assistant.工作目录))
        .await.map_err(|_| "working_directory_unavailable")?.map(Some).map_err(directory_error)
}

#[tauri::command]
async fn allocate_project(
    window: tauri::WebviewWindow,
    appearance: tauri::State<'_, appearance::Appearance>,
    domain: tauri::State<'_, 运行域>,
    parent: Option<PathBuf>,
    name: Option<String>,
) -> Result<PathBuf, &'static str> {
    if window.label() != "main" { return Err("invalid_window"); }
    let root = parent.or(appearance.project_root()?);
    let assistant = personal_workspace::个人助理目录::独立配置域(&domain.配置域目录);
    tokio::task::spawn_blocking(move || {
        twinny_core::project_directory::分配独立项目目录(root.as_deref(), name.as_deref(), &assistant.工作目录).map_err(|error| {
            if root.is_none() && matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::NotADirectory) {
                "project_default_unavailable"
            } else {
                directory_error(error)
            }
        })
    }).await.map_err(|_| "working_directory_unavailable")?
}

#[tauri::command]
async fn assistant_permission(
    window: tauri::WebviewWindow, permission: Option<个人助理权限>,
    domain: tauri::State<'_, 运行域>,
) -> Result<Value, &'static str> {
    attachments::check_window(&window)?;
    let 路径 = personal_workspace::个人助理目录::独立配置域(&domain.配置域目录);
    tokio::task::spawn_blocking(move || -> std::io::Result<_> {
        if let Some(权限) = permission {
            路径.保存权限(权限)?;
        }
        Ok(json!({"current": 路径.读取权限()?, "default": 个人助理权限::default()}))
    })
        .await.map_err(|_| "assistant_permission_unavailable")?
        .map_err(|_| "assistant_permission_unavailable")
}

#[tauri::command]
async fn new_chat(
    scope: ChatScope, model: Option<ModelChoice>, permission: Option<个人助理权限>, window: tauri::WebviewWindow,
    domain: tauri::State<'_, 运行域>,
    运行时: tauri::State<'_, 活动聊天>, app: tauri::AppHandle,
) -> Result<SessionHistory, &'static str> {
    attachments::check_window(&window)?;
    let 生命周期 = app.state::<desktop_lifecycle::生命周期>();
    let _命令名额 = 生命周期.接收命令()?;
    let 项目权限 = if matches!(&scope, ChatScope::Project { .. }) {
        match permission {
            Some(permission) => Some(permission),
            None => Some(app.state::<appearance::Appearance>().新会话权限()?),
        }
    } else {
        None
    };
    let (目录, 助理权限) = 准备聊天范围(scope, &domain).await?;
    let (mut 历史, 线程) = 创建活动线程(目录, &domain.引擎程序()?, Some(&domain.引擎配置目录), 助理权限, 项目权限, model.as_ref()).await?;
    历史.can_send = true;
    运行时.0.lock().await.insert(历史.id.clone(), 线程);
    Ok(历史)
}

async fn 准备聊天范围(scope: ChatScope, domain: &运行域) -> Result<(PathBuf, Option<个人助理权限>), &'static str> {
    let 路径 = personal_workspace::个人助理目录::独立配置域(&domain.配置域目录);
    match scope {
        ChatScope::PersonalAssistant => tokio::task::spawn_blocking(move || {
            let 权限 = 路径.读取权限().map_err(|_| "assistant_permission_unavailable")?;
            Ok::<_, &'static str>((路径.准备工作目录().map_err(directory_error)?, Some(权限)))
        }).await.map_err(|_| "working_directory_unavailable")?,
        项目 => Ok((chat_scope_directory(项目, domain).await?, None)),
    }
}

async fn 创建活动线程(
    directory: PathBuf, program: &std::path::Path, codex_home: Option<&std::path::Path>, 助理权限: Option<个人助理权限>,
    项目权限: Option<个人助理权限>, selection: Option<&ModelChoice>,
) -> Result<(SessionHistory, 活动线程), &'static str> {
    let 选定权限 = 助理权限.or(项目权限);
    let mut 参数 = if let Some(权限) = 选定权限 {
        权限.codex新线程参数(&directory).map_err(directory_error)?
    } else {
        json!({"cwd": directory.to_str().ok_or("directory_invalid")?})
    };
    if let Some(selection) = selection {
        let catalog = model_catalog::read(program, &directory, codex_home, None)
            .await.map_err(|_| "modelListUnavailable")?;
        if !catalog.supports(selection) { return Err("modelSelectionChanged"); }
        selection.apply_to_thread(&mut 参数).map_err(|_| "modelSelectionChanged")?;
    }
    let mut process = AppServerProcess::spawn(
        program, &directory, codex_home
    ).await.map_err(|_| "engine_unavailable")?;
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        process.initialize(1, json!({"clientInfo":{"name":"twinny-desktop","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}}))
            .await.map_err(|_| "connection_failed")?;
        #[cfg(windows)]
        if let Some(权限) = 选定权限 {
            权限.核验受限沙箱(&mut process, 2).await
                .map_err(|error| if 项目权限.is_some() { "project_sandbox_not_ready" } else { error })?;
        }
        let response = process.request(3, "thread/start", 参数)
            .await.map_err(|_| "request_failed")?;
        if 选定权限.is_some_and(|权限| !response.get("result").is_some_and(|结果| 权限.核对线程权限(结果, &directory))) {
            return Err(if 项目权限.is_some() { "project_permission_unavailable" } else { "assistant_permission_unavailable" });
        }
        let id = response.pointer("/result/thread/id").and_then(Value::as_str)
            .filter(|id| !id.is_empty()).ok_or("request_failed")?.to_owned();
        let confirmed = response.get("result").and_then(model_settings);
        if let Some(selection) = selection
            && !confirmed.as_ref().is_some_and(|actual| {
                selection.provider == actual.provider && selection.matches(Some(&actual.model), actual.effort.as_deref())
            })
        {
            return Err("modelSelectionChanged");
        }
        let permission = response.get("result").and_then(|结果| 个人助理权限::从线程回执读取(结果, &directory));
        let mut history = parse_history(response, &id)?;
        history.permission = permission;
        if confirmed.is_some() { history.model_settings = confirmed; }
        Ok(history)
    }).await.unwrap_or(Err("timeout"));
    match result {
        Ok(历史) => {
            let 模型 = 历史.model_settings.clone();
            let 已核实权限 = 历史.permission;
            Ok((历史, 活动线程 { 进程: process, 请求编号: 4, 助理权限, 已核实权限, 权限待核实: false, 工作目录: directory, 配置域: codex_home.map(std::path::Path::to_path_buf), 程序: program.to_owned(), 模型, 计划模式: false }))
        }
        Err(错误) => {
            process.terminate_and_wait().await.map_err(|_| "cleanup_failed")?;
            Err(错误)
        }
    }
}

#[cfg(test)]
async fn new_chat_in(
    目录: PathBuf, codex目录: Option<&std::path::Path>, 助理权限: Option<个人助理权限>,
) -> Result<SessionHistory, &'static str> {
    let (历史, mut 线程) = 创建活动线程(目录, 测试运行程序(), codex目录, 助理权限, None, None).await?;
    线程.进程.terminate_and_wait().await.map_err(|_| "cleanup_failed")?;
    Ok(历史)
}

#[tauri::command]
async fn list_sessions(cursor: Option<String>, domain: tauri::State<'_, 运行域>) -> Result<SessionPage, &'static str> {
    查询聊天列表(&domain.引擎程序()?, &domain.引擎配置目录, None, cursor, None, false).await
}

#[cfg(test)]
mod tests {
    #[test]
    fn 取消模型查询只停止对应请求() {
        let gate = super::模型目录查询::default();
        let mut 甲 = gate.登记(11).unwrap();
        let mut 乙 = gate.登记(22).unwrap();
        assert!(gate.登记(11).is_err());
        gate.取消(11);
        assert!(甲.try_recv().is_ok());
        assert!(matches!(
            乙.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        let _丙 = gate.登记(33).unwrap();
        let _丁 = gate.登记(44).unwrap();
        assert!(gate.登记(55).is_err());
    }

    #[test]
    fn 本机会话与接收端共享轮次锁并保留其他会话可用性() {
        use super::*;
        let path = std::env::temp_dir().join(format!("twinny-host-turn-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let journal = path.join(轮次日志文件);
        let registry = TurnRegistry::load(journal.clone()).unwrap();
        let receiver = 获取会话轮次锁(&journal, "remote-session").unwrap();
        assert!(matches!(registry.begin("remote-session"), Err("turn_busy")));
        assert!(registry.begin("other-session").is_ok());
        drop(receiver);
        assert!(registry.begin("remote-session").is_ok());
        registry.append("remote-session", true, None).unwrap();
        assert!(registry.read_unknown().unwrap().contains_key("remote-session"));
        registry.clear_unknown("remote-session", None).unwrap();
        assert!(!registry.read_unknown().unwrap().contains_key("remote-session"));
        let receiver = 获取会话轮次锁(&journal, "remote-session").unwrap();
        assert_eq!(receiver.历史版本().unwrap(), None);
        receiver.更新历史版本().unwrap();
        let revision = receiver.历史版本().unwrap().unwrap();
        drop(receiver);
        let desktop = 获取会话轮次锁(&journal, "remote-session").unwrap();
        assert_eq!(desktop.历史版本().unwrap().as_deref(), Some(revision.as_str()));
        drop(desktop);
        let 读取前 = registry.核验就绪版本("remote-session").unwrap();
        {
            let 执行 = registry.begin("remote-session").unwrap();
            assert!(matches!(registry.核验就绪版本("remote-session"), Err("turn_busy")));
            执行.mark_unknown().unwrap();
            执行.complete().unwrap();
        }
        assert_ne!(读取前, registry.核验就绪版本("remote-session").unwrap());
        drop(registry);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn 会话活动保留真实命令与差异且限制诊断范围() {
        let command = json!({"type":"commandExecution","id":"c","command":"echo Twinny",
            "status":"failed","exitCode":7,"aggregatedOutput":"命令输出"});
        let tool = json!({"type":"mcpToolCall","id":"m","status":"completed","tool":"get_document",
            "arguments":{"key":"do-not-project"}, "result":{"content":[{"type":"text","text":"readable"}],"_meta":"private"}});
        let files = json!({"type":"fileChange","status":"completed","changes":[{"path":"sample.txt","diff":"+修改"}]});
        let history = parse_history(json!({"result":{"thread":{"id":"s","turns":[{"items":[command,tool,files]}]}}}), "s").unwrap();
        let 记录 = serde_json::to_value(&history).unwrap();
        assert_eq!(记录["entries"][0]["activity"]["exitCode"], 7);
        assert_eq!(记录["entries"][0]["activity"]["output"], "命令输出");
        assert_eq!(记录["entries"][1]["activity"]["output"], "readable");
        assert_eq!(记录["entries"][2]["activity"]["files"][0]["diff"], "+修改");
        assert!(!记录.to_string().contains("do-not-project"));
        assert!(!记录.to_string().contains("private"));

        let delta = json!({"method":"item/commandExecution/outputDelta","params":{"threadId":"s","turnId":"t","itemId":"c","delta":"内容"}});
        assert!(live_notification(&delta, "s", "other").is_none());
        let live = live_notification(&delta, "s", "t").unwrap();
        assert_eq!(live.kind, "command_output");
        assert_eq!(live.text.as_deref(), Some("内容"));
    }

    #[test]
    fn 会话活动预览优先保留最近轮次并按时间展示() {
        let 旧命令 = json!({"type":"commandExecution","status":"completed","command":"git status",
            "aggregatedOutput":"a".repeat(16 * 1024)});
        let 旧条目 = vec![旧命令; 40];
        let 历史 = parse_history(json!({"result":{"thread":{"id":"s","turns":[
            {"items":旧条目},
            {"items":[{"type":"commandExecution","status":"completed","command":"git diff","aggregatedOutput":"最新输出"}]}
        ]}}}), "s").unwrap();
        let 记录 = serde_json::to_value(&历史).unwrap();
        let 条目 = 记录["entries"].as_array().unwrap();
        assert_eq!(条目.len(), 41);
        assert_eq!(条目[40]["activity"]["summary"], "git diff");
        assert_eq!(条目[0]["activity"]["truncated"], true);
        assert_eq!(条目[40]["activity"]["output"], "最新输出");
    }

    #[test]
    fn 确认早期供应商拒绝后保留草稿且不展示原始响应() {
        use super::*;
        let mut response = json!({"result":{"thread":{
            "id":"聊天","status":{"type":"idle"},"turns":[{
                "id":"轮次","status":"failed","completedAt":123,"items":[{"type":"userMessage","content":[{"type":"text","text":"用户输入"}]}],
                "error":{"message":"private test response","codexErrorInfo":{"httpConnectionFailed":{"httpStatusCode":401}}}
            }]
        }}});
        assert!(retain_unexecuted_draft(response.pointer("/result/thread"), "轮次"));
        assert!(!retain_unexecuted_draft(response.pointer("/result/thread"), "另一轮次"));
        let history = parse_history(response.clone(), "聊天").unwrap();
        assert_eq!(history.entries.last().unwrap().problem.as_ref().unwrap()["httpStatusCode"], 401);
        assert!(!serde_json::to_string(&history).unwrap().contains("private test response"));
        response.pointer_mut("/result/thread/turns/0/items").unwrap().as_array_mut().unwrap()
            .push(json!({"type":"commandExecution","status":"completed"}));
        assert!(!retain_unexecuted_draft(response.pointer("/result/thread"), "轮次"));
    }

    #[tokio::test]
    #[ignore = "需要本机官方 Codex App Server，无需模型凭据"]
    async fn 个人助理可在无版本库的独立目录创建官方聊天() {
        use super::*;
        let root = std::env::temp_dir().join(format!(
            "twinny-assistant-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        let directory = root.join("个人 workspace");
        let home = root.join("engine");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let config = "[features]\nhooks = false\n";
        std::fs::write(home.join("config.toml"), config).unwrap();
        let 结果 = new_chat_in(directory.clone(), Some(&home), Some(个人助理权限::完整访问)).await;
        let 只读 = new_chat_in(directory.clone(), Some(&home), Some(个人助理权限::只读)).await;
        if cfg!(windows) {
            assert!(只读.is_ok() || matches!(只读, Err("assistant_sandbox_not_ready")));
            println!("受限模式：{}", if 只读.is_ok() { "官方沙箱就绪" } else { "沙箱未就绪，拒绝创建" });
        } else {
            只读.expect("官方 App Server 应确认只读模式和审批策略");
        }
        let git_exists = directory.join(".git").exists();
        let actual = std::fs::read_to_string(home.join("config.toml")).unwrap();
        std::fs::remove_dir_all(root).unwrap();
        let chat = 结果.expect("官方 App Server 应在无版本库的工作目录按完整访问模式创建聊天");
        assert!(!chat.id.is_empty());
        assert!(chat.entries.is_empty());
        assert!(!git_exists);
        assert_eq!(actual, config);
    }

    #[tokio::test]
    #[ignore = "requires configured GitHub and Kodus access"]
    async fn actual_kody_status() {
        use super::*;
        let workspace = std::env::var("TWINNY_KODY_TEST_WORKSPACE").unwrap();
        let pr = std::env::var("TWINNY_KODY_TEST_PR").unwrap().parse().unwrap();
        let status = read_kody_inner(workspace, Some(pr), "status".into(), None, &Kody服务::default()).await.unwrap();
        assert_eq!(status["pullRequest"]["number"], pr);
        assert!(!status["pullRequest"]["headSha"].as_str().unwrap().is_empty());
        println!("coverage={} prHead={} reviewedHead={}", status["coverage"], status["pullRequest"]["headSha"], status["currentEvidence"]["reviewedCommitSha"]);
    }
    #[tokio::test]
    async fn 审查入口返回真实服务的状态和原始意见() {
        use super::*;
        let 根 = std::env::temp_dir().join(format!("twinny-desktop-review-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir(&根).unwrap();
        let 源码 = 根.join("fixture.rs");
        let 程序 = 根.join(if cfg!(windows) { "fixture.exe" } else { "fixture" });
        std::fs::write(&源码, r####"
use std::env;
fn main() {
    let a: Vec<String> = env::args().collect();
    if a.iter().any(|v| v == "graphql") {
        println!("{}", r#"{"data":{"repository":{"pullRequest":{"number":108,"headRefOid":"head","baseRefOid":"base","headRepository":{"nameWithOwner":"example/repo"},"url":"https://github.com/example/repo/pull/108","isDraft":false,"state":"OPEN","comments":{"nodes":[{"id":"comment","body":"original review","author":{"login":"reviewer"}}],"pageInfo":{"hasNextPage":false}},"reviews":{"nodes":[],"pageInfo":{"hasNextPage":false}},"reviewThreads":{"nodes":[],"pageInfo":{"hasNextPage":false}}}}}}"#);
    } else if a.iter().any(|v| v == "view") {
        println!("{}", r#"{"number":108,"headRefOid":"head","baseRefOid":"base","headRepository":{"nameWithOwner":"example/repo"},"url":"https://github.com/example/repo/pull/108","isDraft":false,"state":"OPEN"}"#);
    } else if a.iter().any(|v| v == "reviews") {
        println!("{}", r#"{"runs":[{"automationExecution":{"status":"success"},"codeReviewTimeline":[{"stageName":"AgentReviewStage","status":"success"}],"reviewedCommitSha":"head"}],"truncated":false}"#);
    } else if a.iter().any(|v| v == "remote") { println!("https://github.com/example/repo.git"); }
    else { println!("fixture"); }
}
"####).unwrap();
        assert!(std::process::Command::new("rustc").arg(&源码).arg("-o").arg(&程序).output().unwrap().status.success());
        let 服务 = Kody服务::使用程序(程序.clone(), 程序.clone(), 程序);
        let 路径 = 根.to_string_lossy().into_owned();
        let 状态 = read_kody_inner(路径.clone(), Some(108), "status".into(), None, &服务).await.unwrap();
        assert_eq!(状态["pullRequest"]["headSha"], "head");
        assert_eq!(状态["coverage"], "current");
        let 意见 = read_kody_inner(路径, Some(108), "findings".into(), None, &服务).await.unwrap();
        assert_eq!(意见["headSha"], "head");
        assert_eq!(意见["findings"][0]["body"], "original review");
        std::fs::remove_dir_all(根).unwrap();
    }
    #[tokio::test]
    async fn 审查入口拒绝写入命令并明确报告服务不可用() {
        use super::*;
        let 根目录 = std::env::temp_dir().to_string_lossy().into_owned();
        let 不存在 = PathBuf::from("twinny-nonexistent-kody-test-executable");
        let 服务 = Kody服务::使用程序(不存在.clone(), 不存在.clone(), 不存在);
        assert_eq!(read_kody_inner(根目录.clone(), Some(1), "status".into(), None, &服务).await.unwrap_err(), "review_unavailable");
        assert_eq!(read_kody_inner(根目录.clone(), Some(1), "findings".into(), None, &服务).await.unwrap_err(), "review_unavailable");
        assert_eq!(read_kody_inner(根目录.clone(), Some(1), "findings".into(), Some("/kody review".into()), &服务).await.unwrap_err(), "invalid_request");
        assert_eq!(read_kody_inner(根目录, Some(0), "status".into(), None, &服务).await.unwrap_err(), "invalid_target");
    }
    #[tokio::test]
    #[ignore = "requires fixture codex.exe, TWINNY_FIXTURE_MODE=resume_dispatch and TWINNY_FIXTURE_PIDS"]
    async fn resume_dispatched_turn_blocks_new_turn() {
        use super::*;
        let marker = PathBuf::from(std::env::var_os("TWINNY_FIXTURE_PIDS").unwrap());
        assert!(!marker.exists());
        let journal = marker.with_extension("jsonl");
        let registry = TurnRegistry::load(journal.clone()).unwrap();
        assert!(matches!(send_turn_inner("fixture-session".into(), "test".into(), &registry).await, Err("result_unknown")));
        assert!(!marker.exists());
        assert!(matches!(TurnRegistry::load(journal).unwrap().begin("fixture-session"), Err("result_unknown")));
    }
    #[tokio::test]
    #[ignore = "requires fixture codex.exe on PATH and TWINNY_FIXTURE_MODE=cold_read"]
    async fn cold_session_read_does_not_resume() {
        use super::*;
        let history = resume_session_inner("fixture-session".into(), None).await.unwrap();
        assert_eq!(history.id, "fixture-session");
        assert_eq!(history.status.as_deref(), Some("notLoaded"));
    }
    #[test]
    fn compatible_registry_honors_both_legacy_locks_and_journals() {
        use super::*;
        let dir = std::env::temp_dir().join(format!("twinny-legacy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("default.jsonl");
        let b = dir.join("candidate.jsonl");
        let old_a = TurnRegistry::load(a.clone()).unwrap();
        let old_b = TurnRegistry::load(b.clone()).unwrap();
        let combined = TurnRegistry::load_many(vec![b, a]).unwrap();
        let old_lease = old_b.begin("thread").unwrap();
        assert!(matches!(combined.begin("thread"), Err("turn_busy")));
        drop(old_lease);
        let lease = combined.begin("thread").unwrap();
        assert!(matches!(old_a.begin("thread"), Err("turn_busy")));
        assert!(matches!(old_b.begin("thread"), Err("turn_busy")));
        lease.mark_unknown().unwrap();
        drop(lease);
        assert!(matches!(old_a.begin("thread"), Err("result_unknown")));
        assert!(matches!(old_b.begin("thread"), Err("result_unknown")));
        assert!(matches!(combined.begin("thread"), Err("result_unknown")));
        let lease = old_a.begin("other").unwrap();
        lease.mark_unknown().unwrap();
        drop(lease);
        assert!(matches!(combined.begin("other"), Err("result_unknown")));
    }
    #[test]
    fn interrupted_legacy_clear_remains_unknown_after_restart() {
        use super::*;
        let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("twinny-clear-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("default.jsonl");
        let b = dir.join("candidate.jsonl");
        for (index, original) in [a.clone(), b.clone()].into_iter().enumerate() {
            let id = format!("thread-{index}");
            let old = TurnRegistry::load(original).unwrap();
            let lease = old.begin(&id).unwrap();
            lease.mark_unknown().unwrap();
            lease.record_turn("turn").unwrap();
            drop(lease);
            let combined = TurnRegistry::load_many(vec![a.clone(), b.clone()]).unwrap();
            combined.append(&id, true, Some("turn")).unwrap();
            // Model a process crash after only the first legacy journal was cleared.
            TurnRegistry::load(a.clone()).unwrap().append(&id, false, None).unwrap();
            drop(combined);
            let restarted = TurnRegistry::load_many(vec![a.clone(), b.clone()]).unwrap();
            assert!(matches!(restarted.begin(&id), Err("result_unknown")));
            assert_eq!(restarted.read_unknown().unwrap().get(&id).and_then(|v| v.as_deref()), Some("turn"));
            let _locks = restarted.thread_lock(&id).unwrap();
            restarted.clear_unknown(&id, Some("turn")).unwrap();
            drop(_locks);
            assert!(restarted.begin(&id).is_ok());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[tokio::test]
    #[ignore = "requires fixture codex.exe on PATH and TWINNY_FIXTURE_MODE=resume_error"]
    async fn failed_resume_keeps_unknown_across_restart() {
        use super::*;
        let path = std::env::temp_dir().join(format!("twinny-resume-failure-{}.jsonl", std::process::id()));
        let registry = TurnRegistry::load(path.clone()).unwrap();
        assert!(matches!(send_turn_inner("fixture-session".into(), "test".into(), &registry).await, Err("result_unknown")));
        drop(registry);
        assert!(matches!(TurnRegistry::load(path).unwrap().begin("fixture-session"), Err("result_unknown")));
    }
    #[tokio::test]
    #[ignore = "需要独立 CODEX_HOME 和本机 Codex App Server"]
    async fn real_app_server_goal_read() {
        use super::*;
        assert!(std::env::var_os("TWINNY_ISOLATED_CODEX_TEST").is_some());
        let cwd = std::env::current_dir().unwrap();
        let mut process = AppServerProcess::spawn(if cfg!(windows) { "codex.exe" } else { "codex" }, cwd, None).await.unwrap();
        process.initialize(1, json!({"clientInfo":{"name":"twinny-desktop-test","version":"0.1.0"},"capabilities":{"experimentalApi":true}})).await.unwrap();
        let thread = process.request(2, "thread/start", json!({})).await.unwrap();
        let id = thread.pointer("/result/thread/id").and_then(Value::as_str).unwrap().to_owned();
        let empty = process.request(3, "thread/goal/get", json!({"threadId":id})).await.unwrap();
        assert!(parse_goal(empty, &id).unwrap().is_none());
        process.request(4, "thread/goal/set", json!({"threadId":id,"objective":"Isolated desktop goal test"})).await.unwrap();
        process.terminate_and_wait().await.unwrap();
        let home = PathBuf::from(std::env::var_os("CODEX_HOME").expect("isolated CODEX_HOME"));
        let goal = read_goal_in(&id, 测试运行程序(), &home).await.unwrap().unwrap();
        assert_eq!(goal.objective, "Isolated desktop goal test");
        assert_eq!(goal.status, "active");
        assert_eq!(goal.time_used_seconds, Some(0));
    }
    #[test]
    fn goal_response_requires_matching_thread_and_distinguishes_missing() {
        use super::*;
        assert!(parse_goal(json!({"result":{"goal":null}}), "a").unwrap().is_none());
        let goal = parse_goal(json!({"result":{"goal":{"threadId":"a","objective":"work","status":"active"}}}), "a").unwrap().unwrap();
        assert_eq!((goal.objective.as_str(), goal.status.as_str()), ("work", "active"));
        assert!(parse_goal(json!({"result":{"goal":{"threadId":"b","objective":"work","status":"active"}}}), "a").is_err());
        assert!(parse_goal(json!({"result":{}}), "a").is_err());
        assert!(parse_goal(json!({"result":{"goal":{"threadId":"a","status":"active"}}}), "a").is_err());
    }
    use super::*;

    #[tokio::test]
    #[ignore = "requires fixture codex.exe on PATH and TWINNY_FIXTURE_MODE=pages"]
    async fn requests_next_session_page() {
        let home = std::env::temp_dir();
        let first = 查询聊天列表(测试运行程序(), &home, None, None, None, false).await.unwrap();
        assert_eq!(first.sessions[0].id, "first");
        let second = 查询聊天列表(测试运行程序(), &home, None, first.next_cursor, None, false).await.unwrap();
        assert_eq!(second.sessions[0].id, "second");
        assert!(second.next_cursor.is_none());
    }

    #[test]
    fn parses_history_and_rejects_mismatched_thread() {
        let response = json!({"result":{"thread":{"id":"a","status":{"type":"idle"},"turns":[{"items":[{"type":"userMessage","content":[{"type":"text","text":"question"}]},{"type":"agentMessage","text":"answer"}],"error":{"message":"failed"}}]}}});
        let history = parse_history(response.clone(), "a").unwrap();
        assert_eq!(history.entries.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(), vec!["question", "answer", ""]);
        assert_eq!(history.entries[2].problem.as_ref().unwrap()["reason"], "unknown");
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
    fn live_events_require_matching_thread_turn_and_explicit_status() {
        let delta = json!({"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"t","itemId":"i","delta":"hi"}});
        assert_eq!(live_notification(&delta, "a", "t").unwrap().text.as_deref(), Some("hi"));
        assert!(live_notification(&delta, "b", "t").is_none());
        assert!(live_notification(&delta, "a", "other").is_none());
        let completed = json!({"method":"turn/completed","params":{"threadId":"a","turn":{"id":"t","status":"failed"}}});
        assert_eq!(live_notification(&completed, "a", "t").unwrap().text.as_deref(), Some("failed"));
        let invalid = json!({"method":"turn/completed","params":{"threadId":"a","turn":{"id":"t","status":"inProgress"}}});
        assert!(live_notification(&invalid, "a", "t").is_none());
    }

    #[test]
    fn recovery_requires_matching_persisted_terminal_turn() {
        let base = json!({"result":{"thread":{"id":"a","status":{"type":"idle"},"turns":[{"id":"t","status":"completed","completedAt":123,"items":[]}]}}});
        for 线程状态 in ["idle", "notLoaded"] {
            for 终态 in ["completed", "failed", "interrupted"] {
                let mut response = base.clone();
                response["result"]["thread"]["status"]["type"] = json!(线程状态);
                response["result"]["thread"]["turns"][0]["status"] = json!(终态);
                let 历史 = recovery_history(response.clone(), "a", "t").unwrap();
                assert_eq!(历史.recovered_turn_status.as_deref(), Some(终态));
                assert!(!历史.can_send);
                for 不可用时间 in [Value::Null, json!(0), json!("123")] {
                    response["result"]["thread"]["turns"][0]["completedAt"] = 不可用时间;
                    assert!(recovery_history(response.clone(), "a", "t").is_err());
                }
            }
        }
        let mut 带历史 = base.clone();
        带历史["result"]["thread"]["turns"] = json!([
            {"id":"previous","status":"completed","items":[{"type":"userMessage","content":[{"text":"旧消息"}]}]},
            {"id":"t","status":"completed","completedAt":123,"items":[{"type":"userMessage","content":[{"text":"待核验消息"}]}]}
        ]);
        let 恢复 = recovery_history(带历史, "a", "t").unwrap();
        assert_eq!(恢复.recovered_user_text.as_deref(), Some("待核验消息"));
        assert!(recovery_history(base.clone(), "b", "t").is_err());
        assert!(recovery_history(base.clone(), "a", "other").is_err());
        let mut active = base.clone(); active["result"]["thread"]["status"]["type"] = json!("active");
        assert!(recovery_history(active, "a", "t").is_err());
        let mut pending = base.clone(); pending["result"]["thread"]["turns"][0]["status"] = json!("inProgress");
        assert!(recovery_history(pending, "a", "t").is_err());
        let mut duplicate = base.clone(); duplicate["result"]["thread"]["turns"].as_array_mut().unwrap().push(json!({"id":"t","status":"completed"}));
        assert!(recovery_history(duplicate, "a", "t").is_err());
        assert!(recovery_history(json!({"error":{"code":-1}}), "a", "t").is_err());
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
    async fn unknown_session_is_never_resumed() {
        let path = std::env::temp_dir().join(format!("twinny-no-resume-{}.jsonl", std::process::id()));
        let registry = TurnRegistry::load(path.clone()).unwrap();
        let lease = registry.begin("unknown-thread").unwrap();
        lease.mark_unknown().unwrap();
        drop(lease);
        assert!(matches!(resume_session_checked("unknown-thread".into(), &registry, None).await, Err("result_unknown")));
        assert!(matches!(registry.begin("unknown-thread"), Err("result_unknown")));
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    #[ignore = "requires an isolated CODEX_HOME with a real persisted session"]
    async fn resumes_real_session_and_reports_missing_session() {
        let id = std::env::var("TWINNY_TEST_SESSION_ID").expect("isolated test session id");
        let history = resume_session_inner(id.clone(), None).await.expect("real session resumes");
        assert_eq!(history.id, id);
        assert!(history.entries.iter().any(|entry| entry.text == "isolated smoke test"));
        assert!(resume_session_inner("00000000-0000-0000-0000-000000000000".into(), None).await.is_err());
    }

    #[tokio::test]
    #[ignore = "requires isolated CODEX_HOME with completed and unfinished test turns"]
    async fn checks_real_cold_turns_without_resuming_execution() {
        let cases = [
            ("TWINNY_TEST_SESSION_ID", "TWINNY_TEST_TURN_ID", Some("completed")),
            ("TWINNY_TEST_INCOMPLETE_SESSION_ID", "TWINNY_TEST_INCOMPLETE_TURN_ID", None),
        ];
        let journal = std::env::temp_dir().join(format!("twinny-real-recovery-{}.jsonl", std::process::id()));
        let registry = TurnRegistry::load(journal.clone()).unwrap();
        for (线程变量, 轮次变量, 预期) in cases {
            let id = std::env::var(线程变量).expect("isolated test thread");
            let turn_id = std::env::var(轮次变量).expect("isolated test turn");
            {
                let lease = registry.begin(&id).unwrap();
                lease.mark_unknown().unwrap();
                lease.record_turn(&turn_id).unwrap();
            }
            let 结果 = recover_turn_inner(id.clone(), &registry, None).await;
            match 预期 {
                Some(终态) => {
                    let 历史 = 结果.expect("persisted terminal turn");
                    assert_eq!(历史.status.as_deref(), Some("notLoaded"));
                    assert_eq!(历史.recovered_turn_status.as_deref(), Some(终态));
                    assert!(!历史.can_send);
                    assert!(registry.begin(&id).is_ok());
                }
                None => {
                    assert!(matches!(结果, Err("result_unknown")));
                    assert!(matches!(registry.begin(&id), Err("result_unknown")));
                }
            }
        }
        std::fs::remove_file(journal).unwrap();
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
        assert!(matches!(send_turn_inner("fixture-session".into(), "test".into(), &registry).await, Err("approval_unhandled")));
        assert!(matches!(send_turn_inner("fixture-session".into(), "test".into(), &registry).await, Err("result_unknown")));
        drop(registry);
        assert!(matches!(TurnRegistry::load(path.clone()).unwrap().begin("fixture-session"), Err("result_unknown")));
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    #[ignore = "requires fixture codex.exe on PATH and TWINNY_FIXTURE_MODE=recovery"]
    async fn recovery_reads_recorded_turn_without_retry() {
        let path = std::env::temp_dir().join(format!("twinny-recover-{}.jsonl", std::process::id()));
        let registry = TurnRegistry::load(path.clone()).unwrap();
        let lease = registry.begin("fixture-session").unwrap();
        lease.mark_unknown().unwrap();
        lease.record_turn("fixture-turn").unwrap();
        drop(lease);
        let history = recover_turn_inner("fixture-session".into(), &registry, None).await.unwrap();
        assert_eq!(history.recovered_turn_status.as_deref(), Some("failed"));
        assert!(history.entries.iter().any(|entry| entry.kind == "error" && entry.problem.is_some()));
        assert!(registry.begin("fixture-session").is_ok());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn 中断仅提交给匹配的活动轮次() {
        let 中断 = super::轮次中断::default();
        let (登记, mut 接收) = 中断.登记("chat", "active-turn").unwrap();
        assert!(中断.请求("other-chat", "active-turn").is_err());
        assert!(中断.请求("chat", "other-turn").is_err());
        assert!(接收.try_recv().is_err());
        中断.请求("chat", "active-turn").unwrap();
        assert_eq!(接收.try_recv(), Ok(()));
        assert!(中断.请求("chat", "active-turn").is_err());
        drop(登记);
        let (登记, _) = 中断.登记("chat", "next-turn").unwrap();
        drop(登记);
        assert!(中断.请求("chat", "next-turn").is_err());
    }

    #[tokio::test]
    #[ignore = "requires fixture codex.exe on PATH and TWINNY_FIXTURE_MODE=stream"]
    async fn fixture_streams_before_failed_completion() {
        let path = std::env::temp_dir().join(format!("twinny-stream-{}.jsonl", std::process::id()));
        let registry = std::sync::Arc::new(TurnRegistry::load(path.clone()).unwrap());
        let (sender, receiver) = std::sync::mpsc::channel();
        let task_registry = registry.clone();
        let task = tokio::spawn(async move {
            send_turn_stream("fixture-session".into(), "test".into(), &task_registry, &|event| { sender.send(event).unwrap(); }).await
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        let received: Vec<_> = receiver.try_iter().collect();
        assert!(received.iter().any(|event| event.kind == "delta" && event.text.as_deref() == Some("first")));
        assert!(!task.is_finished());
        assert!(task.await.unwrap().is_ok());
        let received: Vec<_> = receiver.try_iter().collect();
        assert!(received.iter().any(|event| event.kind == "terminal" && event.text.as_deref() == Some("failed")));
        assert!(registry.begin("fixture-session").is_ok());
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
    #[cfg(windows)]
    let 启动 = match launch_intent::取得启动入口() {
        Ok(Some(启动)) => 启动,
        Ok(None) => return,
        Err(错误) => {
            eprintln!("Twinny: {错误}");
            std::process::exit(1);
        }
    };
    let 应用 = tauri::Builder::default()
        .manage(launch_intent::启动队列::default())
        .manage(window_chrome::WindowChrome::default())
        .manage(desktop_lifecycle::生命周期::default())
        .manage(网络设置::连接测试::default());
    应用
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::Builder::new().open_js_links_on_click(false).build())
        .setup(move |app| {
            window_chrome::install(app.handle());
            let domain = 运行域::打开(app.handle())?;
            let registry = TurnRegistry::load_many(vec![domain.引擎配置目录.join(轮次日志文件)])
                .map_err(std::io::Error::other)?;
            app.manage(registry);
            let appearance = appearance::Appearance::load(&domain.配置目录, domain.旧外观目录.as_deref())?;
            app.manage(domain);
            #[cfg(windows)]
            app.manage(windows_session_sandbox::沙箱设置::default());
            appearance.apply(app.handle())?;
            app.manage(appearance);
            #[cfg(windows)]
            launch_intent::接收重复启动(app.handle(), 启动);
            Ok(())
        })
        .manage(twinny_core::agent_lan_client::LanClient::default())
        .manage(Kody服务::default())
        .manage(活动聊天::default())
        .manage(source_control::工作树操作::default())
        .manage(模型目录查询::default())
        .manage(配置域导入::配置域修改::default())
        .manage(attachments::DraftAttachments::default())
        .manage(轮次中断::default())
        .manage(桌面审批::default())
        .on_menu_event(|app, event| native_menu::dispatch(app, event.id().as_ref()))
        .on_window_event(|窗口, 事件| {
            appearance::window_event(窗口, 事件);
            attachments::window_event(窗口, 事件);
            #[cfg(windows)]
            desktop_lifecycle::窗口关闭(窗口, 事件);
        })
        .invoke_handler(tauri::generate_handler![desktop_info, data_locations, open_data_location, request_quit, respond_to_quit, privilege::unix_elevation_tools_available, #[cfg(windows)] privilege::windows_sudo_status, #[cfg(windows)] privilege::configure_windows_sudo, #[cfg(windows)] windows_session_sandbox::windows_session_sandbox_state, #[cfg(windows)] windows_session_sandbox::configure_windows_session_sandbox, network::paired_devices, 网络设置::network_proxy_settings, 网络设置::save_network_proxy_settings, 网络设置::start_update_connection_test, 网络设置::cancel_update_connection_test, network::agent_query, network::local_agent_activity, source_control::source_snapshot, source_control::source_local_navigation, source_control::source_open_worktree, source_control::source_github, source_control::source_diff, source_control::source_change, firewall::lan_firewall_state, firewall::open_lan_system_settings, configure_native_menu, window_chrome::update_title_bar, window_chrome::title_bar_action, about::about_info, about::copy_build_diagnostics, about::check_desktop_update, appearance::theme_state, appearance::set_theme_preference, appearance::set_language_preference, appearance::set_project_root, appearance::set_new_chat_permission, appearance::show_ready_window, appearance::record_settings_timing, launch_intent::launch_pending, launch_intent::open_launch_target, open_project_location, attachments::pick_attachments, attachments::attach_drop, attachments::remove_attachments, list_sessions, scoped_chats, pick_project, pick_project_parent, allocate_project, assistant_permission, composer_models, cancel_composer_models, new_chat, resume_session, refresh_session_history, session_resume::reconnect_session, session_permission::update_session_permission, send_turn, interrupt_turn, approval::respond_to_approval, turn_state, recover_turn, read_goal, manage_goal, 配置域导入::native_profiles, 配置域导入::select_native_profile, 配置域导入::import_native_sessions, project_repositories, read_kody, kody_workbench_context, open_external_link, copy_message_code, paste_composer_text, kody_appearance, provider_presets, preview_provider, retry::configured_providers, retry::retry_settings])
        .run(tauri::generate_context!())
        .expect("failed to run Twinny desktop");
}
