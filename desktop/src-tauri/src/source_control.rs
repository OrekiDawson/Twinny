use std::{path::PathBuf, sync::Mutex};
use tauri::Manager;

use twinny_core::source_control::{self as git, ChangeAction, GitHubState, Snapshot};

#[derive(Default)]
pub(crate) struct 工作树操作(Mutex<Vec<(工作树位置, bool)>>);

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum 工作树位置 {
    根(PathBuf),
    未核实目录(PathBuf),
}

impl 工作树位置 {
    pub(crate) async fn 从目录(目录: PathBuf) -> Self {
        match tokio::time::timeout(std::time::Duration::from_secs(1), git::查询工作树根(&目录))
            .await
        {
            Ok(Ok(根)) => Self::根(根),
            _ => Self::未核实目录(目录),
        }
    }

    fn 重叠(&self, 另一位置: &Self) -> bool {
        match (self, 另一位置) {
            (Self::根(左), Self::根(右)) => 左 == 右,
            (Self::根(左) | Self::未核实目录(左), Self::根(右) | Self::未核实目录(右)) => {
                左.starts_with(右) || 右.starts_with(左)
            }
        }
    }
}

pub(crate) struct 工作树操作租约<'a> {
    协调: &'a 工作树操作,
    路径: 工作树位置,
    改分支: bool,
}

impl 工作树操作 {
    pub(crate) fn 进入(
        &self,
        路径: 工作树位置,
        改分支: bool,
    ) -> Result<工作树操作租约<'_>, &'static str> {
        let mut 状态 = self.0.lock().map_err(|_| "project_in_use")?;
        if 状态
            .iter()
            .any(|(目录, 独占)| (*独占 || 改分支) && 路径.重叠(目录))
        {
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

async fn 核验项目目录(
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
    Ok(git::snapshot(&核验项目目录(&window, directory.into()).await?).await)
}

#[tauri::command]
pub async fn source_github(
    window: tauri::WebviewWindow,
    directory: String,
) -> Result<GitHubState, &'static str> {
    Ok(git::github_state(&核验项目目录(&window, directory.into()).await?).await)
}

#[tauri::command]
pub async fn source_diff(
    window: tauri::WebviewWindow,
    directory: String,
    path: String,
    staged: bool,
) -> Result<String, &'static str> {
    git::diff(
        &核验项目目录(&window, directory.into()).await?,
        &path,
        staged,
    )
    .await
}

#[tauri::command]
pub async fn source_change(
    window: tauri::WebviewWindow,
    directory: String,
    action: ChangeAction,
    工作树: tauri::State<'_, 工作树操作>,
) -> Result<(), &'static str> {
    let 目录 = 核验项目目录(&window, directory.into()).await?;
    if matches!(
        action,
        ChangeAction::CreateBranch { .. } | ChangeAction::SwitchBranch { .. }
    ) {
        let 根 = 核验项目目录(&window, git::查询工作树根(&目录).await?).await?;
        let _租约 = 工作树.进入(工作树位置::根(根.clone()), true)?;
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
    git::查询本地仓库导航(&核验项目目录(&window, directory.into()).await?).await
}

#[tauri::command]
pub async fn source_open_worktree(
    window: tauri::WebviewWindow,
    directory: String,
    target: String,
) -> Result<PathBuf, &'static str> {
    let 项目 = 核验项目目录(&window, directory.into()).await?;
    let 目标 = 核验项目目录(&window, target.into()).await?;
    git::核验关联工作树(&项目, &目标).await
}

#[cfg(test)]
mod 测试 {
    use super::*;

    #[test]
    fn 分支写入只排斥同工作树上的执行() {
        let 操作 = 工作树操作::default();
        let 根 = PathBuf::from("workspace");
        let 轮次一 = 操作.进入(工作树位置::根(根.clone()), false).unwrap();
        let 轮次二 = 操作.进入(工作树位置::根(根.clone()), false).unwrap();
        assert!(操作.进入(工作树位置::根(根.clone()), true).is_err());
        assert!(操作.进入(工作树位置::根(根.join("linked")), true).is_ok());
        drop(轮次一);
        assert!(操作.进入(工作树位置::根(根.clone()), true).is_err());
        drop(轮次二);
        let 分支操作 = 操作.进入(工作树位置::根(根.clone()), true).unwrap();
        assert!(
            操作
                .进入(工作树位置::未核实目录(根.join("child")), false)
                .is_err()
        );
        drop(分支操作);
        assert!(操作.进入(工作树位置::根(根), false).is_ok());
    }
}
