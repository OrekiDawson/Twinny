use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use serde::Deserialize;
#[cfg(windows)]
use tauri::Manager;
use tauri::{AppHandle, State, WebviewWindow};

#[derive(Default)]
pub struct WindowChrome {
    enabled: AtomicBool,
    layout: Arc<Mutex<TitleBarLayout>>,
}

impl WindowChrome {
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }
}

#[derive(Clone, Copy, Default, Deserialize)]
pub struct TitleBarLayout {
    drag: Rect,
    maximize: Rect,
}

#[derive(Clone, Copy, Default, Deserialize)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl Rect {
    #[cfg(windows)]
    fn contains(self, x: i32, y: i32) -> bool {
        self.left <= x && x < self.right && self.top <= y && y < self.bottom
    }

    fn valid(self) -> bool {
        (0..=32768).contains(&self.left)
            && (0..=512).contains(&self.top)
            && (self.left..=32768).contains(&self.right)
            && (self.top..=512).contains(&self.bottom)
    }
}

pub fn install(app: &AppHandle) {
    #[cfg(windows)]
    {
        if let Some(window) = app.get_webview_window("main") {
            let chrome = app.state::<WindowChrome>();
            if windows::install(&window, chrome.layout.clone()) {
                chrome.enabled.store(true, Ordering::Release);
            }
        }
    }
    #[cfg(not(windows))]
    let _ = app;
}

#[tauri::command]
pub fn update_title_bar(
    window: WebviewWindow,
    chrome: State<'_, WindowChrome>,
    layout: TitleBarLayout,
) -> Result<(), &'static str> {
    if window.label() != "main"
        || !chrome.enabled()
        || !layout.drag.valid()
        || !layout.maximize.valid()
    {
        return Err("title_bar_unavailable");
    }
    *chrome.layout.lock().map_err(|_| "title_bar_unavailable")? = layout;
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WindowAction {
    Minimize,
    ToggleMaximize,
    Close,
    IsMaximized,
}

#[tauri::command]
pub fn title_bar_action(
    window: WebviewWindow,
    chrome: State<'_, WindowChrome>,
    action: WindowAction,
) -> Result<bool, &'static str> {
    if window.label() != "main" || !chrome.enabled() {
        return Err("title_bar_unavailable");
    }
    let result = match action {
        WindowAction::Minimize => window.minimize(),
        WindowAction::ToggleMaximize if window.is_maximized().unwrap_or_default() => {
            window.unmaximize()
        }
        WindowAction::ToggleMaximize => window.maximize(),
        WindowAction::Close => window.close(),
        WindowAction::IsMaximized => {
            return window.is_maximized().map_err(|_| "title_bar_unavailable");
        }
    };
    result.map_err(|_| "title_bar_unavailable")?;
    Ok(true)
}

#[cfg(windows)]
mod windows {
    use super::*;
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        Graphics::Gdi::ScreenToClient,
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{HTCAPTION, HTCLIENT, HTMAXBUTTON, WM_NCDESTROY, WM_NCHITTEST},
        },
    };

    const SUBCLASS: usize = 1;

    pub(super) fn install(window: &WebviewWindow, layout: Arc<Mutex<TitleBarLayout>>) -> bool {
        let Ok(hwnd) = window.hwnd() else {
            return false;
        };
        let layout = Arc::into_raw(layout);
        // SAFETY: Setup runs on the window thread. The reference stays alive
        // until the subclass is removed, including on HWND destruction.
        if unsafe { SetWindowSubclass(hwnd.0, Some(hit_test), SUBCLASS, layout as usize) } == 0 {
            unsafe {
                drop(Arc::from_raw(layout));
            }
            return false;
        }
        if window.set_decorations(false).is_err() {
            // SAFETY: This is the same window, callback and reference just registered.
            if unsafe { RemoveWindowSubclass(hwnd.0, Some(hit_test), SUBCLASS) } != 0 {
                unsafe {
                    drop(Arc::from_raw(layout));
                }
            }
            return false;
        }
        true
    }

    unsafe extern "system" fn hit_test(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        id: usize,
        reference: usize,
    ) -> LRESULT {
        if message == WM_NCDESTROY {
            // SAFETY: A subclass owns this Arc reference until it receives
            // WM_NCDESTROY. Removal happens before releasing the reference.
            unsafe {
                RemoveWindowSubclass(window, Some(hit_test), id);
                drop(Arc::from_raw(reference as *const Mutex<TitleBarLayout>));
                return DefSubclassProc(window, message, wparam, lparam);
            }
        }

        // SAFETY: Forward the original message to the native window procedure.
        let native = unsafe { DefSubclassProc(window, message, wparam, lparam) };
        if message != WM_NCHITTEST || native != HTCLIENT as LRESULT {
            return native;
        }

        let mut point = POINT {
            x: (lparam as i16).into(),
            y: ((lparam >> 16) as i16).into(),
        };
        // SAFETY: The callback owns a live reference; point is writable.
        if unsafe { ScreenToClient(window, &mut point) } == 0 {
            return native;
        }
        let layout = unsafe { &*(reference as *const Mutex<TitleBarLayout>) };
        let Ok(layout) = layout.lock() else {
            return native;
        };
        if layout.maximize.contains(point.x, point.y) {
            return HTMAXBUTTON as LRESULT;
        }
        if layout.drag.contains(point.x, point.y) {
            return HTCAPTION as LRESULT;
        }
        native
    }
}
