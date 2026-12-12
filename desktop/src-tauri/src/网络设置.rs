use serde::Serialize;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::ipc::Channel;
use tokio::task::AbortHandle;
use twinny_core::network_proxy::{本地例外, 网络代理, 网络设置};

pub(crate) fn 客户端(
    构建器: reqwest::ClientBuilder,
    代理: &网络代理,
) -> Result<reqwest::ClientBuilder, &'static str> {
    match 代理 {
        网络代理::System => Ok(构建器),
        网络代理::Direct => Ok(构建器.no_proxy()),
        网络代理::Custom { address } => {
            代理.核验().map_err(|_| "invalid_address")?;
            let 代理 = reqwest::Proxy::all(address)
                .map_err(|_| "invalid_address")?
                .no_proxy(reqwest::NoProxy::from_string(本地例外));
            Ok(构建器.proxy(代理))
        }
    }
}

#[tauri::command]
pub(crate) async fn network_proxy_settings(
    window: tauri::WebviewWindow,
) -> Result<网络设置, &'static str> {
    crate::attachments::check_window(&window)?;
    tokio::task::spawn_blocking(网络设置::读取)
        .await
        .map_err(|_| "unavailable")?
        .map_err(|_| "unavailable")
}

#[tauri::command]
pub(crate) async fn save_network_proxy_settings(
    window: tauri::WebviewWindow,
    settings: 网络设置,
) -> Result<(), &'static str> {
    crate::attachments::check_window(&window)?;
    tokio::task::spawn_blocking(move || settings.保存())
        .await
        .map_err(|_| "unavailable")?
        .map_err(|错误| {
            if 错误.kind() == std::io::ErrorKind::InvalidInput {
                "invalid_address"
            } else {
                "unavailable"
            }
        })
}

const 更新探测地址: &str = "https://api.github.com/repos/OrekiDawson/Twinny";

#[derive(Default)]
pub(crate) struct 连接测试(Mutex<Option<(u32, AbortHandle)>>);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct 测试结果 {
    target: &'static str,
    mode: &'static str,
    elapsed_ms: u64,
    status: Option<u16>,
    error: Option<&'static str>,
}

async fn 探测(proxy: 网络代理) -> Result<u16, &'static str> {
    let 客户端 = tokio::task::spawn_blocking(move || {
        let 构建器 = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(4))
            .timeout(Duration::from_secs(9))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Twinny");
        客户端(构建器, &proxy)?.build().map_err(|_| "unavailable")
    })
    .await
    .map_err(|_| "unavailable")??;
    let 响应 = 客户端.get(更新探测地址).send().await.map_err(|错误| {
        if 错误.is_timeout() {
            "timeout"
        } else {
            "connection"
        }
    })?;
    Ok(响应.status().as_u16())
}

#[tauri::command]
pub(crate) fn start_update_connection_test(
    window: tauri::WebviewWindow,
    tests: tauri::State<'_, 连接测试>,
    request: u32,
    proxy: 网络代理,
    result: Channel<测试结果>,
) -> Result<(), &'static str> {
    crate::attachments::check_window(&window)?;
    let mut 当前 = tests.0.lock().map_err(|_| "unavailable")?;
    if let Some((_, 任务)) = 当前.take() {
        任务.abort();
    }
    let 任务 = tauri::async_runtime::spawn(async move {
        let 开始 = Instant::now();
        let 方式 = match &proxy {
            网络代理::System => "system",
            网络代理::Direct => "direct",
            网络代理::Custom { .. } => "custom",
        };
        let 结果 = tokio::time::timeout(Duration::from_secs(10), 探测(proxy))
            .await
            .unwrap_or(Err("timeout"));
        let _ = result.send(测试结果 {
            target: 更新探测地址,
            mode: 方式,
            elapsed_ms: 开始.elapsed().as_millis() as u64,
            status: 结果.as_ref().ok().copied(),
            error: 结果.err(),
        });
    });
    *当前 = Some((request, 任务.inner().abort_handle()));
    Ok(())
}

#[tauri::command]
pub(crate) fn cancel_update_connection_test(
    window: tauri::WebviewWindow,
    tests: tauri::State<'_, 连接测试>,
    request: u32,
) -> Result<(), &'static str> {
    crate::attachments::check_window(&window)?;
    let mut 当前 = tests.0.lock().map_err(|_| "unavailable")?;
    if 当前.as_ref().is_some_and(|(编号, _)| *编号 == request)
        && let Some((_, 任务)) = 当前.take()
    {
        任务.abort();
    }
    Ok(())
}

#[cfg(test)]
mod 测试 {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[tokio::test]
    async fn 自定义路由经过代理且回环直达() {
        fn 监听() -> (std::net::SocketAddr, std::thread::JoinHandle<String>) {
            let 服务 = TcpListener::bind("127.0.0.1:0").unwrap();
            let 地址 = 服务.local_addr().unwrap();
            let 线程 = std::thread::spawn(move || {
                let (mut 连接, _) = 服务.accept().unwrap();
                连接.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut 输入 = BufReader::new(&连接);
                let mut 首行 = String::new();
                输入.read_line(&mut 首行).unwrap();
                loop {
                    let mut 行 = String::new();
                    if 输入.read_line(&mut 行).unwrap() == 0 || 行 == "\r\n" {
                        break;
                    }
                }
                连接
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .unwrap();
                首行
            });
            (地址, 线程)
        }
        let (代理地址, 代理监听) = 监听();
        let (本机地址, 本机监听) = 监听();
        let 配置 = 网络代理::Custom {
            address: format!("http://{代理地址}"),
        };
        let 请求 = 客户端(
            reqwest::Client::builder().timeout(Duration::from_secs(5)),
            &配置,
        )
        .unwrap()
        .build()
        .unwrap();
        assert!(
            请求
                .get("http://twinny.invalid/update")
                .send()
                .await
                .unwrap()
                .status()
                .is_success()
        );
        assert!(
            代理监听
                .join()
                .unwrap()
                .starts_with("GET http://twinny.invalid/update ")
        );
        assert!(
            请求
                .get(format!("http://{本机地址}/local"))
                .send()
                .await
                .unwrap()
                .status()
                .is_success()
        );
        assert!(本机监听.join().unwrap().starts_with("GET /local "));
    }
}
