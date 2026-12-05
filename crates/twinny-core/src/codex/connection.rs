use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};

use super::app_server::{AppServerEvent, AppServerProcess};

const 命令容量: usize = 64;
const 事件容量: usize = 16;
const 待回复上限: usize = 64;

#[derive(Debug, Error)]
pub enum 连接错误 {
    #[error("Codex connection stopped; the request outcome may be unknown")]
    已断开,
    #[error("Codex rejected the request: {0}")]
    远端(Value),
    #[error("Codex returned an invalid response")]
    响应无效,
    #[error("Too many Codex requests are awaiting responses")]
    请求过多,
    #[error("The server request is no longer pending")]
    服务端请求不存在,
    #[error("Failed to clean up Codex process: {0}")]
    回收失败(String),
}

enum 命令 {
    请求 {
        方法: String,
        参数: Value,
        回复: oneshot::Sender<Result<Value, 连接错误>>,
    },
    回复服务端 {
        编号: Value,
        结果: Value,
        回复: oneshot::Sender<Result<(), 连接错误>>,
    },
    关闭 {
        回复: oneshot::Sender<Result<(), 连接错误>>,
    },
}

/// A single owner drives the process while callers issue concurrent requests.
/// An interrupted connection never retries a request whose outcome is unknown.
#[derive(Clone)]
pub struct Codex连接 {
    命令: mpsc::Sender<命令>,
}

impl Codex连接 {
    pub fn 启动(进程: AppServerProcess) -> (Self, mpsc::Receiver<AppServerEvent>) {
        let (命令发送, 命令接收) = mpsc::channel(命令容量);
        let (事件发送, 事件接收) = mpsc::channel(事件容量);
        tokio::spawn(运行连接(进程, 命令接收, 事件发送));
        (
            Self {
                命令: 命令发送
            },
            事件接收,
        )
    }

    pub async fn 请求(&self, 方法: &str, 参数: Value) -> Result<Value, 连接错误> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::请求 {
                方法: 方法.into(),
                参数,
                回复: 发送,
            })
            .await
            .map_err(|_| 连接错误::已断开)?;
        接收.await.map_err(|_| 连接错误::已断开)?
    }

    pub async fn 回复服务端(&self, 编号: Value, 结果: Value) -> Result<(), 连接错误> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::回复服务端 {
                编号,
                结果,
                回复: 发送,
            })
            .await
            .map_err(|_| 连接错误::已断开)?;
        接收.await.map_err(|_| 连接错误::已断开)?
    }

    pub async fn 关闭(&self) -> Result<(), 连接错误> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::关闭 { 回复: 发送 })
            .await
            .map_err(|_| 连接错误::已断开)?;
        接收.await.map_err(|_| 连接错误::已断开)?
    }
}

async fn 运行连接(
    mut 进程: AppServerProcess,
    mut 命令接收: mpsc::Receiver<命令>,
    事件发送: mpsc::Sender<AppServerEvent>,
) {
    let mut 下一编号 = 1_u64;
    let mut 待回复: HashMap<u64, oneshot::Sender<Result<Value, 连接错误>>> = HashMap::new();
    let mut 待处理服务端请求 = HashSet::new();
    let mut 关闭回复 = None;
    loop {
        tokio::select! {
            命令 = 命令接收.recv() => match 命令 {
                Some(命令::请求 { 方法, 参数, 回复 }) => {
                    if 回复.is_closed() {
                        continue;
                    }
                    if 待回复.len() >= 待回复上限 {
                        let _ = 回复.send(Err(连接错误::请求过多));
                        continue;
                    }
                    let 编号 = 下一编号;
                    let Some(后续编号) = 下一编号.checked_add(1) else { break };
                    下一编号 = 后续编号;
                    if 进程.send(&json!({ "id": 编号, "method": 方法, "params": 参数 })).await.is_err() { break; }
                    待回复.insert(编号, 回复);
                }
                Some(命令::回复服务端 { 编号, 结果, 回复 }) => {
                    if !待处理服务端请求.remove(&编号.to_string()) {
                        let _ = 回复.send(Err(连接错误::服务端请求不存在));
                        continue;
                    }
                    if 进程.send(&json!({ "id": 编号, "result": 结果 })).await.is_err() { let _ = 回复.send(Err(连接错误::已断开)); break; }
                    let _ = 回复.send(Ok(()));
                }
                Some(命令::关闭 { 回复 }) => { 关闭回复 = Some(回复); break; },
                None => break,
            },
            事件 = 进程.next_event() => match 事件 {
                Ok(AppServerEvent::Response(mut 消息)) => {
                    let Some(编号) = 消息.get("id").and_then(Value::as_u64) else { break };
                    let Some(回复) = 待回复.remove(&编号) else { break };
                    let Some(对象) = 消息.as_object_mut() else { break };
                    let 结果 = match (对象.remove("result"), 对象.remove("error")) {
                        (Some(结果), None) => Ok(结果),
                        (None, Some(错误)) if 错误.is_object() => Err(连接错误::远端(错误)),
                        _ => { let _ = 回复.send(Err(连接错误::响应无效)); break; },
                    };
                    let _ = 回复.send(结果);
                }
                Ok(AppServerEvent::ServerRequest(消息)) => {
                    let Some(编号) = 消息.get("id").filter(|id| id.is_string() || id.is_i64() || id.is_u64()) else { break };
                    if !待处理服务端请求.insert(编号.to_string()) || 待处理服务端请求.len() > 待回复上限 { break; }
                    if 事件发送.try_send(AppServerEvent::ServerRequest(消息)).is_err() { break; }
                }
                Ok(事件 @ (AppServerEvent::StdoutClosed | AppServerEvent::Exited(_))) => {
                    let _ = 事件发送.try_send(事件);
                    break;
                }
                Ok(事件) => if 事件发送.try_send(事件).is_err() { break; },
                Err(_) => break,
            },
            _ = 事件发送.closed() => break,
        }
    }
    drop(待回复);
    let 清理结果 = 进程
        .terminate_and_wait()
        .await
        .map(|_| ())
        .map_err(|error| 连接错误::回收失败(error.to_string()));
    if let Some(回复) = 关闭回复 {
        let _ = 回复.send(清理结果);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codex::app_server::tests::test_app_server;
    use std::time::Duration;

    #[tokio::test]
    async fn 已取消且尚未发送的请求不会执行() {
        let 进程 = test_app_server(
            r#"$request = [Console]::In.ReadLine() | ConvertFrom-Json; if ($request.method -ne 'safe' -or $request.id -ne 1) { exit 2 }; [Console]::Out.WriteLine('{"id":1,"result":{"ok":true}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; case "$request" in *'"method":"safe"'*'"id":1'*|*'"id":1'*'"method":"safe"'*) printf '%s\n' '{"id":1,"result":{"ok":true}}'; exec sleep 60 ;; *) exit 2 ;; esac"#,
        ).await;
        let (命令发送, 命令接收) = mpsc::channel(命令容量);
        let (事件发送, _事件接收) = mpsc::channel(事件容量);
        let (回复, 接收) = oneshot::channel();
        drop(接收);
        命令发送
            .send(命令::请求 {
                方法: "cancelled".into(),
                参数: json!({}),
                回复,
            })
            .await
            .unwrap();
        tokio::spawn(运行连接(进程, 命令接收, 事件发送));
        let 连接 = Codex连接 {
            命令: 命令发送
        };
        let 结果 = tokio::time::timeout(Duration::from_secs(10), 连接.请求("safe", json!({})))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(结果, json!({"ok": true}));
        连接.关闭().await.unwrap();
    }
}
