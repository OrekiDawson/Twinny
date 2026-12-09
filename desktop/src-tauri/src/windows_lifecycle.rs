use std::sync::atomic::{AtomicBool, Ordering};
use std::{io, time::Duration};

use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, Window, WindowEvent};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};
use tokio::sync::{Semaphore, SemaphorePermit, watch};

use crate::活动聊天;

const 托盘: &str = "twinny-tray";
const 并发上限: u32 = 64;

pub struct 生命周期 {
    停止: watch::Sender<bool>,
    命令名额: Semaphore,
    确认中: AtomicBool,
    中文: AtomicBool,
}

impl Default for 生命周期 {
    fn default() -> Self {
        Self {
            停止: watch::channel(false).0,
            命令名额: Semaphore::new(并发上限 as usize),
            确认中: AtomicBool::new(false),
            中文: AtomicBool::new(false),
        }
    }
}

impl 生命周期 {
    pub(crate) fn 正在退出(&self) -> bool {
        *self.停止.borrow()
    }

    pub fn 接收命令(&self) -> Result<SemaphorePermit<'_>, &'static str> {
        if *self.停止.borrow() {
            return Err("app_exiting");
        }
        let 名额 = self.命令名额.try_acquire().map_err(|_| "turn_busy")?;
        if *self.停止.borrow() {
            return Err("app_exiting");
        }
        Ok(名额)
    }

    pub async fn 等待退出(&self) {
        let _ = self.停止.subscribe().wait_for(|退出| *退出).await;
    }
}

pub fn 安装托盘(
    app: &AppHandle,
    文案: &serde_json::Value,
    语言: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let 菜单文案 = &文案["nativeMenu"];
    let 菜单项 = |编号: &str, 名称: &serde_json::Value| -> Result<_, Box<dyn std::error::Error>> {
        let 文本 = 名称
            .as_str()
            .ok_or_else(|| io::Error::other("missing tray label"))?;
        Ok(MenuItemBuilder::with_id(编号, 文本).build(app)?)
    };
    let 打开 = 菜单项("tray-show", &菜单文案["show"])?;
    let 新建 = 菜单项("tray-new", &文案["newChat"])?;
    let 助理 = 菜单项("tray-assistant", &文案["personalAssistant"])?;
    let 设置 = 菜单项("tray-settings", &菜单文案["settings"])?;
    let 任务 = 菜单项("tray-running", &菜单文案["running"])?;
    let 退出 = 菜单项("tray-quit", &菜单文案["quit"])?;
    let 菜单 = MenuBuilder::new(app)
        .items(&[&打开, &新建, &助理, &设置, &任务])
        .separator()
        .item(&退出)
        .build()?;
    app.state::<生命周期>()
        .中文
        .store(语言 == "zh-CN", Ordering::Release);
    if let Some(已有) = app.tray_by_id(托盘) {
        已有.set_menu(Some(菜单))?;
        return Ok(());
    }
    let 图标 = app
        .default_window_icon()
        .ok_or_else(|| io::Error::other("missing Twinny tray icon"))?;
    TrayIconBuilder::with_id(托盘)
        .icon(图标.clone())
        .tooltip("Twinny")
        .menu(&菜单)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|图标, 事件| {
            if matches!(
                事件,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                恢复工作台(图标.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

pub(crate) fn 恢复工作台(app: &AppHandle) {
    if let Some(窗口) = app.get_webview_window("main") {
        let _ = 窗口.show();
        let _ = 窗口.unminimize();
        let _ = 窗口.set_focus();
    }
}

pub fn 窗口关闭(窗口: &Window, 事件: &WindowEvent) {
    if let WindowEvent::CloseRequested { api, .. } = 事件
        && 窗口.label() == "main"
        && 窗口.app_handle().tray_by_id(托盘).is_some()
        && !*窗口.state::<生命周期>().停止.borrow()
        && 窗口.hide().is_ok()
    {
        api.prevent_close();
    }
}

pub fn 处理托盘命令(app: &AppHandle, 编号: &str) {
    let 语言 = if app.state::<生命周期>().中文.load(Ordering::Acquire) {
        "zh-CN"
    } else {
        "en-US"
    };
    match 编号 {
        "tray-quit" => 请求退出(app, 语言),
        "tray-settings" => {
            let _ = crate::appearance::open_settings_window(app, 语言);
        }
        "tray-show" => 恢复工作台(app),
        "tray-new" | "tray-assistant" | "tray-running" => {
            恢复工作台(app);
            let _ = app.emit_to("main", "twinny:native-menu", 编号);
        }
        _ => {}
    }
}

fn 请求退出(app: &AppHandle, 语言: &str) {
    let 状态 = app.state::<生命周期>();
    if *状态.停止.borrow() || 状态.确认中.swap(true, Ordering::AcqRel) {
        return;
    }
    if let Ok(_阻止新命令) = 状态.命令名额.try_acquire_many(并发上限) {
        退出应用(app.clone());
        return;
    }
    let 信息: serde_json::Value = serde_json::from_str(include_str!("../../src/messages.json"))
        .expect("valid localized labels");
    let 文案 = &信息[语言]["nativeMenu"];
    let 文本 = |键: &str| 文案[键].as_str().expect("localized quit label");
    let app = app.clone();
    let 对话框 = app
        .dialog()
        .message(文本("quitActive"))
        .title("Twinny")
        .buttons(MessageDialogButtons::OkCancelCustom(
            文本("quit").into(),
            文本("cancelQuit").into(),
        ));
    对话框.show(move |确认| {
        if 确认 {
            退出应用(app);
        } else {
            app.state::<生命周期>()
                .确认中
                .store(false, Ordering::Release);
        }
    });
}

fn 退出应用(app: AppHandle) {
    app.state::<生命周期>().停止.send_replace(true);
    tauri::async_runtime::spawn(async move {
        let 结果 = tokio::time::timeout(Duration::from_secs(15), async {
            let 状态 = app.state::<生命周期>();
            let _名额 = 状态.命令名额.acquire_many(并发上限).await;
            let 运行时 = app.state::<活动聊天>();
            let 活动 = std::mem::take(&mut *运行时.0.lock().await);
            let mut 回收 = tokio::task::JoinSet::new();
            for mut 线程 in 活动.into_values() {
                回收.spawn(async move { 线程.进程.terminate_and_wait().await.is_ok() });
            }
            let mut 成功 = true;
            while let Some(进程) = 回收.join_next().await {
                成功 &= matches!(进程, Ok(true));
            }
            成功
        })
        .await;
        app.exit(i32::from(!matches!(结果, Ok(true))));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn 退出通知唤醒执行并在已接收命令结束前保留占用() {
        let 生命周期 = 生命周期::default();
        let 在途 = 生命周期.接收命令().unwrap();
        assert_eq!(生命周期.命令名额.available_permits(), 并发上限 as usize - 1);
        生命周期.停止.send_replace(true);
        assert!(matches!(生命周期.接收命令(), Err("app_exiting")));
        tokio::time::timeout(Duration::from_secs(1), 生命周期.等待退出())
            .await
            .unwrap();
        assert!(生命周期.命令名额.try_acquire_many(并发上限).is_err());
        drop(在途);
        assert!(生命周期.命令名额.try_acquire_many(并发上限).is_ok());
    }
}
