use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle, Emitter, Manager, Theme, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    WindowEvent,
};

pub const SETTINGS_WINDOW: &str = "settings";
const CHANGE_EVENT: &str = "twinny:appearance-changed";
const WIDTH: f64 = 900.0;
const HEIGHT: f64 = 680.0;
const MIN_WIDTH: f64 = 400.0;
const MIN_HEIGHT: f64 = 360.0;

fn 记录设置耗时(阶段: &str, 时间戳: f64) {
    let Some(日志) = std::env::var_os("TWINNY_SETTINGS_TIMING") else {
        return;
    };
    if let Ok(mut 文件) = fs::OpenOptions::new().create(true).append(true).open(日志) {
        let _ = writeln!(文件, "{时间戳:.3} {阶段}");
    }
}

fn 设置耗时(阶段: &str) {
    let 时间戳 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        * 1000.0;
    记录设置耗时(阶段, 时间戳);
}

#[tauri::command]
pub fn record_settings_timing(window: WebviewWindow, stage: String, timestamp: f64) {
    if matches!(window.label(), "main" | SETTINGS_WINDOW)
        && timestamp.is_finite()
        && matches!(
            stage.as_str(),
            "settings-click"
                | "settings-feedback"
                | "settings-renderer"
                | "appearance-request"
                | "appearance-ready"
                | "settings-font-ready"
                | "settings-paint"
                | "category-click"
                | "category-paint"
        )
    {
        记录设置耗时(&stage, timestamp);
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

#[derive(Clone, Copy, Deserialize, Serialize)]
struct Geometry {
    width: f64,
    height: f64,
}

impl Geometry {
    fn valid_size(self) -> bool {
        (MIN_WIDTH..=1800.0).contains(&self.width) && (MIN_HEIGHT..=1400.0).contains(&self.height)
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct Preferences {
    theme: ThemePreference,
    language: LanguagePreference,
    geometry: Option<Geometry>,
    project_root: Option<PathBuf>,
}

pub struct Appearance {
    path: PathBuf,
    preferences: Mutex<Preferences>,
    写入: Mutex<()>,
    settings_creation: Mutex<()>,
    settings_ready: AtomicBool,
    settings_requested: AtomicBool,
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
}

impl Appearance {
    pub fn load(directory: &Path) -> io::Result<Self> {
        let path = directory.join("desktop-appearance.json");
        let preferences = match fs::read(&path) {
            Ok(content) => serde_json::from_slice(&content).map_err(io::Error::other)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Preferences::default(),
            Err(error) => return Err(error),
        };
        Ok(Self {
            path,
            preferences: Mutex::new(preferences),
            写入: Mutex::new(()),
            settings_creation: Mutex::new(()),
            settings_ready: AtomicBool::new(false),
            settings_requested: AtomicBool::new(false),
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

    fn 记住窗口尺寸(window: &WebviewWindow) -> tauri::Result<()> {
        if window.is_minimized()? || window.is_maximized()? || window.is_fullscreen()? {
            return Ok(());
        }
        let size = window
            .inner_size()?
            .to_logical::<f64>(window.scale_factor()?);
        let 尺寸 = Geometry {
            width: size.width,
            height: size.height,
        };
        if 尺寸.valid_size() {
            let app = window.app_handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                let _ = app
                    .state::<Appearance>()
                    .更新偏好(|偏好| 偏好.geometry = Some(尺寸));
            });
        }
        Ok(())
    }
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
        project_root_is_default: preferences.project_root.is_none(),
        project_root: preferences
            .project_root
            .or_else(|| twinny_core::project_directory::默认项目根目录().ok()),
        effective: if actual == Some(Theme::Light) {
            "light"
        } else {
            "dark"
        },
    })
}

#[tauri::command]
pub async fn set_project_root(
    app: AppHandle,
    window: WebviewWindow,
    title: Option<String>,
) -> Result<(), &'static str> {
    if window.label() != SETTINGS_WINDOW {
        return Err("invalid_window");
    }
    let directory = match title {
        Some(title) => {
            let Some(directory) = super::select_directory(window, title).await? else {
                return Ok(());
            };
            tokio::task::spawn_blocking(move || {
                twinny_core::project_directory::核验项目根目录(&directory)?;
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
    system_locale: String,
) -> Result<(), &'static str> {
    if window.label() != SETTINGS_WINDOW {
        return Err("invalid_window");
    }
    let 写入应用 = app.clone();
    tokio::task::spawn_blocking(move || {
        写入应用
            .state::<Appearance>()
            .更新偏好(|偏好| 偏好.language = language)
    })
    .await
    .map_err(|_| "appearance_unavailable")??;
    let result = app
        .emit(CHANGE_EVENT, ())
        .map_err(|_| "appearance_update_unavailable");
    let title =
        settings_title(language.locale(&system_locale)).map_err(|_| "window_unavailable")?;
    window.set_title(&title).map_err(|_| "window_unavailable")?;
    result
}

#[tauri::command]
pub async fn set_theme_preference(
    app: AppHandle,
    window: WebviewWindow,
    state: tauri::State<'_, Appearance>,
    preference: ThemePreference,
) -> Result<(), &'static str> {
    if window.label() != SETTINGS_WINDOW {
        return Err("invalid_window");
    }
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
    let app = window.app_handle();
    match window.label() {
        SETTINGS_WINDOW => {
            let state = app.state::<Appearance>();
            state.settings_ready.store(true, Ordering::Release);
            显示设置(&window)
        }
        "main" => {
            crate::window_layout::居中显示(&window, None).map_err(|_| "window_unavailable")?;
            #[cfg(windows)]
            crate::launch_intent::工作台就绪(app);
            Ok(())
        }
        _ => Err("invalid_window"),
    }
}

fn 显示设置(window: &WebviewWindow) -> Result<(), &'static str> {
    let app = window.app_handle();
    let state = app.state::<Appearance>();
    if !state.settings_ready.load(Ordering::Acquire)
        || !state.settings_requested.swap(false, Ordering::AcqRel)
    {
        return Ok(());
    }
    let parent = app.get_webview_window("main");
    crate::window_layout::居中显示(window, parent.as_ref()).map_err(|_| "window_unavailable")?;
    window.unminimize().map_err(|_| "window_unavailable")?;
    window.set_focus().map_err(|_| "window_unavailable")?;
    设置耗时("settings-shown");
    let _ = window.emit("twinny:settings-shown", ());
    Ok(())
}

fn settings_title(locale: &str) -> Result<String, Box<dyn std::error::Error>> {
    let labels: serde_json::Value = serde_json::from_str(include_str!("../../src/messages.json"))?;
    let language = if locale == "zh-CN" { "zh-CN" } else { "en-US" };
    Ok(labels[language]["settings"]
        .as_str()
        .ok_or_else(|| io::Error::other("missing settings label"))?
        .to_owned())
}

fn 准备设置(
    app: &AppHandle,
    locale: &str,
    显示: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    if 显示 {
        设置耗时("settings-host-request");
    }
    let appearance = app.state::<Appearance>();
    let _creation = appearance
        .settings_creation
        .lock()
        .map_err(|_| io::Error::other("settings window unavailable"))?;
    if 显示 {
        appearance.settings_requested.store(true, Ordering::Release);
    }
    if let Some(window) = app.get_webview_window(SETTINGS_WINDOW) {
        return 显示设置(&window).map_err(|错误| io::Error::other(错误).into());
    }
    设置耗时("settings-create-start");
    let title = settings_title(locale)?;
    let preferences = appearance.偏好快照().map_err(io::Error::other)?;
    let geometry = preferences
        .geometry
        .filter(|geometry| geometry.valid_size());
    let parent = app.get_webview_window("main");
    let initial_theme = preferences
        .theme
        .native()
        .or_else(|| parent.as_ref().and_then(|window| window.theme().ok()));
    let 主题名 = if initial_theme == Some(Theme::Light) {
        "light"
    } else {
        "dark"
    };
    appearance.settings_ready.store(false, Ordering::Release);
    let builder = WebviewWindowBuilder::new(app, SETTINGS_WINDOW, WebviewUrl::App("index.html#settings".into()))
        .title(title)
        .inner_size(geometry.map_or(WIDTH, |geometry| geometry.width), geometry.map_or(HEIGHT, |geometry| geometry.height))
        .min_inner_size(MIN_WIDTH, MIN_HEIGHT)
        .prevent_overflow()
        .focused(false)
        .visible(false)
        .initialization_script(format!(
            "document.addEventListener('DOMContentLoaded', () => {{ document.documentElement.dataset.theme = '{主题名}'; document.documentElement.lang = '{locale}'; }}, {{ once: true }});"
        ))
        .theme(preferences.theme.native());
    crate::window_layout::和父窗口关联(builder, parent.as_ref())?.build()?;
    设置耗时("settings-create-finished");
    Ok(())
}

pub(crate) fn open_settings_window(app: &AppHandle, locale: &str) {
    let app = app.clone();
    let locale = 安全语言(locale);
    tauri::async_runtime::spawn_blocking(move || {
        if 准备设置(&app, locale, true).is_err() {
            let _ = app.emit_to("main", "twinny:native-menu", "settings-unavailable");
        }
    });
}

fn 安全语言(locale: &str) -> &'static str {
    if locale == "zh-CN" { "zh-CN" } else { "en-US" }
}

#[tauri::command]
pub async fn prepare_settings(
    app: AppHandle,
    window: WebviewWindow,
    locale: String,
) -> Result<(), &'static str> {
    super::attachments::check_window(&window)?;
    tokio::task::spawn_blocking(move || {
        准备设置(&app, 安全语言(&locale), false).map_err(|_| "settings_window_unavailable")
    })
    .await
    .map_err(|_| "settings_window_unavailable")?
}

#[tauri::command]
pub async fn open_settings(
    app: AppHandle,
    window: WebviewWindow,
    locale: String,
) -> Result<(), &'static str> {
    super::attachments::check_window(&window)?;
    tokio::task::spawn_blocking(move || {
        准备设置(&app, 安全语言(&locale), true).map_err(|_| "settings_window_unavailable")
    })
    .await
    .map_err(|_| "settings_window_unavailable")?
}

