use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, Theme, WebviewWindow, WindowEvent};
use twinny_core::personal_workspace::{个人助理权限, 个人助理目录};

const CHANGE_EVENT: &str = "twinny:appearance-changed";

fn 记录设置耗时(阶段: &str, 时间戳: f64) {
    let Some(日志) = std::env::var_os("TWINNY_SETTINGS_TIMING") else {
        return;
    };
    if let Ok(mut 文件) = fs::OpenOptions::new().create(true).append(true).open(日志) {
        let _ = writeln!(文件, "{时间戳:.3} {阶段}");
    }
}

#[tauri::command]
pub async fn record_settings_timing(window: WebviewWindow, stage: String, timestamp: f64) {
    if window.label() == "main"
        && timestamp.is_finite()
        && matches!(
            stage.as_str(),
            "settings-click"
                | "settings-feedback"
                | "settings-paint"
                | "settings-editable"
                | "category-click"
                | "category-paint"
        )
    {
        let _ = tokio::task::spawn_blocking(move || 记录设置耗时(&stage, timestamp)).await;
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub enum LanguagePreference {
    #[default]
    #[serde(rename = "system")]
    System,
    #[serde(rename = "zh-CN")]
    Chinese,
    #[serde(rename = "en-US")]
    English,
}

impl LanguagePreference {
    fn locale(self, system_locale: &str) -> &'static str {
        match self {
            Self::Chinese => "zh-CN",
            Self::English => "en-US",
            Self::System => {
                let normalized = system_locale.to_ascii_lowercase();
                match normalized.as_str() {
                    "zh" | "zh-cn" | "zh-sg" | "zh-my" | "zh-hans" | "zh-hans-cn"
                    | "zh-hans-sg" | "zh-hans-my" => "zh-CN",
                    _ => "en-US",
                }
            }
        }
    }
}

impl ThemePreference {
    fn native(self) -> Option<Theme> {
        match self {
            Self::System => None,
            Self::Light => Some(Theme::Light),
            Self::Dark => Some(Theme::Dark),
        }
    }
}

pub(crate) const 默认新会话权限: 个人助理权限 = 个人助理权限::工作区写入;

fn 读取新会话权限<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<个人助理权限, D::Error> {
    Ok(Option::deserialize(deserializer)?.unwrap_or(默认新会话权限))
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
enum WorkbenchSurface {
    Session,
    Network,
    Github,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct WorkbenchSelection {
    scope: Option<crate::ChatScope>,
    session: Option<String>,
    archived: bool,
    surface: WorkbenchSurface,
}

impl WorkbenchSelection {
    fn 有效(&self) -> bool {
        if let Some(crate::ChatScope::Project { directory }) = &self.scope
            && !directory.is_absolute()
        {
            return false;
        }
        self.session.as_ref().is_none_or(|id| {
            self.scope.is_some() && !id.trim().is_empty() && id.len() <= 256
        })
    }
}

fn 读取工作台选择<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<WorkbenchSelection>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value::<WorkbenchSelection>(value).ok().filter(WorkbenchSelection::有效))
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
struct Preferences {
    theme: ThemePreference,
    language: LanguagePreference,
    project_root: Option<PathBuf>,
    #[serde(deserialize_with = "读取新会话权限")]
    new_chat_permission: 个人助理权限,
    #[serde(deserialize_with = "读取工作台选择")]
    workbench: Option<WorkbenchSelection>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: ThemePreference::default(),
            language: LanguagePreference::default(),
            project_root: None,
            new_chat_permission: 默认新会话权限,
            workbench: None,
        }
    }
}

