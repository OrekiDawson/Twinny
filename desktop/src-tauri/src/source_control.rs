use std::path::PathBuf;

use twinny_core::source_control::{self as git, ChangeAction, GitHubState, Snapshot};

async fn project(window: &tauri::WebviewWindow, directory: String) -> Result<PathBuf, &'static str> {
    crate::attachments::check_window(window)?;
    tauri::async_runtime::spawn_blocking(move || {
        twinny_core::project_directory::核验现有项目目录(&PathBuf::from(directory))
            .map_err(crate::directory_error)
    })
    .await
    .map_err(|_| "directory_unavailable")?
}

#[tauri::command]
pub async fn source_snapshot(
    window: tauri::WebviewWindow,
    directory: String,
) -> Result<Snapshot, &'static str> {
    Ok(git::snapshot(&project(&window, directory).await?).await)
}

#[tauri::command]
pub async fn source_github(
    window: tauri::WebviewWindow,
    directory: String,
) -> Result<GitHubState, &'static str> {
    Ok(git::github_state(&project(&window, directory).await?).await)
}

#[tauri::command]
pub async fn source_diff(
    window: tauri::WebviewWindow,
    directory: String,
    path: String,
    staged: bool,
) -> Result<String, &'static str> {
    git::diff(&project(&window, directory).await?, &path, staged).await
}

#[tauri::command]
pub async fn source_change(
    window: tauri::WebviewWindow,
    directory: String,
    action: ChangeAction,
) -> Result<(), &'static str> {
    git::change(&project(&window, directory).await?, action).await
}