pub fn window_event(window: &tauri::Window, event: &WindowEvent) {
    match event {
        WindowEvent::CloseRequested { api, .. } if window.label() == SETTINGS_WINDOW => {
            if let Some(settings) = window.app_handle().get_webview_window(SETTINGS_WINDOW) {
                let _ = Appearance::记住窗口尺寸(&settings);
                if settings.hide().is_ok() {
                    api.prevent_close();
                }
            }
        }
        WindowEvent::ThemeChanged(_) if window.label() == "main" => {
            let _ = window.app_handle().emit(CHANGE_EVENT, ());
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::{LanguagePreference, Preferences, ThemePreference};

    #[test]
    fn 旧外观配置保留主题并继承系统语言() {
        let preferences: Preferences = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert_eq!(preferences.theme, ThemePreference::Light);
        assert_eq!(preferences.language, LanguagePreference::System);
        assert_eq!(preferences.language.locale("zh-Hans-SG"), "zh-CN");
        assert_eq!(preferences.language.locale("zh-Hant-TW"), "en-US");
        assert_eq!(preferences.language.locale("ja-JP"), "en-US");
        assert_eq!(LanguagePreference::Chinese.locale("en-GB"), "zh-CN");
        assert_eq!(LanguagePreference::English.locale("zh-CN"), "en-US");
    }
}
