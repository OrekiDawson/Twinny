use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::Serialize;
use tauri::{State, WebviewWindow};
use tauri::Manager;
use crate::attachments::{Attachment, DraftAttachments};

#[cfg(windows)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(windows)]
use tauri::{AppHandle, Emitter};

#[derive(Default)]
pub struct 启动队列 {
    目标: Mutex<VecDeque<PathBuf>>,
    #[cfg(windows)]
    主窗就绪: AtomicBool,
}

#[derive(Serialize)]
pub struct 已打开目标 {
    directory: String,
    attachments: Vec<Attachment>,
    attachment_error: Option<&'static str>,
}

#[tauri::command]
pub fn launch_pending(
    window: WebviewWindow,
    queue: State<'_, 启动队列>,
) -> Result<bool, &'static str> {
    if window.label() != "main" {
        return Err("invalid_window");
    }
    Ok(!queue
        .目标
        .lock()
        .map_err(|_| "openProjectFailed")?
        .is_empty())
}

#[tauri::command]
pub async fn open_launch_target(
    window: WebviewWindow,
    queue: State<'_, 启动队列>,
    existing: Vec<u32>,
) -> Result<Option<已打开目标>, &'static str> {
    if window.label() != "main" {
        return Err("invalid_window");
    }
    let 目标 = queue
        .目标
        .lock()
        .map_err(|_| "openProjectFailed")?
        .pop_front();
    let Some(目标) = 目标 else {
        return Ok(None);
    };
    let assistant = twinny_core::personal_workspace::个人助理目录::独立配置域(
        &window.state::<crate::运行域>().配置域目录,
    );
    tokio::task::spawn_blocking(move || {
        let 属性 = 目标.metadata().map_err(crate::directory_error)?;
        let (目录, 文件) = if 属性.is_file() {
            let 目录 = 目标.parent().ok_or("directory_invalid")?;
            (
                目录,
                Some(目标.clone()),
            )
        } else {
            (目标.as_path(), None)
        };
        let 目录 = twinny_core::project_directory::核验项目与助理隔离(目录, &assistant.工作目录)
            .map_err(crate::directory_error)?;
        let (attachments, attachment_error) = match 文件 {
            Some(文件) => match window.state::<DraftAttachments>().attach(vec![文件], &existing) {
                Ok(attachments) => (attachments, None),
                Err(error) => (Vec::new(), Some(error)),
            },
            None => (Vec::new(), None),
        };
        Ok(Some(已打开目标 {
            directory: 目录.to_str().ok_or("directory_invalid")?.to_owned(),
            attachments,
            attachment_error,
        }))
    })
    .await
    .map_err(|_| "directory_unavailable")?
}

#[cfg(windows)]
#[derive(serde::Serialize, serde::Deserialize)]
struct 启动参数 {
    目标: Option<PathBuf>,
}

#[cfg(windows)]
pub struct 主实例启动 {
    通道: twinny_core::用户启动通道,
    参数: 启动参数,
}

#[cfg(windows)]
fn 解析启动目标(参数: &std::ffi::OsStr) -> std::io::Result<PathBuf> {
    use std::io::{Error, ErrorKind};
    use std::path::{Component, Prefix};

    if let Some(链接) = 参数.to_str().filter(|值| {
        值.split_once(':')
            .is_some_and(|(协议, _)| 协议.eq_ignore_ascii_case("twinny"))
    }) {
        let 无效 = || Error::new(ErrorKind::InvalidInput, "Twinny startup link is invalid");
        let 地址 = url::Url::parse(链接).map_err(|_| 无效())?;
        let mut 参数 = 地址.query_pairs();
        let Some((字段, 路径)) = 参数.next() else {
            return Err(无效());
        };
        if 地址.host_str() != Some("open")
            || !matches!(地址.path(), "" | "/")
            || !地址.username().is_empty()
            || 地址.password().is_some()
            || 地址.port().is_some()
            || 地址.fragment().is_some()
            || 字段 != "path"
            || 路径.contains('\0')
            || 参数.next().is_some()
        {
            return Err(无效());
        }
        let 目标 = PathBuf::from(路径.as_ref());
        // OS 链接只打开本地普通盘符路径，避免浏览器链接隐式访问网络共享。
        if !目标.is_absolute()
            || !matches!(目标.components().next(),
                Some(Component::Prefix(前缀)) if matches!(前缀.kind(), Prefix::Disk(_)))
        {
            return Err(无效());
        }
        return Ok(目标);
    }
    std::path::absolute(参数)
}

#[cfg(windows)]
pub fn 取得启动入口() -> std::io::Result<Option<主实例启动>> {
    let 参数 = 启动参数 {
        目标: std::env::args_os()
            .nth(1)
            .as_deref()
            .map(解析启动目标)
            .transpose()?,
    };
    let 载荷 = serde_json::to_vec(&参数)?;
    match tauri::async_runtime::block_on(twinny_core::用户启动通道::打开(&载荷))? {
        twinny_core::启动入口::主实例(通道) => {
            Ok(Some(主实例启动 { 通道, 参数 }))
        }
        twinny_core::启动入口::已转发 => Ok(None),
    }
}

#[cfg(windows)]
fn 提交启动请求(应用: &AppHandle, 参数: 启动参数) -> bool {
    let 队列 = 应用.state::<启动队列>();
    if 应用
        .state::<crate::desktop_lifecycle::生命周期>()
        .正在退出()
    {
        return false;
    }
    if let Some(目标) = 参数.目标 {
        let Ok(mut 队列) = 队列.目标.lock() else {
            return false;
        };
        if !目标.is_absolute() {
            return false;
        }
        if !队列.contains(&目标) {
            if 队列.len() >= 16 {
                return false;
            }
            队列.push_back(目标);
        }
    }
    if 队列.主窗就绪.load(Ordering::Acquire) {
        crate::desktop_lifecycle::恢复工作台(应用);
        let _ = 应用.emit_to("main", "twinny:launch-target", ());
    }
    true
}

#[cfg(windows)]
pub fn 工作台就绪(应用: &AppHandle) {
    应用
        .state::<启动队列>()
        .主窗就绪
        .store(true, Ordering::Release);
    let _ = 应用.emit_to("main", "twinny:launch-target", ());
}

#[cfg(windows)]
pub fn 接收重复启动(
    应用: &AppHandle, 主实例启动 { mut 通道, 参数 }: 主实例启动
) {
    提交启动请求(应用, 参数);
    let 应用 = 应用.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            if let Err(错误) = 通道
                .接收(|载荷| {
                    serde_json::from_slice(&载荷).is_ok_and(|参数| 提交启动请求(&应用, 参数))
                })
                .await
            {
                eprintln!("Twinny launch channel: {错误}");
                // 保留实例句柄及正在执行的任务，直至用户主动退出。
                std::future::pending::<()>().await;
            }
        }
    });
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn 启动链接仅接受路径已编码的本地文件或目录() {
        assert_eq!(
            解析启动目标(OsStr::new(
                "twinny://open?path=C%3A%5C%E8%B5%84%E6%96%99%5Ca.md"
            ))
            .unwrap(),
            PathBuf::from(r"C:\资料\a.md")
        );
        for 无效 in [
            "twinny://open?path=relative",
            "twinny://open?path=%5C%5Chost%5Cshare",
            "twinny://open?path=C%3A%5Cproj&path=D%3A%5Cproj",
            "twinny://other?path=C%3A%5Cproj",
        ] {
            assert!(解析启动目标(OsStr::new(无效)).is_err());
        }
    }
}
