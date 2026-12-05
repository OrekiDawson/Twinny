use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};

use super::app_server::{AppServerEvent, AppServerProcess};

const 命令容量: usize = 64;
const 事件容量: usize = 16;
const 待回复上限: usize = 64;

#[derive(Error)]
pub enum 连接错误 {
    #[error("Codex connection stopped; the request outcome may be unknown")]
    已断开,
    #[error("Codex rejected the request")]
    远端(Value),
    #[error("Codex returned an invalid response")]
    响应无效,
    #[error("Too many Codex requests are awaiting responses")]
    请求过多,
    #[error("The server request is no longer pending")]
    服务端请求不存在,
    #[error("Failed to clean up Codex process")]
    回收失败(String),
}

impl std::fmt::Debug for 连接错误 {
    fn fmt(&self, 格式: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::已断开 => 格式.write_str("已断开"),
            Self::远端(_) => 格式.write_str("远端([REDACTED])"),
            Self::响应无效 => 格式.write_str("响应无效"),
            Self::请求过多 => 格式.write_str("请求过多"),
            Self::服务端请求不存在 => 格式.write_str("服务端请求不存在"),
            Self::回收失败(_) => 格式.write_str("回收失败([REDACTED])"),
        }
    }
}

enum 命令 {
    请求 {
        方法: String,
        参数: Value,
        回复: oneshot::Sender<Result<Value, 连接错误>>,
    },
    回复服务端 {
        编号: Value,
        内容: 服务端回复,
        回复: oneshot::Sender<Result<(), 连接错误>>,
    },
}

enum 服务端回复 {
    结果(Value),
    错误 {
        代码: i64,
        消息: String,
        数据: Option<Value>,
    },
}

/// A single owner drives the process while callers issue concurrent requests.
/// An interrupted connection never retries a request whose outcome is unknown.
#[derive(Clone)]
pub struct Codex连接 {
    命令: mpsc::Sender<命令>,
    关闭请求: mpsc::Sender<oneshot::Sender<Result<(), 连接错误>>>,
}

impl Codex连接 {
    pub fn 启动(进程: AppServerProcess) -> (Self, mpsc::Receiver<AppServerEvent>) {
        let (命令发送, 命令接收) = mpsc::channel(命令容量);
        let (关闭发送, 关闭接收) = mpsc::channel(1);
        let (事件发送, 事件接收) = mpsc::channel(事件容量);
        tokio::spawn(运行连接(进程, 命令接收, 关闭接收, 事件发送));
        (
            Self {
                命令: 命令发送,
                关闭请求: 关闭发送,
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
                内容: 服务端回复::结果(结果),
                回复: 发送,
            })
            .await
            .map_err(|_| 连接错误::已断开)?;
        接收.await.map_err(|_| 连接错误::已断开)?
    }

    /// 使用上游 JSON-RPC 错误回复拒绝或无法完成的服务端请求。
    pub async fn 回复服务端错误(
        &self,
        编号: Value,
        代码: i64,
        消息: String,
        数据: Option<Value>,
    ) -> Result<(), 连接错误> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::回复服务端 {
                编号,
                内容: 服务端回复::错误 {
                    代码, 消息, 数据
                },
                回复: 发送,
            })
            .await
            .map_err(|_| 连接错误::已断开)?;
        接收.await.map_err(|_| 连接错误::已断开)?
    }

    pub async fn 关闭(&self) -> Result<(), 连接错误> {
        let (发送, 接收) = oneshot::channel();
        self.关闭请求
            .send(发送)
            .await
            .map_err(|_| 连接错误::已断开)?;
        接收.await.map_err(|_| 连接错误::已断开)?
    }
}

