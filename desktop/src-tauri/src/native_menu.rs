use tauri::menu::{MenuBuilder, MenuItemBuilder, SubmenuBuilder};
use tauri::{AppHandle, Emitter, Manager};

const SETTINGS: &str = "settings";
const ABOUT: &str = "about";
const QUIT: &str = "quit";
const OPEN_PROJECT: &str = "open-project";
const MENU_EVENT: &str = "twinny:native-menu";

pub fn uses_workbench_menu(chrome: &crate::window_chrome::WindowChrome) -> bool {
    cfg!(target_os = "linux") || chrome.enabled()
}

pub fn install(app: &AppHandle, locale: &str) -> Result<(), Box<dyn std::error::Error>> {
    let messages: serde_json::Value =
        serde_json::from_str(include_str!("../../src/messages.json"))?;
    let labels = &messages[locale]["nativeMenu"];
    let label = |key: &str| {
        labels[key]
            .as_str()
            .ok_or_else(|| std::io::Error::other("missing native menu label"))
    };
    #[cfg(windows)]
    crate::desktop_lifecycle::安装托盘(app, &messages[locale])?;
    if uses_workbench_menu(&app.state::<crate::window_chrome::WindowChrome>()) {
        return Ok(());
    }
    let settings = MenuItemBuilder::with_id(SETTINGS, label("settings")?)
        .accelerator("CmdOrCtrl+,")
        .build(app)?;
    let open_project = MenuItemBuilder::with_id(OPEN_PROJECT, label("openProject")?)
        .accelerator("CmdOrCtrl+O")
        .build(app)?;
    let about = MenuItemBuilder::with_id(ABOUT, label("about")?).build(app)?;
    let quit = MenuItemBuilder::with_id(QUIT, label("quit")?)
        .accelerator("CmdOrCtrl+Q")
        .build(app)?;
    if !cfg!(target_os = "macos") {
        let file = SubmenuBuilder::new(app, label("file")?)
            .items(&[&open_project, &settings])
            .separator()
            .item(&quit)
            .build()?;
        let help = SubmenuBuilder::new(app, label("help")?)
            .item(&about)
            .build()?;
        let menu = MenuBuilder::new(app).items(&[&file, &help]).build()?;
        app.get_webview_window("main").ok_or_else(|| std::io::Error::other("main window unavailable"))?.set_menu(menu)?;
        return Ok(());
    }
    let application = SubmenuBuilder::new(app, "Twinny")
        .item(&about)
        .separator()
        .item(&settings)
        .separator()
        .hide_with_text(label("hide")?)
        .item(&quit)
        .build()?;
    let file = SubmenuBuilder::new(app, label("file")?)
        .item(&open_project)
        .separator()
        .close_window_with_text(label("close")?)
        .build()?;
    let edit = SubmenuBuilder::new(app, label("edit")?)
        .undo_with_text(label("undo")?)
        .redo_with_text(label("redo")?)
        .separator()
        .cut_with_text(label("cut")?)
        .copy_with_text(label("copy")?)
        .paste_with_text(label("paste")?)
        .select_all_with_text(label("selectAll")?)
        .build()?;
    let view = SubmenuBuilder::new(app, label("view")?)
        .fullscreen_with_text(label("fullScreen")?)
        .build()?;
    let window = SubmenuBuilder::new(app, label("window")?)
        .minimize_with_text(label("minimize")?)
        .bring_all_to_front_with_text(label("bringAll")?)
        .build()?;
    let menu = MenuBuilder::new(app)
        .items(&[&application, &file, &edit, &view, &window])
        .build()?;
    app.set_menu(menu)?;
    #[cfg(target_os = "macos")]
    window.set_as_windows_menu_for_nsapp()?;
    Ok(())
}

pub fn dispatch(app: &AppHandle, id: &str) {
    #[cfg(windows)]
    if id.starts_with("tray-") {
        crate::desktop_lifecycle::处理托盘命令(app, id);
        return;
    }
    if id == QUIT {
        crate::desktop_lifecycle::请求退出(app);
        return;
    }
    if !matches!(id, SETTINGS | OPEN_PROJECT | ABOUT) {
        return;
    }
    let _ = app.emit_to("main", MENU_EVENT, id);
}
