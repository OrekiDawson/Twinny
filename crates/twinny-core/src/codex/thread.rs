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
}

/// 绑定上游确认的 Thread；状态、事件和 Goal 语义仍以上游为准。
#[derive(Clone)]
pub struct Codex会话 {
    连接: Codex连接,
    标识: String,
}

impl Codex会话 {
    /// 返回上游原始响应，避免丢失新版本协议字段。
    pub async fn 新建(
        连接: Codex连接,
        参数: Map<String, Value>,
    ) -> Result<(Self, Value), 会话错误> {
        let 响应 = 连接.请求("thread/start", Value::Object(参数)).await?;
        let 标识 = 响应
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .filter(|标识| !标识.is_empty())
            .ok_or(会话错误::会话标识无效)?
            .to_owned();
        Ok((Self { 连接, 标识 }, 响应))
    }

    /// 重新绑定已有 Thread 时，以官方响应确认会话身份。
    pub async fn 恢复(
        连接: Codex连接,
        标识: &str,
        参数: Map<String, Value>,
    ) -> Result<(Self, Value), 会话错误> {
        if 标识.is_empty() {
            return Err(会话错误::会话标识无效);
        }
        let 响应 = 连接.请求("thread/resume", 绑定参数(标识, 参数)?).await?;
        if 响应.pointer("/thread/id").and_then(Value::as_str) != Some(标识) {
            return Err(会话错误::会话标识无效);
        }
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