async fn 运行连接(
    mut 进程: AppServerProcess,
    mut 命令接收: mpsc::Receiver<命令>,
    mut 关闭接收: mpsc::Receiver<oneshot::Sender<Result<(), 连接错误>>>,
    事件发送: mpsc::Sender<AppServerEvent>,
) {
    let mut 下一编号 = 1_u64;
    let mut 待回复: HashMap<u64, oneshot::Sender<Result<Value, 连接错误>>> = HashMap::new();
    let mut 待处理服务端请求 = HashSet::new();
    let mut 关闭回复 = None;
    let mut 待发送事件: Option<AppServerEvent> = None;
    '连接循环: loop {
        tokio::select! {
            关闭 = 关闭接收.recv() => { 关闭回复 = 关闭; break; },
            命令 = 命令接收.recv() => match 命令 {
                Some(命令::请求 { 方法, 参数, mut 回复 }) => {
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
                    let 消息 = json!({ "id": 编号, "method": 方法, "params": 参数 });
                    let 结果 = tokio::select! {
                        结果 = 进程.send(&消息) => 结果,
                        关闭 = 关闭接收.recv() => { 关闭回复 = 关闭; break '连接循环; },
                        _ = 事件发送.closed() => break '连接循环,
                        _ = 回复.closed() => break '连接循环,
                    };
                    if 结果.is_err() { break; }
                    待回复.insert(编号, 回复);
                }
                Some(命令::回复服务端 { 编号, 内容, mut 回复 }) => {
                    if 回复.is_closed() {
                        continue;
                    }
                    if !待处理服务端请求.remove(&编号.to_string()) {
                        let _ = 回复.send(Err(连接错误::服务端请求不存在));
                        continue;
                    }
                    let 消息 = match 内容 {
                        服务端回复::结果(结果) => json!({ "id": 编号, "result": 结果 }),
                        服务端回复::错误 { 代码, 消息, 数据 } => {
                            let mut 错误 = json!({ "code": 代码, "message": 消息 });
                            if let Some(数据) = 数据 { 错误["data"] = 数据; }
                            json!({ "id": 编号, "error": 错误 })
                        }
                    };
                    let 结果 = tokio::select! {
                        结果 = 进程.send(&消息) => 结果,
                        关闭 = 关闭接收.recv() => { 关闭回复 = 关闭; break '连接循环; },
                        _ = 事件发送.closed() => break '连接循环,
                        _ = 回复.closed() => break '连接循环,
                    };
                    if 结果.is_err() { let _ = 回复.send(Err(连接错误::已断开)); break; }
                    let _ = 回复.send(Ok(()));
                }
                None => break,
            },
            许可 = 事件发送.reserve(), if 待发送事件.is_some() => {
                let Ok(许可) = 许可 else { break };
                let 事件 = 待发送事件.take().expect("pending event");
                let 终止 = matches!(事件, AppServerEvent::StdoutClosed | AppServerEvent::Exited(_));
                许可.send(事件);
                if 终止 { break; }
            },
            事件 = 进程.next_event(), if 待发送事件.is_none() => match 事件 {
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
                    待发送事件 = Some(AppServerEvent::ServerRequest(消息));
                }
                Ok(事件) => 待发送事件 = Some(事件),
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
    async fn 关闭可中断阻塞的请求写入并回收进程() {
        let 进程 = test_app_server("Start-Sleep -Seconds 60", "exec sleep 60").await;
        let (连接, _事件) = Codex连接::启动(进程);
        let 请求连接 = 连接.clone();
        let 请求 = tokio::spawn(async move {
            请求连接
                .请求("test", json!({"payload":"x".repeat(2 * 1024 * 1024)}))
                .await
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!请求.is_finished(), "夹具未阻塞写入");
        tokio::time::timeout(Duration::from_secs(5), 连接.关闭())
            .await
            .expect("关闭被写入阻塞")
            .unwrap();
        assert!(matches!(请求.await.unwrap(), Err(连接错误::已断开)));
    }

    #[tokio::test]
    async fn 取消阻塞写入的请求会关闭不确定的连接() {
        let 进程 = test_app_server("Start-Sleep -Seconds 60", "exec sleep 60").await;
        let (连接, _事件) = Codex连接::启动(进程);
        let 请求连接 = 连接.clone();
        let 请求 = tokio::spawn(async move {
            请求连接
                .请求("test", json!({"payload":"x".repeat(2 * 1024 * 1024)}))
                .await
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!请求.is_finished(), "夹具未阻塞写入");
        请求.abort();
        let _ = 请求.await;
        let 结果 = tokio::time::timeout(Duration::from_secs(5), 连接.请求("other", json!({})))
            .await
            .expect("取消写入后连接仍被占用");
        assert!(matches!(结果, Err(连接错误::已断开)));
    }

    #[tokio::test]
    async fn 取消阻塞写入的审批回复会关闭不确定的连接() {
        let 进程 = test_app_server(
            r#"[Console]::Out.WriteLine('{"id":"approval-1","method":"item/commandExecution/requestApproval","params":{}}'); Start-Sleep -Seconds 60"#,
            r#"printf '%s\n' '{"id":"approval-1","method":"item/commandExecution/requestApproval","params":{}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(10), 事件.recv())
                .await
                .unwrap()
                .unwrap(),
            AppServerEvent::ServerRequest(_)
        ));
        let 回复连接 = 连接.clone();
        let 回复 = tokio::spawn(async move {
            回复连接
                .回复服务端(
                    json!("approval-1"),
                    json!({"payload":"x".repeat(2 * 1024 * 1024)}),
                )
                .await
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!回复.is_finished(), "夹具未阻塞写入");
        回复.abort();
        let _ = 回复.await;
        let 结果 = tokio::time::timeout(Duration::from_secs(5), 连接.请求("other", json!({})))
            .await
            .expect("取消审批回复后连接仍被占用");
        assert!(matches!(结果, Err(连接错误::已断开)));
    }

    #[tokio::test]
    async fn 已取消且尚未发送的请求不会执行() {
        let 进程 = test_app_server(
            r#"$request = [Console]::In.ReadLine() | ConvertFrom-Json; if ($request.method -ne 'safe' -or $request.id -ne 1) { exit 2 }; [Console]::Out.WriteLine('{"id":1,"result":{"ok":true}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; case "$request" in *'"method":"safe"'*'"id":1'*|*'"id":1'*'"method":"safe"'*) printf '%s\n' '{"id":1,"result":{"ok":true}}'; exec sleep 60 ;; *) exit 2 ;; esac"#,
        ).await;
        let (命令发送, 命令接收) = mpsc::channel(命令容量);
        let (关闭发送, 关闭接收) = mpsc::channel(1);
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
        tokio::spawn(运行连接(进程, 命令接收, 关闭接收, 事件发送));
        let 连接 = Codex连接 {
            命令: 命令发送,
            关闭请求: 关闭发送,
        };
        let 结果 = tokio::time::timeout(Duration::from_secs(10), 连接.请求("safe", json!({})))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(结果, json!({"ok": true}));
        连接.关闭().await.unwrap();
    }

    #[tokio::test]
    async fn 已取消且尚未发送的审批回复不会执行() {
        let 进程 = test_app_server(
            r#"[Console]::Out.WriteLine('{"id":"approval-1","method":"item/commandExecution/requestApproval","params":{}}'); $回复 = [Console]::In.ReadLine() | ConvertFrom-Json; if ($回复.id -ne 'approval-1' -or $回复.result.decision -ne 'decline') { exit 2 }; [Console]::Out.WriteLine('{"method":"verified"}'); Start-Sleep -Seconds 60"#,
            r#"printf '%s\n' '{"id":"approval-1","method":"item/commandExecution/requestApproval","params":{}}'; IFS= read -r reply; case "$reply" in *'"id":"approval-1"'*'"decision":"decline"'*|*'"decision":"decline"'*'"id":"approval-1"'*) ;; *) exit 2 ;; esac; printf '%s\n' '{"method":"verified"}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(10), 事件.recv())
                .await
                .unwrap()
                .unwrap(),
            AppServerEvent::ServerRequest(_)
        ));
        let (回复, 接收) = oneshot::channel();
        连接
            .命令
            .try_send(命令::回复服务端 {
                编号: json!("approval-1"),
                内容: 服务端回复::结果(json!({"decision":"accept"})),
                回复,
            })
            .unwrap();
        drop(接收);
        连接
            .回复服务端(json!("approval-1"), json!({"decision":"decline"}))
            .await
            .unwrap();
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(10), 事件.recv()).await.unwrap().unwrap(),
            AppServerEvent::Notification(value) if value["method"] == "verified"
        ));
        连接.关闭().await.unwrap();
    }

    #[tokio::test]
    async fn 慢消费者不会丢失事件或中断连接() {
        let 进程 = test_app_server(
            r#"$null = [Console]::In.ReadLine(); for ($i=0; $i -lt 32; $i++) { [Console]::Out.WriteLine('{"method":"notice","params":{"index":' + $i + '}}') }; [Console]::Out.WriteLine('{"id":1,"result":{"ok":true}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; i=0; while [ "$i" -lt 32 ]; do printf '{"method":"notice","params":{"index":%s}}\n' "$i"; i=$((i+1)); done; printf '%s\n' '{"id":1,"result":{"ok":true}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 请求连接 = 连接.clone();
        let 请求 = tokio::spawn(async move { 请求连接.请求("test", json!({})).await });
        tokio::time::sleep(Duration::from_millis(500)).await;
        for 索引 in 0..32 {
            let 消息 = tokio::time::timeout(Duration::from_secs(10), 事件.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(
                matches!(消息, AppServerEvent::Notification(value) if value["params"]["index"] == 索引)
            );
        }
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(10), 请求)
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            json!({"ok":true})
        );
        连接.关闭().await.unwrap();
    }

    #[tokio::test]
    async fn 服务端请求可返回结构化错误且不可重复回复() {
        let 进程 = test_app_server(
            r#"[Console]::Out.WriteLine('{"id":"approval-1","method":"item/tool/call","params":{}}'); $回复 = [Console]::In.ReadLine() | ConvertFrom-Json; if ($回复.id -ne 'approval-1' -or $回复.error.code -ne -32603 -or $回复.error.data.reason -ne 'denied' -or $null -ne $回复.result) { exit 2 }; [Console]::Out.WriteLine('{"method":"verified"}'); Start-Sleep -Seconds 60"#,
            r#"printf '%s\n' '{"id":"approval-1","method":"item/tool/call","params":{}}'; IFS= read -r reply; case "$reply" in *'"id":"approval-1"'*'"code":-32603'*'"reason":"denied"'*|*'"code":-32603'*'"reason":"denied"'*'"id":"approval-1"'*) ;; *) exit 2 ;; esac; printf '%s\n' '{"method":"verified"}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 请求 = tokio::time::timeout(Duration::from_secs(10), 事件.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(请求, AppServerEvent::ServerRequest(_)));
        连接
            .回复服务端错误(
                json!("approval-1"),
                -32603,
                "failed".into(),
                Some(json!({"reason":"denied"})),
            )
            .await
            .unwrap();
        assert!(matches!(
            连接.回复服务端(json!("approval-1"), json!({})).await,
            Err(连接错误::服务端请求不存在)
        ));
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(10), 事件.recv()).await.unwrap().unwrap(), AppServerEvent::Notification(value) if value["method"] == "verified")
        );
        连接.关闭().await.unwrap();
    }

    #[tokio::test]
    async fn 远端错误保留结构但不向日志泄露内容() {
        let 进程 = test_app_server(
            r#"$null = [Console]::In.ReadLine(); [Console]::Out.WriteLine('{"id":1,"error":{"code":-32000,"message":"sensitive-token"}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; printf '%s\n' '{"id":1,"error":{"code":-32000,"message":"sensitive-token"}}'; exec sleep 60"#,
        ).await;
        let (连接, _事件) = Codex连接::启动(进程);
        let 错误 = tokio::time::timeout(Duration::from_secs(10), 连接.请求("test", json!({})))
            .await
            .unwrap()
            .unwrap_err();
        assert!(!错误.to_string().contains("sensitive-token"));
        assert!(!format!("{错误:?}").contains("sensitive-token"));
        assert!(matches!(错误, 连接错误::远端(value) if value["message"] == "sensitive-token"));
        let 清理错误 = 连接错误::回收失败("sensitive-token".into());
        assert!(!清理错误.to_string().contains("sensitive-token"));
        assert!(!format!("{清理错误:?}").contains("sensitive-token"));
        连接.关闭().await.unwrap();
    }
}