pub struct Appearance {
    path: PathBuf,
    preferences: Mutex<Preferences>,
    写入: Mutex<()>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeState {
    preference: ThemePreference,
    default_preference: ThemePreference,
    effective: &'static str,
    language: LanguagePreference,
    default_language: LanguagePreference,
    locale: &'static str,
    project_root: Option<PathBuf>,
    project_root_is_default: bool,
    new_chat_permission: 个人助理权限,
    default_new_chat_permission: 个人助理权限,
}

pub(crate) fn 项目根目录显示路径(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if let Some(Component::Prefix(prefix)) = path.components().next() {
            let display = path.as_os_str().to_string_lossy();
            match prefix.kind() {
                Prefix::VerbatimDisk(_) => {
                    if let Some(rest) = display.strip_prefix(r"\\?\") {
                        return PathBuf::from(rest);
                    }
                }
                Prefix::VerbatimUNC(..) => {
                    if let Some(rest) = display.strip_prefix(r"\\?\UNC\") {
                        return PathBuf::from(format!(r"\\{rest}"));
                    }
                }
                _ => {}
            }
        }
    }
    path
}

impl Appearance {
    pub fn load(directory: &Path, legacy: Option<&Path>) -> io::Result<Self> {
        let filename = "desktop-appearance.json";
        let path = directory.join(filename);
        let content = fs::read(&path).or_else(|error| {
            if error.kind() == io::ErrorKind::NotFound
                && let Some(legacy) = legacy
            {
                return fs::read(legacy.join(filename));
            }
            Err(error)
        });
        let preferences = match content {
            Ok(content) => serde_json::from_slice(&content).map_err(io::Error::other)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Preferences::default(),
            Err(error) => return Err(error),
        };
        Ok(Self {
            path,
            preferences: Mutex::new(preferences),
            写入: Mutex::new(()),
        })
    }

    pub fn apply(&self, app: &AppHandle) -> io::Result<()> {
        let preferences = self
            .preferences
            .lock()
            .map_err(|_| io::Error::other("appearance unavailable"))?;
        app.set_theme(preferences.theme.native());
        Ok(())
    }

    pub fn project_root(&self) -> Result<Option<PathBuf>, &'static str> {
        self.preferences
            .lock()
            .map(|preferences| preferences.project_root.clone())
            .map_err(|_| "appearance_unavailable")
    }

    fn save(&self, preferences: &Preferences) -> io::Result<()> {
        let temporary = self
            .path
            .with_extension(format!("{}.tmp", std::process::id()));
        let content = serde_json::to_vec(preferences).map_err(io::Error::other)?;
        let mut file = fs::File::create(&temporary)?;
        let result = file.write_all(&content).and_then(|()| file.sync_all());
        drop(file);
        let result = result.and_then(|()| fs::rename(&temporary, &self.path));
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        result
    }

    fn 偏好快照(&self) -> Result<Preferences, &'static str> {
        self.preferences
            .lock()
            .map(|值| 值.clone())
            .map_err(|_| "appearance_unavailable")
    }

    fn 更新偏好(&self, 修改: impl FnOnce(&mut Preferences)) -> Result<(), &'static str> {
        let _许可 = self.写入.lock().map_err(|_| "appearance_unavailable")?;
        let mut 更新 = self.偏好快照()?;
        修改(&mut 更新);
        self.save(&更新).map_err(|_| "appearance_save_failed")?;
        *self
            .preferences
            .lock()
            .map_err(|_| "appearance_unavailable")? = 更新;
        Ok(())
    }

    pub(crate) fn 新会话权限(&self) -> Result<个人助理权限, &'static str> {
        Ok(self.偏好快照()?.new_chat_permission)
    }

    pub(crate) fn workbench(&self) -> Result<Option<WorkbenchSelection>, &'static str> {
        Ok(self.偏好快照()?.workbench)
    }
}

#[tauri::command]
pub(crate) async fn save_workbench_selection(
    window: WebviewWindow,
    selection: WorkbenchSelection,
    lifecycle: tauri::State<'_, crate::desktop_lifecycle::生命周期>,
) -> Result<(), &'static str> {
    crate::attachments::check_window(&window)?;
    if !selection.有效() {
        return Err("invalid_workbench_selection");
    }
    let _permit = lifecycle.接收命令()?;
    let app = window.app_handle().clone();
    tokio::task::spawn_blocking(move || {
        app.state::<Appearance>().更新偏好(|preferences| preferences.workbench = Some(selection))
    })
    .await
    .map_err(|_| "appearance_unavailable")?
}

