use tauri::menu::{AboutMetadataBuilder, MenuBuilder, MenuItemBuilder, SubmenuBuilder};
use tauri::{AppHandle, Emitter, Manager};

const SETTINGS: &str = "settings";
const MENU_EVENT: &str = "twinny:native-menu";

pub fn install(app: &AppHandle, locale: &str) -> Result<(), Box<dyn std::error::Error>> {
    if !cfg!(target_os = "macos") {
        return Ok(());
    }

    let messages: serde_json::Value =
        serde_json::from_str(include_str!("../../src/messages.json"))?;
    let labels = &messages[locale]["nativeMenu"];
    let label = |key: &str| {
        labels[key]
            .as_str()
            .ok_or_else(|| std::io::Error::other("missing native menu label"))
    };
    let settings = MenuItemBuilder::with_id(SETTINGS, label("settings")?)
        .accelerator("CmdOrCtrl+,")
        .build(app)?;
    let about = AboutMetadataBuilder::new()
        .name(Some("Twinny"))
        .version(Some(app.package_info().version.to_string()))
        .build();
    let application = SubmenuBuilder::new(app, "Twinny")
        .about_with_text(label("about")?, Some(about))
        .separator()
        .item(&settings)
        .separator()
        .hide_with_text(label("hide")?)
        .quit_with_text(label("quit")?)
        .build()?;
    let file = SubmenuBuilder::new(app, label("file")?)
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
    if !cfg!(target_os = "macos") || id != SETTINGS {
        return;
    }
    let windows = app.webview_windows();
    if let Some(window) = windows
        .values()
        .find(|window| window.is_focused().unwrap_or(false))
        .or_else(|| {
            (windows.len() == 1)
                .then(|| windows.values().next())
                .flatten()
        })
    {
        let _ = app.emit_to(window.label(), MENU_EVENT, id);
    }
}
