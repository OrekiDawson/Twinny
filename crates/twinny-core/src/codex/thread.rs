use serde_json::{Map, Value, json};
use thiserror::Error;

use super::connection::{Codex连接, 连接错误};

#[derive(Debug, Error)]
pub enum 会话错误 {
    #[error(transparent)]
    连接(#[from] 连接错误),
    #[error("Codex returned a missing or unexpected thread ID")]
    会话标识无效,
    #[error("Thread-bound parameters cannot override threadId")]
    会话参数冲突,
    #[error("A turn ID is required")]
    轮次标识无效,
    #[error("Steer parameters cannot override expectedTurnId")]
    轮次参数冲突,
    #[error("Codex selected a different model for the thread")]
    模型不匹配 { 会话: String },
    #[error("Codex selected a different provider for the thread")]
    供应商不匹配 { 会话: String },
    #[error("Codex selected a different reasoning effort for the thread")]
    推理强度不匹配 { 会话: String },
}

/// 绑定上游确认的 Thread；状态、事件和 Goal 语义仍以上游为准。
#[derive(Clone)]
pub struct Codex会话 {
    连接: Codex连接,
    标识: String,
}

impl Codex会话 {
    /// 返回上游原始响应，避免丢失新版本协议字段。
    /// 设置不匹配时，上游可能已创建会话；错误携带其标识供调用方处理，不自动重试。
    pub async fn 新建(
        连接: Codex连接,
        参数: Map<String, Value>,
    ) -> Result<(Self, Value), 会话错误> {
        let 预期设置 = 预期模型设置::读取(&参数, true);
        let 响应 = 连接.请求("thread/start", Value::Object(参数)).await?;
        let 标识 = 响应
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .filter(|标识| !标识.is_empty())
            .ok_or(会话错误::会话标识无效)?
            .to_owned();
        预期设置.校验(&标识, &响应)?;
        Ok((Self { 连接, 标识 }, 响应))
    }

    /// 重新绑定已有 Thread 时，以官方响应确认会话身份及显式选择的模型、供应商和推理强度。
    pub async fn 恢复(
        连接: Codex连接,
        标识: &str,
        参数: Map<String, Value>,
    ) -> Result<(Self, Value), 会话错误> {
        if 标识.is_empty() {
            return Err(会话错误::会话标识无效);
        }
        let 预期设置 = 预期模型设置::读取(&参数, false);
        let 响应 = 连接.请求("thread/resume", 绑定参数(标识, 参数)?).await?;
        if 响应.pointer("/thread/id").and_then(Value::as_str) != Some(标识) {
            return Err(会话错误::会话标识无效);
        }
        预期设置.校验(标识, &响应)?;
        Ok((
            Self {
                连接,
                标识: 标识.to_owned(),
            },
            响应,
        ))
    }

    pub fn 标识(&self) -> &str {
        &self.标识
    }

    pub async fn 开始轮次(&self, 参数: Map<String, Value>) -> Result<Value, 会话错误> {
        self.会话请求("turn/start", 参数).await
    }

    pub async fn 读取(&self, 参数: Map<String, Value>) -> Result<Value, 会话错误> {
        self.会话请求("thread/read", 参数).await
    }

    /// 更新上游 Thread 的后续轮次设置。Codex 0.174.0 需要启用 experimentalApi；
    /// 由调用方处理上游不支持或拒绝的情况，不在失败时启动轮次。
    pub async fn 更新设置(&self, 参数: Map<String, Value>) -> Result<Value, 会话错误> {
        self.会话请求("thread/settings/update", 参数).await
    }

    pub async fn 引导轮次(
        &self,
        轮次: &str,
        mut 参数: Map<String, Value>,
    ) -> Result<Value, 会话错误> {
        if 轮次.is_empty() {
            return Err(会话错误::轮次标识无效);
        }
        if 参数.contains_key("expectedTurnId") {
            return Err(会话错误::轮次参数冲突);
        }
        参数.insert("expectedTurnId".into(), Value::String(轮次.into()));
        self.会话请求("turn/steer", 参数).await
    }

    pub async fn 取消轮次(&self, 轮次: &str) -> Result<Value, 会话错误> {
        if 轮次.is_empty() {
            return Err(会话错误::轮次标识无效);
        }
        self.连接
            .请求(
                "turn/interrupt",
                json!({"threadId": self.标识, "turnId": 轮次}),
            )
            .await
            .map_err(Into::into)
    }

    pub async fn 查询目标(&self) -> Result<Value, 会话错误> {
        self.会话请求("thread/goal/get", Map::new()).await
    }

    pub async fn 设置目标(&self, 参数: Map<String, Value>) -> Result<Value, 会话错误> {
        self.会话请求("thread/goal/set", 参数).await
    }

    pub async fn 清除目标(&self, 参数: Map<String, Value>) -> Result<Value, 会话错误> {
        self.会话请求("thread/goal/clear", 参数).await
    }

