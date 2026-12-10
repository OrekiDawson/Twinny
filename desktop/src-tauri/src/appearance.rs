use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, Theme, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};

pub const SETTINGS_WINDOW: &str = "settings";
const CHANGE_EVENT: &str = "twinny:appearance-changed";
const WIDTH: f64 = 900.0;
const HEIGHT: f64 = 680.0;
const MIN_WIDTH: f64 = 400.0;
const MIN_HEIGHT: f64 = 360.0;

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
    position: Option<(i32, i32)>,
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
    settings_creation: Mutex<()>,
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
            settings_creation: Mutex::new(()),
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

    fn remember_geometry(&self, window: &WebviewWindow) -> Result<(), Box<dyn std::error::Error>> {
        if window.is_minimized()? || window.is_maximized()? || window.is_fullscreen()? {
            return Ok(());
        }
        let size = window
            .inner_size()?
            .to_logical::<f64>(window.scale_factor()?);
        let position = if cfg!(target_os = "linux") {
            None
        } else {
            window
                .outer_position()
                .ok()
                .map(|position| (position.x, position.y))
        };
        let geometry = Geometry {
            width: size.width,
            height: size.height,
            position,
        };
        if geometry.valid_size() {
            let mut preferences = self
                .preferences
                .lock()
                .map_err(|_| io::Error::other("appearance unavailable"))?;
            let updated = Preferences {
                geometry: Some(geometry),
                ..preferences.clone()
            };
            self.save(&updated)?;
            *preferences = updated;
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
    state: tauri::State<'_, Appearance>,
    title: Option<String>,
) -> Result<(), &'static str> {
    if window.label() != SETTINGS_WINDOW {
        return Err("invalid_window");
    }
    let directory = match title {
        Some(title) => {
            let Some(directory) = super::file_dialog::directory(window, &title).await? else {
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
    {
        let mut preferences = state
            .preferences
            .lock()
            .map_err(|_| "appearance_unavailable")?;
        let updated = Preferences {
            project_root: directory,
            ..preferences.clone()
        };
        state.save(&updated).map_err(|_| "appearance_save_failed")?;
        *preferences = updated;
    }
    app.emit(CHANGE_EVENT, ())
        .map_err(|_| "appearance_update_unavailable")
}

#[tauri::command]
pub fn set_language_preference(
    app: AppHandle,
    window: WebviewWindow,
    state: tauri::State<'_, Appearance>,
    language: LanguagePreference,
    system_locale: String,
) -> Result<(), &'static str> {
    if window.label() != SETTINGS_WINDOW {
        return Err("invalid_window");
    }
    {
        let mut preferences = state
            .preferences
            .lock()
            .map_err(|_| "appearance_unavailable")?;
        if preferences.language != language {
            let updated = Preferences {
                language,
                ..preferences.clone()
            };
            state.save(&updated).map_err(|_| "appearance_save_failed")?;
            *preferences = updated;
        }
    }
    let result = app
        .emit(CHANGE_EVENT, ())
        .map_err(|_| "appearance_update_unavailable");
    let title =
        settings_title(language.locale(&system_locale)).map_err(|_| "window_unavailable")?;
    window.set_title(&title).map_err(|_| "window_unavailable")?;
    result
}

#[tauri::command]
pub fn set_theme_preference(
    app: AppHandle,
    window: WebviewWindow,
    state: tauri::State<'_, Appearance>,
    preference: ThemePreference,
) -> Result<(), &'static str> {
    if window.label() != SETTINGS_WINDOW {
        return Err("invalid_window");
    }
    {
        let mut preferences = state
            .preferences
            .lock()
            .map_err(|_| "appearance_unavailable")?;
        if preferences.theme != preference {
            let updated = Preferences {
                theme: preference,
                ..preferences.clone()
            };
            state.save(&updated).map_err(|_| "appearance_save_failed")?;
            *preferences = updated;
        }
    }
    state.apply(&app).map_err(|_| "appearance_unavailable")?;
    app.emit(CHANGE_EVENT, ())
        .map_err(|_| "appearance_update_unavailable")
}

#[tauri::command]
pub fn show_ready_window(window: WebviewWindow) -> Result<(), &'static str> {
    if !matches!(window.label(), "main" | SETTINGS_WINDOW) {
        return Err("invalid_window");
    }
    window.show().map_err(|_| "window_unavailable")?;
    #[cfg(windows)]
    if window.label() == "main" {
        crate::launch_intent::工作台就绪(window.app_handle());
    }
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

pub(crate) fn open_settings_window(app: &AppHandle, locale: &str) -> Result<(), Box<dyn std::error::Error>> {
    let appearance = app.state::<Appearance>();
    let _creation = appearance
        .settings_creation
        .lock()
        .map_err(|_| io::Error::other("settings window unavailable"))?;
    if let Some(window) = app.get_webview_window(SETTINGS_WINDOW) {
        if window.is_visible()? {
            window.unminimize()?;
            window.set_focus()?;
        }
        return Ok(());
    }

    let title = settings_title(locale)?;
    let preferences = appearance
        .preferences
        .lock()
        .map_err(|_| io::Error::other("appearance unavailable"))?
        .clone();
    let geometry = preferences
        .geometry
        .filter(|geometry| geometry.valid_size());
    let window = WebviewWindowBuilder::new(
        app,
        SETTINGS_WINDOW,
        WebviewUrl::App("index.html#settings".into()),
    )
    .title(title)
    .inner_size(
        geometry.map_or(WIDTH, |geometry| geometry.width),
        geometry.map_or(HEIGHT, |geometry| geometry.height),
    )
    .min_inner_size(MIN_WIDTH, MIN_HEIGHT)
    .prevent_overflow()
    .focused(false)
    .visible(false)
    .theme(preferences.theme.native())
    .build()?;
    if !cfg!(target_os = "linux")
        && let Some((x, y)) = geometry.and_then(|geometry| geometry.position)
        && window.available_monitors()?.iter().any(|monitor| {
            let area = monitor.work_area();
            let left = i64::from(area.position.x);
            let top = i64::from(area.position.y);
            let x = i64::from(x);
            let y = i64::from(y);
            (left..left + i64::from(area.size.width).saturating_sub(160)).contains(&x)
                && (top..top + i64::from(area.size.height).saturating_sub(100)).contains(&y)
        })
    {
        let _ = window.set_position(PhysicalPosition::new(x, y));
    }
    Ok(())
}

#[tauri::command]
pub async fn open_settings(app: AppHandle, locale: String) -> Result<(), &'static str> {
    // WebView2 会在主线程回调中创建窗口时发生死锁。
    tokio::task::spawn_blocking(move || {
        open_settings_window(&app, &locale).map_err(|_| "settings_window_unavailable")
    })
    .await
    .map_err(|_| "settings_window_unavailable")?
}

pub fn window_event(window: &tauri::Window, event: &WindowEvent) {
    match event {
        WindowEvent::CloseRequested { .. } if window.label() == SETTINGS_WINDOW => {
            let app = window.app_handle();
            if let Some(settings) = app.get_webview_window(SETTINGS_WINDOW) {
                let _ = app.state::<Appearance>().remember_geometry(&settings);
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