#[cfg(target_os = "linux")]
fn system_theme(_window: &WebviewWindow) -> Option<Theme> {
    use dbus::{arg::Variant, blocking::Connection};
    let connection = Connection::new_session().ok()?;
    let proxy = connection.with_proxy(
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        std::time::Duration::from_millis(500),
    );
    let (Variant(Variant(scheme)),): (Variant<Variant<u32>>,) = proxy
        .method_call(
            "org.freedesktop.portal.Settings",
            "Read",
            ("org.freedesktop.appearance", "color-scheme"),
        )
        .ok()?;
    match scheme {
        1 => Some(Theme::Dark),
        2 => Some(Theme::Light),
        _ => None,
    }
}

#[cfg(not(target_os = "linux"))]
fn system_theme(window: &WebviewWindow) -> Option<Theme> {
    window.theme().ok()
}

#[tauri::command]
pub async fn theme_state(
    window: WebviewWindow,
    state: tauri::State<'_, Appearance>,
    system_locale: String,
) -> Result<ThemeState, &'static str> {
    let preferences = state
        .preferences
        .lock()
        .map_err(|_| "appearance_unavailable")?
        .clone();
    let preference = preferences.theme;
    let actual = if let Some(theme) = preference.native() {
        Some(theme)
    } else {
        tokio::task::spawn_blocking(move || system_theme(&window))
            .await
            .map_err(|_| "appearance_unavailable")?
    };
    Ok(ThemeState {
        preference,
        default_preference: ThemePreference::default(),
        language: preferences.language,
        default_language: LanguagePreference::default(),
        locale: preferences.language.locale(&system_locale),
        new_chat_permission: preferences.new_chat_permission,
        default_new_chat_permission: 默认新会话权限,
        project_root_is_default: preferences.project_root.is_none(),
        project_root: preferences
            .project_root
            .or_else(|| twinny_core::project_directory::默认项目根目录().ok())
            .map(项目根目录显示路径),
        effective: if actual == Some(Theme::Light) {
            "light"
        } else {
            "dark"
        },
    })
}

#[tauri::command]
pub async fn set_new_chat_permission(
    app: AppHandle,
    window: WebviewWindow,
    permission: 个人助理权限,
) -> Result<(), &'static str> {
    super::attachments::check_window(&window)?;
    let writer = app.clone();
    tokio::task::spawn_blocking(move || {
        writer
            .state::<Appearance>()
            .更新偏好(|preferences| preferences.new_chat_permission = permission)
    })
    .await
    .map_err(|_| "appearance_unavailable")??;
    app.emit(CHANGE_EVENT, ())
        .map_err(|_| "appearance_update_unavailable")
}

#[tauri::command]
pub async fn set_project_root(
    app: AppHandle,
    window: WebviewWindow,
    title: Option<String>,
) -> Result<(), &'static str> {
    super::attachments::check_window(&window)?;
    let directory = match title {
        Some(title) => {
            let Some(directory) = super::select_directory(window, title).await? else {
                return Ok(());
            };
            let assistant =
                个人助理目录::独立配置域(&app.state::<crate::运行域>().配置域目录).工作目录;
            tokio::task::spawn_blocking(move || {
                twinny_core::project_directory::核验项目根与助理隔离(
                    &directory, &assistant,
                )?;
                Ok::<_, io::Error>(directory)
            })
            .await
            .map_err(|_| "working_directory_unavailable")?
            .map(Some)
            .map_err(super::directory_error)?
        }
        None => None,
    };
    let 写入应用 = app.clone();
    tokio::task::spawn_blocking(move || {
        写入应用
            .state::<Appearance>()
            .更新偏好(|偏好| 偏好.project_root = directory)
    })
    .await
    .map_err(|_| "appearance_unavailable")??;
    app.emit(CHANGE_EVENT, ())
        .map_err(|_| "appearance_update_unavailable")
}