    async fn 会话请求(
        &self,
        方法: &str,
        参数: Map<String, Value>,
    ) -> Result<Value, 会话错误> {
        Ok(self.连接.请求(方法, 绑定参数(&self.标识, 参数)?).await?)
    }
}

struct 预期模型设置 {
    模型: Option<String>,
    供应商: Option<String>,
    推理强度: Option<String>,
    允许同供应商模型回退: bool,
}

impl 预期模型设置 {
    fn 读取(参数: &Map<String, Value>, 支持模型回退: bool) -> Self {
        let 配置 = 参数.get("config").and_then(Value::as_object);
        Self {
            模型: 参数
                .get("model")
                .and_then(Value::as_str)
                .or_else(|| 配置.and_then(|值| 值.get("model")).and_then(Value::as_str))
                .map(str::to_owned),
            供应商: 参数
                .get("modelProvider")
                .and_then(Value::as_str)
                .or_else(|| {
                    配置
                        .and_then(|值| 值.get("model_provider"))
                        .and_then(Value::as_str)
                })
                .map(str::to_owned),
            推理强度: 配置
                .and_then(|配置| 配置.get("model_reasoning_effort"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            允许同供应商模型回退: 支持模型回退
                && 参数
                    .get("allowProviderModelFallback")
                    .and_then(Value::as_bool)
                    == Some(true),
        }
    }

    fn 校验(&self, 标识: &str, 响应: &Value) -> Result<(), 会话错误> {
        if self
            .供应商
            .as_deref()
            .is_some_and(|值| 响应["modelProvider"].as_str() != Some(值))
        {
            return Err(会话错误::供应商不匹配 {
                会话: 标识.into()
            });
        }
        if !self.允许同供应商模型回退
            && self
                .模型
                .as_deref()
                .is_some_and(|值| 响应["model"].as_str() != Some(值))
        {
            return Err(会话错误::模型不匹配 {
                会话: 标识.into()
            });
        }
        if self
            .推理强度
            .as_deref()
            .is_some_and(|值| 响应["reasoningEffort"].as_str() != Some(值))
        {
            return Err(会话错误::推理强度不匹配 {
                会话: 标识.into()
            });
        }
        Ok(())
    }
}

fn 绑定参数(标识: &str, mut 参数: Map<String, Value>) -> Result<Value, 会话错误> {
    if 参数.contains_key("threadId") {
        return Err(会话错误::会话参数冲突);
    }
    参数.insert("threadId".into(), Value::String(标识.into()));
    Ok(Value::Object(参数))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codex::app_server::tests::test_app_server;
    use std::time::Duration;

    #[tokio::test]
    async fn 设置更新绑定会话并保留官方错误() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine() | ConvertFrom-Json; if ($a.method -ne 'thread/resume' -or $a.params.threadId -ne 'a') { exit 2 }; [Console]::Out.WriteLine('{"id":1,"result":{"thread":{"id":"a"}}}'); $b=[Console]::In.ReadLine() | ConvertFrom-Json; if ($b.method -ne 'thread/settings/update' -or $b.params.threadId -ne 'a' -or $b.params.model -ne 'm' -or $b.params.effort -ne 'high') { exit 2 }; [Console]::Out.WriteLine('{"id":2,"error":{"code":-32601,"message":"unsupported"}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; case "$a" in *'"method":"thread/resume"'*'"threadId":"a"'*) ;; *) exit 2;; esac; printf '%s\n' '{"id":1,"result":{"thread":{"id":"a"}}}'; IFS= read -r b; case "$b" in *'"method":"thread/settings/update"'*'"effort":"high"'*'"model":"m"'*'"threadId":"a"'*) ;; *) exit 2;; esac; printf '%s\n' '{"id":2,"error":{"code":-32601,"message":"unsupported"}}'; exec sleep 60"#,
        ).await;
        let (连接, _事件) = Codex连接::启动(进程);
        tokio::time::timeout(Duration::from_secs(10), async {
            let (会话, _) = Codex会话::恢复(连接.clone(), "a", Map::new())
                .await
                .unwrap();
            let 冲突 = json!({"threadId":"b"}).as_object().unwrap().clone();
            assert!(matches!(
                会话.更新设置(冲突).await,
                Err(会话错误::会话参数冲突)
            ));
            let 参数 = json!({"model":"m", "effort":"high"})
                .as_object()
                .unwrap()
                .clone();
            assert!(matches!(会话.更新设置(参数).await,
                Err(会话错误::连接(连接错误::远端(错误))) if 错误["code"] == -32601));
            连接.关闭().await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn 多会话命令绑定对应的官方标识() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine() | ConvertFrom-Json; if ($a.method -ne 'thread/start') { exit 2 }; [Console]::Out.WriteLine('{"id":1,"result":{"thread":{"id":"a"}}}'); $b=[Console]::In.ReadLine() | ConvertFrom-Json; if ($b.method -ne 'thread/start') { exit 2 }; [Console]::Out.WriteLine('{"id":2,"result":{"thread":{"id":"b"}}}'); $c=[Console]::In.ReadLine() | ConvertFrom-Json; if ($c.method -ne 'turn/start' -or $c.params.threadId -ne 'a') { exit 2 }; [Console]::Out.WriteLine('{"id":3,"result":{"turn":{"id":"t1"}}}'); $d=[Console]::In.ReadLine() | ConvertFrom-Json; if ($d.method -ne 'turn/steer' -or $d.params.threadId -ne 'b' -or $d.params.expectedTurnId -ne 't2') { exit 2 }; [Console]::Out.WriteLine('{"id":4,"result":{"turnId":"t2"}}'); $e=[Console]::In.ReadLine() | ConvertFrom-Json; if ($e.method -ne 'turn/interrupt' -or $e.params.threadId -ne 'a' -or $e.params.turnId -ne 't1') { exit 2 }; [Console]::Out.WriteLine('{"id":5,"result":{}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; case "$a" in *'"method":"thread/start"'*) ;; *) exit 2;; esac; printf '%s\n' '{"id":1,"result":{"thread":{"id":"a"}}}'; IFS= read -r b; case "$b" in *'"method":"thread/start"'*) ;; *) exit 2;; esac; printf '%s\n' '{"id":2,"result":{"thread":{"id":"b"}}}'; IFS= read -r c; case "$c" in *'"method":"turn/start"'*'"threadId":"a"'*|*'"threadId":"a"'*'"method":"turn/start"'*) ;; *) exit 2;; esac; printf '%s\n' '{"id":3,"result":{"turn":{"id":"t1"}}}'; IFS= read -r d; case "$d" in *'"expectedTurnId":"t2"'*'"threadId":"b"'*'"method":"turn/steer"'*|*'"method":"turn/steer"'*'"expectedTurnId":"t2"'*'"threadId":"b"'*) ;; *) exit 2;; esac; printf '%s\n' '{"id":4,"result":{"turnId":"t2"}}'; IFS= read -r e; case "$e" in *'"threadId":"a"'*'"turnId":"t1"'*'"method":"turn/interrupt"'*|*'"method":"turn/interrupt"'*'"threadId":"a"'*'"turnId":"t1"'*) ;; *) exit 2;; esac; printf '%s\n' '{"id":5,"result":{}}'; exec sleep 60"#,
        ).await;
        let (连接, _事件) = Codex连接::启动(进程);
        tokio::time::timeout(Duration::from_secs(10), async {
            let (甲, _) = Codex会话::新建(连接.clone(), Map::new()).await.unwrap();
            let (乙, _) = Codex会话::新建(连接.clone(), Map::new()).await.unwrap();
            assert_eq!(甲.标识(), "a");
            assert_eq!(乙.标识(), "b");
            let 冲突 = json!({"threadId":"b", "input":[]})
                .as_object()
                .unwrap()
                .clone();
            assert!(matches!(
                甲.开始轮次(冲突).await,
                Err(会话错误::会话参数冲突)
            ));
            let 冲突 = json!({"input":[], "expectedTurnId":"other"})
                .as_object()
                .unwrap()
                .clone();
            assert!(matches!(
                乙.引导轮次("t2", 冲突).await,
                Err(会话错误::轮次参数冲突)
            ));
            let 参数 = json!({"input":[]}).as_object().unwrap().clone();
            assert_eq!(甲.开始轮次(参数).await.unwrap()["turn"]["id"], "t1");
            乙.引导轮次("t2", json!({"input":[]}).as_object().unwrap().clone())
                .await
                .unwrap();
            甲.取消轮次("t1").await.unwrap();
            连接.关闭().await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn 恢复时拒绝不匹配的官方会话标识() {
        let 进程 = test_app_server(
            r#"$请求=[Console]::In.ReadLine() | ConvertFrom-Json; if ($请求.method -ne 'thread/resume' -or $请求.params.threadId -ne 'original') { exit 2 }; [Console]::Out.WriteLine('{"id":1,"result":{"thread":{"id":"other"}}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; case "$request" in *'"method":"thread/resume"'*'"threadId":"original"'*) ;; *) exit 2;; esac; printf '%s\n' '{"id":1,"result":{"thread":{"id":"other"}}}'; exec sleep 60"#,
        ).await;
        let (连接, _事件) = Codex连接::启动(进程);
        let 结果 = tokio::time::timeout(
            Duration::from_secs(10),
            Codex会话::恢复(连接.clone(), "original", Map::new()),
        )
        .await
        .unwrap();
        assert!(matches!(结果, Err(会话错误::会话标识无效)));
        连接.关闭().await.unwrap();
    }

    #[tokio::test]
    async fn 显式选择的模型和供应商必须与官方响应一致() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine() | ConvertFrom-Json; if ($a.method -ne 'thread/start') { exit 2 }; [Console]::Out.WriteLine('{"id":1,"result":{"thread":{"id":"model-mismatch"},"model":"other","modelProvider":"p"}}'); $b=[Console]::In.ReadLine() | ConvertFrom-Json; if ($b.method -ne 'thread/start') { exit 2 }; [Console]::Out.WriteLine('{"id":2,"result":{"thread":{"id":"provider-mismatch"},"model":"m","modelProvider":"other"}}'); $c=[Console]::In.ReadLine() | ConvertFrom-Json; if ($c.method -ne 'thread/resume') { exit 2 }; [Console]::Out.WriteLine('{"id":3,"result":{"thread":{"id":"resume"},"model":"m","modelProvider":"other"}}'); $d=[Console]::In.ReadLine() | ConvertFrom-Json; if ($d.method -ne 'thread/start') { exit 2 }; [Console]::Out.WriteLine('{"id":4,"result":{"thread":{"id":"valid"},"model":"m","modelProvider":"p"}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; case "$a" in *'"method":"thread/start"'*) ;; *) exit 2;; esac; printf '%s\n' '{"id":1,"result":{"thread":{"id":"model-mismatch"},"model":"other","modelProvider":"p"}}'; IFS= read -r b; case "$b" in *'"method":"thread/start"'*) ;; *) exit 2;; esac; printf '%s\n' '{"id":2,"result":{"thread":{"id":"provider-mismatch"},"model":"m","modelProvider":"other"}}'; IFS= read -r c; case "$c" in *'"method":"thread/resume"'*) ;; *) exit 2;; esac; printf '%s\n' '{"id":3,"result":{"thread":{"id":"resume"},"model":"m","modelProvider":"other"}}'; IFS= read -r d; case "$d" in *'"method":"thread/start"'*) ;; *) exit 2;; esac; printf '%s\n' '{"id":4,"result":{"thread":{"id":"valid"},"model":"m","modelProvider":"p"}}'; exec sleep 60"#,
        ).await;
        let (连接, _事件) = Codex连接::启动(进程);
        let 参数 = json!({"model":"m", "modelProvider":"p"})
            .as_object()
            .unwrap()
            .clone();
        let 结果 = Codex会话::新建(连接.clone(), 参数.clone()).await;
        assert!(matches!(结果, Err(会话错误::模型不匹配 { 会话 }) if 会话 == "model-mismatch"));
        let 结果 = Codex会话::新建(连接.clone(), 参数.clone()).await;
        assert!(
            matches!(结果, Err(会话错误::供应商不匹配 { 会话 }) if 会话 == "provider-mismatch")
        );
        let 结果 = Codex会话::恢复(连接.clone(), "resume", 参数.clone()).await;
        assert!(matches!(结果, Err(会话错误::供应商不匹配 { 会话 }) if 会话 == "resume"));
        let (会话, _) = Codex会话::新建(连接.clone(), 参数).await.unwrap();
        assert_eq!(会话.标识(), "valid");
        连接.关闭().await.unwrap();
    }

    #[tokio::test]
    async fn 用户显式启用的同供应商模型回退保持官方语义() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine() | ConvertFrom-Json; if ($a.method -ne 'thread/start' -or $a.params.allowProviderModelFallback -ne $true) { exit 2 }; [Console]::Out.WriteLine('{"id":1,"result":{"thread":{"id":"fallback"},"model":"other","modelProvider":"p"}}'); $b=[Console]::In.ReadLine() | ConvertFrom-Json; if ($b.method -ne 'thread/start') { exit 2 }; [Console]::Out.WriteLine('{"id":2,"result":{"thread":{"id":"wrong-provider"},"model":"other","modelProvider":"other"}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; case "$a" in *'"allowProviderModelFallback":true'*) ;; *) exit 2;; esac; printf '%s\n' '{"id":1,"result":{"thread":{"id":"fallback"},"model":"other","modelProvider":"p"}}'; IFS= read -r b; case "$b" in *'"method":"thread/start"'*) ;; *) exit 2;; esac; printf '%s\n' '{"id":2,"result":{"thread":{"id":"wrong-provider"},"model":"other","modelProvider":"other"}}'; exec sleep 60"#,
        ).await;
        let (连接, _事件) = Codex连接::启动(进程);
        let 参数 = json!({"model":"m","modelProvider":"p","allowProviderModelFallback":true})
            .as_object()
            .unwrap()
            .clone();
        let (会话, 响应) = Codex会话::新建(连接.clone(), 参数.clone()).await.unwrap();
        assert_eq!(会话.标识(), "fallback");
        assert_eq!(响应["model"], "other");
        let 结果 = Codex会话::新建(连接.clone(), 参数).await;
        assert!(matches!(结果, Err(会话错误::供应商不匹配 { 会话 }) if 会话 == "wrong-provider"));
        连接.关闭().await.unwrap();
    }

    #[tokio::test]
    async fn 显式选择的推理强度必须与官方响应一致() {
        let 进程 = test_app_server(
            r#"$请求=[Console]::In.ReadLine() | ConvertFrom-Json; if ($请求.method -ne 'thread/start' -or $请求.params.config.model_reasoning_effort -ne 'high') { exit 2 }; [Console]::Out.WriteLine('{"id":1,"result":{"thread":{"id":"effort-mismatch"},"reasoningEffort":"low"}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; case "$request" in *'"model_reasoning_effort":"high"'*'"method":"thread/start"'*|*'"method":"thread/start"'*'"model_reasoning_effort":"high"'*) ;; *) exit 2;; esac; printf '%s\n' '{"id":1,"result":{"thread":{"id":"effort-mismatch"},"reasoningEffort":"low"}}'; exec sleep 60"#,
        ).await;
        let (连接, _事件) = Codex连接::启动(进程);
        let 参数 = json!({"config":{"model_reasoning_effort":"high"}})
            .as_object()
            .unwrap()
            .clone();
        let 结果 = Codex会话::新建(连接.clone(), 参数).await;
        assert!(
            matches!(结果, Err(会话错误::推理强度不匹配 { 会话 }) if 会话 == "effort-mismatch")
        );
        连接.关闭().await.unwrap();
    }

    #[tokio::test]
    async fn 配置中的模型供应商不会被静默替换() {
        let 进程 = test_app_server(
            r#"$请求=[Console]::In.ReadLine() | ConvertFrom-Json; if ($请求.method -ne 'thread/start' -or $请求.params.config.model_provider -ne 'custom') { exit 2 }; [Console]::Out.WriteLine('{"id":1,"result":{"thread":{"id":"config-mismatch"},"model":"m","modelProvider":"openai"}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; case "$request" in *'"method":"thread/start"'*'"model_provider":"custom"'*|*'"model_provider":"custom"'*'"method":"thread/start"'*) ;; *) exit 2;; esac; printf '%s\n' '{"id":1,"result":{"thread":{"id":"config-mismatch"},"model":"m","modelProvider":"openai"}}'; exec sleep 60"#,
        ).await;
        let (连接, _事件) = Codex连接::启动(进程);
        let 参数 = json!({"config":{"model":"m", "model_provider":"custom"}})
            .as_object()
            .unwrap()
            .clone();
        let 结果 = Codex会话::新建(连接.clone(), 参数).await;
        assert!(matches!(结果, Err(会话错误::供应商不匹配 { 会话 }) if 会话 == "config-mismatch"));
        连接.关闭().await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires official Codex and configured IKunCode home; no model request"]
    async fn 官方设置更新需要实验协议() {
        use crate::codex::app_server::AppServerProcess;
        use std::path::Path;

        let 可执行文件 = std::env::var_os("TWINNY_TEST_CODEX").expect("test Codex binary");
        let 主目录 = std::env::var_os("TWINNY_TEST_LIVE_HOME").expect("configured IKunCode home");
        let 工作目录 = std::env::temp_dir();
        let mut 进程 = AppServerProcess::spawn(&可执行文件, &工作目录, Some(Path::new(&主目录)))
            .await
            .unwrap();
        进程.initialize(99, json!({"clientInfo":{"name":"twinny-settings-smoke","version":"0.1.0"},"capabilities":null})).await.unwrap();
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 消费者 = tokio::spawn(async move { while 事件.recv().await.is_some() {} });
        let (会话, _) = Codex会话::新建(连接.clone(), json!({"cwd":工作目录.to_str().unwrap(),"ephemeral":true,"model":"gpt-6.1-terra","modelProvider":"custom","config":{"model_reasoning_effort":"high"},"sandbox":"read-only","approvalPolicy":"never"}).as_object().unwrap().clone()).await.unwrap();
        let 结果 = 会话
            .更新设置(
                json!({"model":"gpt-6.1-terra","effort":"high"})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .await;
        连接.关闭().await.unwrap();
        消费者.await.unwrap();
        assert!(matches!(结果, Err(会话错误::连接(连接错误::远端(错误)))
            if 错误["message"].as_str().is_some_and(|消息| 消息.to_lowercase().contains("experimental"))));
    }

    #[tokio::test]
    #[ignore = "requires official Codex and configured IKunCode home; no model request"]
    async fn 官方临时会话验证显式模型和供应商() {
        use crate::codex::app_server::AppServerProcess;
        use std::path::Path;

        let 可执行文件 = std::env::var_os("TWINNY_TEST_CODEX").expect("test Codex binary");
        let 主目录 = std::env::var_os("TWINNY_TEST_LIVE_HOME").expect("configured IKunCode home");
        let 工作目录 = std::env::temp_dir();
        let mut 进程 = AppServerProcess::使用配置启动(
            &可执行文件,
            &工作目录,
            Some(Path::new(&主目录)),
            &[
                "features.hooks=true".into(),
                "developer_instructions=\"Twinny 参数 测试\"".into(),
                "hooks.PreToolUse=[{matcher=\"^Bash$\",hooks=[{type=\"command\",command=\"twinny-test-hook\",timeout=10}]}]".into(),
            ],
        )
        .await
        .unwrap();
        进程.initialize(99, json!({"clientInfo":{"name":"twinny-provider-smoke","version":"0.1.0"},"capabilities":{"experimentalApi":true}})).await.unwrap();
        let 配置 = 进程
            .request(100, "config/read", json!({"includeLayers":false}))
            .await
            .unwrap();
        assert_eq!(
            配置.pointer("/result/config/developer_instructions"),
            Some(&json!("Twinny 参数 测试"))
        );
        let 钩子 = 进程
            .request(
                101,
                "hooks/list",
                json!({"cwds":[工作目录.to_str().unwrap()]}),
            )
            .await
            .unwrap();
        assert!(
            钩子
                .pointer("/result/data")
                .and_then(Value::as_array)
                .is_some_and(
                    |条目| 条目
                        .iter()
                        .any(
                            |项| 项["hooks"].as_array().is_some_and(|列表| 列表.iter().any(
                                |钩子| 钩子["command"] == "twinny-test-hook"
                                    && 钩子["source"] == "sessionFlags"
                                    && 钩子["enabled"] == true
                            ))
                        )
                )
        );
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 消费者 = tokio::spawn(async move { while 事件.recv().await.is_some() {} });
        let (会话, 响应) = Codex会话::新建(连接.clone(), json!({"cwd":工作目录.to_str().unwrap(),"ephemeral":true,"model":"gpt-6.1-terra","modelProvider":"custom","config":{"model_reasoning_effort":"high"},"sandbox":"read-only","approvalPolicy":"never"}).as_object().unwrap().clone()).await.unwrap();
        assert!(!会话.标识().is_empty());
        assert_eq!(响应["reasoningEffort"], "high");
        会话
            .更新设置(
                json!({"model":"gpt-6.1-terra","effort":"high"})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .await
            .unwrap();
        let (_, 配置响应) = Codex会话::新建(连接.clone(), json!({"cwd":工作目录.to_str().unwrap(),"ephemeral":true,"config":{"model":"gpt-6.1-terra","model_provider":"custom","model_reasoning_effort":"high"},"sandbox":"read-only","approvalPolicy":"never"}).as_object().unwrap().clone()).await.unwrap();
        assert_eq!(配置响应["reasoningEffort"], "high");
        连接.关闭().await.unwrap();
        消费者.await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires official Codex binary and an isolated CODEX_HOME"]
    async fn 官方进程拒绝恢复未持久化的会话() {
        use crate::codex::app_server::AppServerProcess;
        use std::path::Path;

        let 可执行文件 = std::env::var_os("TWINNY_TEST_CODEX").expect("test Codex binary");
        let 主目录 = std::env::var_os("TWINNY_TEST_CODEX_HOME").expect("isolated test home");
        let 主目录 = Path::new(&主目录);
        let 初始化参数 = json!({"clientInfo":{"name":"twinny-recovery-smoke","version":"0.1.0"},"capabilities":null});
        let mut 进程 = AppServerProcess::spawn(&可执行文件, 主目录, Some(主目录))
            .await
            .unwrap();
        进程.initialize(99, 初始化参数.clone()).await.unwrap();
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 消费者 = tokio::spawn(async move { while 事件.recv().await.is_some() {} });
        let (会话, _) = Codex会话::新建(
            连接.clone(),
            json!({"cwd": 主目录.to_str().unwrap(), "approvalPolicy":"never"})
                .as_object()
                .unwrap()
                .clone(),
        )
        .await
        .unwrap();
        let 标识 = 会话.标识().to_owned();
        连接.关闭().await.unwrap();
        消费者.await.unwrap();

        let mut 进程 = AppServerProcess::spawn(&可执行文件, 主目录, Some(主目录))
            .await
            .unwrap();
        进程.initialize(99, 初始化参数).await.unwrap();
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 消费者 = tokio::spawn(async move { while 事件.recv().await.is_some() {} });
        let 结果 = Codex会话::恢复(连接.clone(), &标识, Map::new()).await;
        assert!(matches!(结果, Err(会话错误::连接(连接错误::远端(错误)))
            if 错误["code"] == -32600 && 错误["message"].as_str().is_some_and(|内容| 内容.contains("no rollout found"))));
        连接.关闭().await.unwrap();
        消费者.await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires configured IKunCode and two real model requests"]
    async fn 官方双会话轮次及取消竞态() {
        use crate::codex::app_server::{AppServerEvent, AppServerProcess};
        use std::path::Path;

        let 可执行文件 = std::env::var_os("TWINNY_TEST_CODEX").expect("test Codex binary");
        let 主目录 = std::env::var_os("TWINNY_TEST_LIVE_HOME").expect("configured IKunCode home");
        let 工作目录 = std::env::temp_dir();
        let mut 进程 = AppServerProcess::spawn(&可执行文件, &工作目录, Some(Path::new(&主目录)))
            .await
            .unwrap();
        进程.initialize(99, json!({"clientInfo":{"name":"twinny-isolation-smoke","version":"0.1.0"},"capabilities":null})).await.unwrap();
        let (连接, mut 原始事件) = Codex连接::启动(进程);
        let (发送, mut 事件) = tokio::sync::mpsc::unbounded_channel();
        let 消费者 = tokio::spawn(async move {
            while let Some(事件) = 原始事件.recv().await {
                if 发送.send(事件).is_err() {
                    break;
                }
            }
        });
        let 参数 = json!({"cwd":工作目录.to_str().unwrap(),"model":"gpt-6.1-terra","modelProvider":"custom","sandbox":"read-only","approvalPolicy":"never"}).as_object().unwrap().clone();
        let (甲, 甲响应) = Codex会话::新建(连接.clone(), 参数.clone()).await.unwrap();
        let (乙, 乙响应) = Codex会话::新建(连接.clone(), 参数).await.unwrap();
        for 响应 in [甲响应, 乙响应] {
            assert_eq!(响应["modelProvider"], "custom");
            assert_eq!(响应["model"], "gpt-6.1-terra");
            assert_eq!(响应["reasoningEffort"], "high");
        }
        let 乙轮次 = 乙.开始轮次(json!({"effort":"high","input":[{"type":"text","text":"Reply exactly TWINNY_SECOND_OK; do not use tools.","text_elements":[]}]}).as_object().unwrap().clone()).await.unwrap();
        let 乙轮次 = 乙轮次["turn"]["id"].as_str().unwrap();
        let 甲连接 = 甲.clone();
        let mut 甲开始 = tokio::spawn(async move {
            甲连接.开始轮次(json!({"effort":"high","input":[{"type":"text","text":"Do not use tools. Consider the implications of safe cancellation for an asynchronous process, then reply ALPHA.","text_elements":[]}]}).as_object().unwrap().clone()).await
        });
        let 结果 = tokio::time::timeout(Duration::from_secs(90), async {
            let mut 甲状态 = None;
            let mut 乙状态 = None;
            let mut 乙输出 = String::new();
            let mut 取消结果 = None;
            let mut 甲轮次 = None;
            let mut 甲事件类型 = Vec::new();
            while let Some(事件) = 事件.recv().await {
                if let AppServerEvent::Notification(消息) = 事件 {
                    let 参数 = &消息["params"];
                    if 参数["threadId"] == 甲.标识()
                        && let Some(方法) = 消息["method"].as_str()
                    {
                        let 类型 = 参数["item"]["type"].as_str().unwrap_or("");
                        甲事件类型.push(format!("{方法}:{类型}"));
                    }
                    if 参数["threadId"] == 甲.标识()
                        && 消息["method"] == "turn/started"
                        && 取消结果.is_none()
                        && let Some(编号) = 参数["turn"]["id"].as_str()
                    {
                        甲轮次 = Some(编号.to_owned());
                        取消结果 = Some(甲.取消轮次(编号).await);
                    }
                    if 参数["threadId"] == 乙.标识()
                        && 消息["method"] == "item/agentMessage/delta"
                        && let Some(内容) = 参数["delta"].as_str()
                    {
                        乙输出.push_str(内容);
                    }
                    if 消息["method"] == "turn/completed" {
                        if 参数["threadId"] == 甲.标识()
                            && 参数["turn"]["id"].as_str() == 甲轮次.as_deref()
                        {
                            甲状态 = Some(参数["turn"]["status"].clone());
                        } else if 参数["threadId"] == 乙.标识() && 参数["turn"]["id"] == 乙轮次
                        {
                            乙状态 = Some(参数["turn"]["status"].clone());
                        }
                    }
                    if 甲状态.is_some() && 乙状态.is_some() {
                        return Some((甲状态, 乙状态, 乙输出, 取消结果, 甲事件类型, 甲轮次));
                    }
                }
            }
            None
        })
        .await;
        let 启动结果 = tokio::time::timeout(Duration::from_secs(10), &mut 甲开始).await;
        if 启动结果.is_err() {
            甲开始.abort();
        }
        let mut 已归档 = true;
        for 标识 in [甲.标识(), 乙.标识()] {
            已归档 &= matches!(
                tokio::time::timeout(
                    Duration::from_secs(10),
                    连接.请求("thread/archive", json!({"threadId":标识})),
                )
                .await,
                Ok(Ok(_))
            );
        }
        连接.关闭().await.unwrap();
        消费者.await.unwrap();
        assert!(已归档, "测试会话归档失败");
        let (甲状态, 乙状态, 乙输出, 取消结果, 甲事件类型, 甲轮次) =
            结果.expect("双会话轮次超时").expect("事件流提前关闭");
        let 启动响应 = 启动结果
            .expect("启动请求超时")
            .expect("启动任务失败")
            .expect("启动轮次失败");
        assert_eq!(启动响应["turn"]["id"].as_str(), 甲轮次.as_deref());
        eprintln!("目标轮次状态={甲状态:?}，事件类型={甲事件类型:?}");
        let 取消结果 = 取消结果.expect("未收到轮次开始事件，无法验证活动轮次取消");
        if let Err(会话错误::连接(连接错误::远端(错误))) = &取消结果 {
            let 消息 = 错误["message"].as_str().unwrap_or("");
            eprintln!(
                "取消错误代码={}，无活动轮次={}，轮次不匹配={}",
                错误["code"],
                消息.contains("no active turn"),
                消息.contains("expected active turn")
            );
        }
        eprintln!(
            "轮次结果：甲={甲状态:?}，乙={乙状态:?}，乙输出匹配={}",
            乙输出.contains("TWINNY_SECOND_OK")
        );
        let 甲状态 = 甲状态.unwrap();
        取消结果.expect("活动轮次取消失败");
        assert_eq!(甲状态, "interrupted", "目标轮次未被取消");
        assert_eq!(乙状态.unwrap(), "completed");
        assert!(乙输出.contains("TWINNY_SECOND_OK"));
    }

    #[tokio::test]
    #[ignore = "requires configured IKunCode and one real model request"]
    async fn 官方活动轮次接受原生引导() {
        use crate::codex::app_server::{AppServerEvent, AppServerProcess};
        use std::path::Path;

        let 可执行文件 = std::env::var_os("TWINNY_TEST_CODEX").expect("test Codex binary");
        let 主目录 = std::env::var_os("TWINNY_TEST_LIVE_HOME").expect("configured IKunCode home");
        let 工作目录 = std::env::temp_dir();
        let mut 进程 = AppServerProcess::spawn(&可执行文件, &工作目录, Some(Path::new(&主目录)))
            .await
            .unwrap();
        进程.initialize(99, json!({"clientInfo":{"name":"twinny-steer-smoke","version":"0.1.0"},"capabilities":null})).await.unwrap();
        let (连接, mut 事件) = Codex连接::启动(进程);
        let (发送, mut 接收) = tokio::sync::mpsc::unbounded_channel();
        let 消费者 = tokio::spawn(async move {
            while let Some(项) = 事件.recv().await {
                if 发送.send(项).is_err() {
                    break;
                }
            }
        });
        let (会话, _) = Codex会话::新建(连接.clone(), json!({"cwd":工作目录.to_str().unwrap(),"model":"gpt-6.1-terra","modelProvider":"custom","config":{"model_reasoning_effort":"high"},"sandbox":"read-only","approvalPolicy":"never"}).as_object().unwrap().clone()).await.unwrap();
        let 启动会话 = 会话.clone();
        let mut 启动 = tokio::spawn(async move {
            启动会话.开始轮次(json!({"effort":"high","input":[{"type":"text","text":"Do not use tools. Briefly consider safe asynchronous task control, then answer READY.","text_elements":[]}]}).as_object().unwrap().clone()).await
        });
        let mut 轮次 = None::<String>;
        let 结果 = tokio::time::timeout(Duration::from_secs(90), async {
            let mut 引导结果 = None;
            let mut 输出 = String::new();
            while let Some(事件) = 接收.recv().await {
                if let AppServerEvent::Notification(消息) = 事件 {
                    let 参数 = &消息["params"];
                    if 参数["threadId"] != 会话.标识() { continue; }
                    if 消息["method"] == "turn/started" && 引导结果.is_none()
                        && let Some(编号) = 参数["turn"]["id"].as_str() {
                        轮次 = Some(编号.to_owned());
                        引导结果 = Some(会话.引导轮次(编号, json!({"input":[{"type":"text","text":"Instead reply TWINNY_STEER_OK. Do not use tools.","text_elements":[]}]}).as_object().unwrap().clone()).await);
                    }
                    if 消息["method"] == "item/agentMessage/delta" && let Some(片段) = 参数["delta"].as_str() { 输出.push_str(片段); }
                    if 消息["method"] == "turn/completed" && 参数["turn"]["id"].as_str() == 轮次.as_deref() {
                        return Some((参数["turn"]["status"].clone(), 引导结果, 输出));
                    }
                }
            }
            None
        }).await;
        let 启动结果 = tokio::time::timeout(Duration::from_secs(10), &mut 启动).await;
        if 启动结果.is_err() {
            启动.abort();
        }
        if 结果.is_err()
            && let Some(编号) = &轮次
        {
            let _ = tokio::time::timeout(Duration::from_secs(10), 会话.取消轮次(编号)).await;
        }
        let 已归档 = matches!(
            tokio::time::timeout(
                Duration::from_secs(10),
                连接.请求("thread/archive", json!({"threadId":会话.标识()}))
            )
            .await,
            Ok(Ok(_))
        );
        连接.关闭().await.unwrap();
        消费者.await.unwrap();
        assert!(已归档, "测试会话归档失败");
        let 启动响应 = 启动结果
            .expect("启动请求超时")
            .expect("启动任务失败")
            .expect("启动轮次失败");
        assert_eq!(启动响应["turn"]["id"].as_str(), 轮次.as_deref());
        let (状态, 引导结果, 输出) = 结果.expect("引导轮次超时").expect("事件流提前关闭");
        引导结果
            .expect("未收到轮次开始事件")
            .expect("原生 Steer 未被接受");
        assert_eq!(状态, "completed");
        assert!(输出.contains("TWINNY_STEER_OK"), "流式回复未体现引导内容");
    }

    #[tokio::test]
    #[ignore = "requires official Codex and an isolated IKunCode test home"]
    async fn 官方持久会话读取设置恢复和清除暂停目标() {
        use crate::codex::app_server::AppServerProcess;
        use std::path::Path;

        let 可执行文件 = std::env::var_os("TWINNY_TEST_CODEX").expect("test Codex binary");
        let 主目录 = std::env::var_os("TWINNY_TEST_CODEX_HOME").expect("isolated IKunCode home");
        let 工作目录 = Path::new(&主目录);
        let mut 进程 = AppServerProcess::spawn(&可执行文件, &工作目录, Some(Path::new(&主目录)))
            .await
            .unwrap();
        进程.initialize(99, json!({"clientInfo":{"name":"twinny-goal-smoke","version":"0.1.0"},"capabilities":{"experimentalApi":true}})).await.unwrap();
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 消费者 = tokio::spawn(async move { while 事件.recv().await.is_some() {} });
        let (临时会话, _) = Codex会话::新建(连接.clone(), json!({"cwd":工作目录.to_str().unwrap(),"ephemeral":true,"model":"gpt-6.1-terra","modelProvider":"custom","sandbox":"read-only","approvalPolicy":"never"}).as_object().unwrap().clone()).await.unwrap();
        let 错误 = 临时会话.查询目标().await.unwrap_err();
        assert!(matches!(错误, 会话错误::连接(连接错误::远端(错误))
            if 错误["message"].as_str().is_some_and(|内容| 内容.contains("ephemeral thread does not support goals"))));
        let (会话, 响应) = Codex会话::新建(连接.clone(), json!({"cwd":工作目录.to_str().unwrap(),"model":"gpt-6.1-terra","modelProvider":"custom","sandbox":"read-only","approvalPolicy":"never"}).as_object().unwrap().clone()).await.unwrap();
        assert_eq!(响应["modelProvider"], "custom");
        assert_eq!(响应["model"], "gpt-6.1-terra");
        assert!(会话.查询目标().await.unwrap()["goal"].is_null());
        let 目标 = 会话.设置目标(json!({"objective":"Twinny isolated protocol smoke test", "status":"paused", "origin":"user"}).as_object().unwrap().clone()).await.unwrap();
        assert_eq!(目标["goal"]["status"], "paused");
        assert_eq!(
            会话.查询目标().await.unwrap()["goal"]["objective"],
            "Twinny isolated protocol smoke test"
        );
        let 标识 = 会话.标识().to_owned();
        连接.关闭().await.unwrap();
        消费者.await.unwrap();

        let mut 进程 = AppServerProcess::spawn(&可执行文件, 工作目录, Some(Path::new(&主目录)))
            .await
            .unwrap();
        进程.initialize(99, json!({"clientInfo":{"name":"twinny-goal-smoke","version":"0.1.0"},"capabilities":{"experimentalApi":true}})).await.unwrap();
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 消费者 = tokio::spawn(async move { while 事件.recv().await.is_some() {} });
        let (会话, _) = Codex会话::恢复(连接.clone(), &标识, Map::new())
            .await
            .unwrap();
        assert_eq!(会话.查询目标().await.unwrap()["goal"]["status"], "paused");
        会话
            .清除目标(json!({"origin":"user"}).as_object().unwrap().clone())
            .await
            .unwrap();
        assert!(会话.查询目标().await.unwrap()["goal"].is_null());
        连接.关闭().await.unwrap();
        消费者.await.unwrap();
    }
}
