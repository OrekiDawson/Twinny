use std::path::PathBuf;

use tauri::WebviewWindow;
use tauri_plugin_dialog::DialogExt;
use twinny_core::file_dialog::{FileDialog, FileDialogError, PickMode};

#[cfg(target_os = "linux")]
mod linux;

pub async fn directory(
    window: WebviewWindow,
    title: &str,
) -> Result<Option<PathBuf>, &'static str> {
    choose(window, FileDialog::new(title, PickMode::Directory))
        .await
        .map(|selection| selection.and_then(|paths| paths.into_iter().next()))
        .map_err(|error| match error {
            FileDialogError::InvalidSelection => "directory_invalid",
            FileDialogError::Unavailable => "directory_unavailable",
        })
}

pub async fn choose(
    window: WebviewWindow,
    request: FileDialog<'_>,
) -> Result<Option<Vec<PathBuf>>, FileDialogError> {
    #[cfg(target_os = "linux")]
    {
        linux::choose(&window, &request).await
    }
    #[cfg(not(target_os = "linux"))]
    {
        native(window, &request).await
    }
}

async fn native(
    window: WebviewWindow,
    request: &FileDialog<'_>,
) -> Result<Option<Vec<PathBuf>>, FileDialogError> {
    let dialog = window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title(request.title);
    let mut dialog = if let Some(directory) = request.directory {
        dialog.set_directory(directory)
    } else {
        dialog
    };
    for filter in request.filters {
        dialog = dialog.add_filter(filter.label, filter.extensions);
    }

    let (send, receive) = tokio::sync::oneshot::channel();
    match request.mode {
        PickMode::OpenFile => dialog.pick_file(move |file| {
            let _ = send.send(file.map(|file| vec![file]));
        }),
        PickMode::OpenFiles => dialog.pick_files(move |files| {
            let _ = send.send(files);
        }),
        PickMode::Directory => dialog.pick_folder(move |folder| {
            let _ = send.send(folder.map(|folder| vec![folder]));
        }),
        PickMode::Save { suggested_name } => {
            if let Some(name) = suggested_name {
                dialog = dialog.set_file_name(name);
            }
            dialog.save_file(move |file| {
                let _ = send.send(file.map(|file| vec![file]));
            });
        }
    }
    let selected = receive
        .await
        .map_err(|_| FileDialogError::Unavailable)?
        .map(|files| {
            files
                .into_iter()
                .map(|file| {
                    file.into_path()
                        .map_err(|_| FileDialogError::InvalidSelection)
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?;
    request.validate_selection(selected)
}
