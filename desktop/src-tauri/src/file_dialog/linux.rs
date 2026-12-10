use std::path::{Path, PathBuf};
use std::time::Duration;

use ashpd::desktop::ResponseError;
use ashpd::desktop::file_chooser::{FileFilter, SelectedFiles};
use ashpd::{Error, PortalError, WindowIdentifier};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawWindowHandle};
use tauri::WebviewWindow;
use twinny_core::file_dialog::{FileDialog, FileDialogError, PickMode};

pub async fn choose(
    window: &WebviewWindow,
    request: &FileDialog<'_>,
) -> Result<Option<Vec<PathBuf>>, FileDialogError> {
    let (parent, xid) = parent(window.clone()).await;
    let filters = request
        .filters
        .iter()
        .map(|filter| {
            filter
                .extensions
                .iter()
                .fold(FileFilter::new(filter.label), |filter, extension| {
                    filter.glob(&format!("*.{extension}"))
                })
        })
        .collect::<Vec<_>>();
    let result = match request.mode {
        PickMode::Save { suggested_name } => SelectedFiles::save_file()
            .title(request.title)
            .identifier(parent)
            .modal(true)
            .filters(filters)
            .current_folder::<&Path>(request.directory)
            .map(|builder| builder.current_name(suggested_name)),
        _ => {
            let open = SelectedFiles::open_file()
                .title(request.title)
                .identifier(parent)
                .modal(true)
                .directory(matches!(request.mode, PickMode::Directory))
                .multiple(matches!(request.mode, PickMode::OpenFiles))
                .filters(filters)
                .current_folder::<&Path>(request.directory)
                .map_err(|_| FileDialogError::InvalidSelection)?;
            return resolve(
                window,
                request,
                xid,
                open.send().await.and_then(|reply| reply.response()),
            )
            .await;
        }
    }
    .map_err(|_| FileDialogError::InvalidSelection)?;
    resolve(
        window,
        request,
        xid,
        result.send().await.and_then(|reply| reply.response()),
    )
    .await
}

async fn parent(window: WebviewWindow) -> (Option<WindowIdentifier>, Option<String>) {
    tokio::task::spawn_blocking(move || {
        let Ok(window_handle) = window.window_handle() else {
            return (None, None);
        };
        let native = window_handle.as_raw();
        let xid = match native {
            RawWindowHandle::Xlib(handle) => Some(handle.window.to_string()),
            RawWindowHandle::Xcb(handle) => Some(handle.window.get().to_string()),
            _ => None,
        };
        let display = window.display_handle().ok().map(|handle| handle.as_raw());
        let exported = tauri::async_runtime::block_on(async {
            tokio::time::timeout(
                Duration::from_secs(2),
                WindowIdentifier::from_raw_handle(&native, display.as_ref()),
            )
            .await
            .ok()
            .flatten()
        });
        (exported, xid)
    })
    .await
    .unwrap_or_default()
}

async fn resolve(
    window: &WebviewWindow,
    request: &FileDialog<'_>,
    xid: Option<String>,
    result: Result<SelectedFiles, Error>,
) -> Result<Option<Vec<PathBuf>>, FileDialogError> {
    match result {
        Ok(selected) => request.validate_selection(Some(
            selected
                .uris()
                .iter()
                .map(|uri| local_uri(uri.as_str()))
                .collect::<Result<_, _>>()?,
        )),
        Err(
            Error::Response(ResponseError::Cancelled)
            | Error::Portal(PortalError::Cancelled(_) | PortalError::WindowDestroyed(_)),
        ) => Ok(None),
        Err(Error::Portal(PortalError::NotAllowed(_))) => Err(FileDialogError::Unavailable),
        Err(_) if Path::new("/.flatpak-info").exists() || std::env::var_os("SNAP").is_some() => {
            Err(FileDialogError::Unavailable)
        }
        Err(_) if qt_session(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default()) => {
            qt_fallback(request, xid.as_deref()).await
        }
        Err(_) => super::native(window.clone(), request).await,
    }
}

fn qt_session(desktop: &str) -> bool {
    desktop.split(':').any(|name| {
        matches!(
            name.trim().to_ascii_lowercase().as_str(),
            "kde" | "plasma" | "lxqt" | "deepin" | "dde" | "ukui"
        )
    })
}

fn local_uri(value: &str) -> Result<PathBuf, FileDialogError> {
    url::Url::parse(value)
        .ok()
        .and_then(|url| url.to_file_path().ok())
        .ok_or(FileDialogError::InvalidSelection)
}

async fn qt_fallback(
    request: &FileDialog<'_>,
    xid: Option<&str>,
) -> Result<Option<Vec<PathBuf>>, FileDialogError> {
    let mut command = tokio::process::Command::new("kdialog");
    command.kill_on_drop(true).arg("--title").arg(request.title);
    if let Some(xid) = xid {
        command.arg("--attach").arg(xid);
    }
    let mut start = request.directory.unwrap_or(Path::new("")).to_path_buf();
    match request.mode {
        PickMode::Directory => {
            command.arg("--getexistingdirectory").arg(start);
        }
        PickMode::OpenFile | PickMode::OpenFiles | PickMode::Save { .. } => {
            if let PickMode::Save { suggested_name } = request.mode {
                if let Some(name) = suggested_name {
                    start.push(name);
                }
                command.arg("--getsaveurl");
            } else {
                if matches!(request.mode, PickMode::OpenFiles) {
                    command.args(["--multiple", "--separate-output"]);
                }
                command.arg("--getopenurl");
            }
            command.arg(start).arg(
                request
                    .filters
                    .iter()
                    .map(|filter| {
                        let patterns = filter
                            .extensions
                            .iter()
                            .map(|extension| format!("*.{extension}"))
                            .collect::<Vec<_>>();
                        format!("{} ({})", filter.label, patterns.join(" "))
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
    }
    let output = command
        .output()
        .await
        .map_err(|_| FileDialogError::Unavailable)?;
    if output.status.code() == Some(1) && output.stdout.is_empty() {
        return Ok(None);
    }
    if !output.status.success() {
        return Err(FileDialogError::Unavailable);
    }
    let text = String::from_utf8(output.stdout).map_err(|_| FileDialogError::InvalidSelection)?;
    let selection = if matches!(request.mode, PickMode::Directory) {
        vec![PathBuf::from(text.strip_suffix('\n').unwrap_or(&text))]
    } else {
        text.lines().map(local_uri).collect::<Result<Vec<_>, _>>()?
    };
    request.validate_selection(Some(selection))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 选择桌面后端并保留文件路径编码() {
        assert!(qt_session("GNOME-Classic:KDE"));
        assert!(!qt_session("ubuntu:GNOME"));
        assert_eq!(
            local_uri("file:///tmp/%E4%B8%AD%E6%96%87%20file%0A.txt").unwrap(),
            Path::new("/tmp/中文 file\n.txt")
        );
        assert_eq!(
            local_uri("https://example.org/a"),
            Err(FileDialogError::InvalidSelection)
        );
    }
}
