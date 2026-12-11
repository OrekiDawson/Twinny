use std::{path::PathBuf, sync::Mutex};
use tauri::Manager;

use twinny_core::source_control::{self as git, ChangeAction, GitHubState, Snapshot};

#[derive(Default)]
pub(crate) struct 工作树操作(Mutex<Vec<(PathBuf, bool)>>);

pub(crate) struct 工作树操作租约<'a> {
    协调: &'a 工作树操作,
    路径: PathBuf,
    改分支: bool,
}

impl 工作树操作 {
    pub(crate) fn 进入(
        &self,
        路径: PathBuf,
        改分支: bool,
    ) -> Result<工作树操作租约<'_>, &'static str> {
        let mut 状态 = self.0.lock().map_err(|_| "project_in_use")?;
        if 状态.iter().any(|(目录, 独占)| {
            (*独占 || 改分支) && (路径.starts_with(目录) || 目录.starts_with(&路径))
        }) {
            return Err("project_in_use");
        }
        状态.push((路径.clone(), 改分支));
        Ok(工作树操作租约 {
            协调: self,
            路径,
            改分支,
        })
    }
}

impl Drop for 工作树操作租约<'_> {
    fn drop(&mut self) {
        if let Ok(mut 状态) = self.协调.0.lock()
            && let Some(位置) = 状态
                .iter()
                .position(|(目录, 独占)| 目录 == &self.路径 && *独占 == self.改分支)
        {
            状态.swap_remove(位置);
        }
    }
}

async fn project(
    window: &tauri::WebviewWindow,
    directory: PathBuf,
) -> Result<PathBuf, &'static str> {
    crate::attachments::check_window(window)?;
    let 配置域 = window.state::<crate::运行域>().配置域目录.clone();
    let 助理 = twinny_core::personal_workspace::个人助理目录::独立配置域(&配置域);
    tauri::async_runtime::spawn_blocking(move || {
        twinny_core::project_directory::核验项目与助理隔离(&directory, &助理.工作目录)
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
    Ok(git::snapshot(&project(&window, directory.into()).await?).await)
}

#[tauri::command]
pub async fn source_github(
    window: tauri::WebviewWindow,
    directory: String,
) -> Result<GitHubState, &'static str> {
    Ok(git::github_state(&project(&window, directory.into()).await?).await)
}

#[tauri::command]
pub async fn source_diff(
    window: tauri::WebviewWindow,
    directory: String,
    path: String,
    staged: bool,
) -> Result<String, &'static str> {
    git::diff(&project(&window, directory.into()).await?, &path, staged).await
}

#[tauri::command]
pub async fn source_change(
    window: tauri::WebviewWindow,
    directory: String,
    action: ChangeAction,
    工作树: tauri::State<'_, 工作树操作>,
) -> Result<(), &'static str> {
    let 目录 = project(&window, directory.into()).await?;
    if matches!(
        action,
        ChangeAction::CreateBranch { .. } | ChangeAction::SwitchBranch { .. }
    ) {
        let 根 = project(&window, git::查询工作树根(&目录).await?).await?;
        let _租约 = 工作树.进入(根.clone(), true)?;
        git::change(&根, action).await
    } else {
        git::change(&目录, action).await
    }
}

#[tauri::command]
pub async fn source_local_navigation(
    window: tauri::WebviewWindow,
    directory: String,
) -> Result<git::本地仓库导航, &'static str> {
    git::查询本地仓库导航(&project(&window, directory.into()).await?).await
}

#[cfg(test)]
mod 测试 {
    use super::*;

    #[test]
    fn 分支写入只排斥同工作树上的执行() {
        let 操作 = 工作树操作::default();
        let 根 = PathBuf::from("workspace");
        let 轮次一 = 操作.进入(根.join("child"), false).unwrap();
        let 轮次二 = 操作.进入(根.clone(), false).unwrap();
        assert!(操作.进入(根.clone(), true).is_err());
        assert!(操作.进入(PathBuf::from("other"), true).is_ok());
        drop(轮次一);
        assert!(操作.进入(根.clone(), true).is_err());
        drop(轮次二);
        let 分支操作 = 操作.进入(根.clone(), true).unwrap();
        assert!(操作.进入(根.join("child"), false).is_err());
        drop(分支操作);
        assert!(操作.进入(根, false).is_ok());
    }
}
