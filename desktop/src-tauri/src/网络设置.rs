use std::time::Duration;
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

#[tauri::command]
pub(crate) async fn test_update_connection(
    window: tauri::WebviewWindow,
    proxy: 网络代理,
) -> Result<(), &'static str> {
    crate::attachments::check_window(&window)?;
    let 构建器 = reqwest::Client::builder()
        .timeout(Duration::from_secs(9))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("Twinny");
    let 客户端 = 客户端(构建器, &proxy)?.build().map_err(|_| "unavailable")?;
    let 响应 = 客户端
        .get("https://api.github.com/repos/OrekiDawson/Twinny")
        .send()
        .await
        .map_err(|错误| {
            if 错误.is_timeout() {
                "timeout"
            } else {
                "connection"
            }
        })?;
    响应.status().is_success().then_some(()).ok_or("service")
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