#[tauri::command]
pub async fn set_language_preference(
    app: AppHandle,
    window: WebviewWindow,
    language: LanguagePreference,
) -> Result<(), &'static str> {
    super::attachments::check_window(&window)?;
    let 写入应用 = app.clone();
    tokio::task::spawn_blocking(move || {
        写入应用
            .state::<Appearance>()
            .更新偏好(|偏好| 偏好.language = language)
    })
    .await
    .map_err(|_| "appearance_unavailable")??;
    app.emit(CHANGE_EVENT, ())
        .map_err(|_| "appearance_update_unavailable")
}

#[tauri::command]
pub async fn set_theme_preference(
    app: AppHandle,
    window: WebviewWindow,
    state: tauri::State<'_, Appearance>,
    preference: ThemePreference,
) -> Result<(), &'static str> {
    super::attachments::check_window(&window)?;
    let 写入应用 = app.clone();
    tokio::task::spawn_blocking(move || {
        写入应用
            .state::<Appearance>()
            .更新偏好(|偏好| 偏好.theme = preference)
    })
    .await
    .map_err(|_| "appearance_unavailable")??;
    state.apply(&app).map_err(|_| "appearance_unavailable")?;
    app.emit(CHANGE_EVENT, ())
        .map_err(|_| "appearance_update_unavailable")
}

#[tauri::command]
pub fn show_ready_window(window: WebviewWindow) -> Result<(), &'static str> {
    super::attachments::check_window(&window)?;
    crate::window_layout::居中显示(&window, None).map_err(|_| "window_unavailable")?;
    #[cfg(windows)]
    crate::launch_intent::工作台就绪(window.app_handle());
    Ok(())
}

pub fn window_event(window: &tauri::Window, event: &WindowEvent) {
    if matches!(event, WindowEvent::ThemeChanged(_)) && window.label() == "main" {
        let _ = window.app_handle().emit(CHANGE_EVENT, ());
    }
}

#[cfg(test)]
mod tests {
    use super::{
        LanguagePreference, Preferences, ThemePreference, WorkbenchSelection, 个人助理权限, 默认新会话权限
    };

    #[test]
    fn 工作台选择保留原会话且无效记录不阻止加载设置() {
        let value = serde_json::json!({
            "scope": {"mode": "personalAssistant"}, "session": "original-thread",
            "archived": true, "surface": "session"
        });
        let selection: WorkbenchSelection = serde_json::from_value(value.clone()).unwrap();
        assert!(selection.有效());
        let loaded: Preferences = serde_json::from_value(serde_json::json!({"workbench": value})).unwrap();
        let reopened: Preferences = serde_json::from_slice(&serde_json::to_vec(&loaded).unwrap()).unwrap();
        assert_eq!(reopened.workbench, Some(selection));

        let damaged: Preferences = serde_json::from_value(serde_json::json!({
            "theme": "dark",
            "workbench": {"scope": null, "session": "orphan", "archived": false, "surface": "session"}
        })).unwrap();
        assert!(damaged.workbench.is_none());
        assert_eq!(damaged.theme, ThemePreference::Dark);
    }

    #[test]
    fn 旧外观配置保留主题并继承系统语言() {
        let preferences: Preferences = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert_eq!(preferences.theme, ThemePreference::Light);
        assert_eq!(preferences.language, LanguagePreference::System);
        assert_eq!(preferences.new_chat_permission, 默认新会话权限);
        assert!(preferences.workbench.is_none());
        for (json, expected) in [
            (r#"{"new_chat_permission":null}"#, 默认新会话权限),
            (r#"{"new_chat_permission":"readOnly"}"#, 个人助理权限::只读),
        ] {
            let 配置: Preferences = serde_json::from_str(json).unwrap();
            assert_eq!(配置.new_chat_permission, expected);
        }
        assert_eq!(preferences.language.locale("zh-Hans-SG"), "zh-CN");
        assert_eq!(preferences.language.locale("zh-Hant-TW"), "en-US");
        assert_eq!(preferences.language.locale("ja-JP"), "en-US");
        assert_eq!(LanguagePreference::Chinese.locale("en-GB"), "zh-CN");
        assert_eq!(LanguagePreference::English.locale("zh-CN"), "en-US");
    }
}
