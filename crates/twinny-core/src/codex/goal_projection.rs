use std::collections::{HashMap, HashSet};

use serde_json::Value;
use thiserror::Error;

const 轮次记录上限: usize = 4096;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum 目标投影错误 {
    #[error("Goal event history exceeded its limit; reconcile with Codex before continuing")]
    轮次记录超限,
}

/// 回读发起时的状态，用于丢弃已经过时的异步响应。
pub struct 回读标记 {
    代次: u64,
    版本: u64,
    轮次: Option<String>,
}

/// 只关联官方事件，不推断 Goal 何时应推进或完成。
pub struct 目标投影 {
    线程: String,
    当前轮次: Option<String>,
    已观察: HashSet<String>,
    已开始: HashSet<String>,
    已完成: HashMap<String, String>,
    暂停前已完成: HashSet<String>,
    暂停轮次: Option<String>,
    目标状态: Option<String>,
    代次: u64,
    版本: u64,
    退役轮次: HashSet<String>,
}

impl 目标投影 {
    pub fn 新建(线程: String) -> Self {
        Self {
            线程,
            当前轮次: None,
            已观察: HashSet::new(),
            已开始: HashSet::new(),
            已完成: HashMap::new(),
            暂停前已完成: HashSet::new(),
            暂停轮次: None,
            目标状态: None,
            代次: 0,
            版本: 0,
            退役轮次: HashSet::new(),
        }
    }

    pub fn 当前轮次(&self) -> Option<&str> {
        self.当前轮次.as_deref()
    }

    pub fn 目标状态(&self) -> Option<&str> {
        self.目标状态.as_deref()
    }

    /// 仅在调用方已确认重新激活 Goal 后，隔离此前激活周期的事件。
    pub fn 开始新激活周期(&mut self) {
        self.退役轮次.extend(self.已观察.iter().cloned());
        self.当前轮次 = None;
        self.暂停轮次 = None;
        self.暂停前已完成.clear();
        self.目标状态 = None;
        self.代次 = self.代次.wrapping_add(1);
        self.版本 = self.版本.wrapping_add(1);
    }

    pub fn 捕获回读标记(&self) -> 回读标记 {
        回读标记 {
            代次: self.代次,
            版本: self.版本,
            轮次: self.当前轮次.clone(),
        }
    }

    /// 只接受与发起回读时相同激活周期和状态版本的官方 Goal 快照。
    pub fn 应用回读(
        &mut self,
        标记: 回读标记,
        目标: Value,
    ) -> Result<bool, 目标投影错误> {
        if 标记.代次 != self.代次
            || 标记.版本 != self.版本
            || 标记
                .轮次
                .as_ref()
                .is_some_and(|轮次| self.当前轮次.as_ref() != Some(轮次))
            || 目标["threadId"].as_str() != Some(&self.线程)
            || 目标["status"].as_str().is_none_or(str::is_empty)
        {
            return Ok(false);
        }
        self.处理通知(
            &serde_json::json!({"method": "thread/goal/updated", "params": {
                "threadId": self.线程, "turnId": 标记.轮次, "goal": 目标
            }}),
        )?;
        Ok(true)
    }

    /// 暂停只有在已确认关联轮次及其结果时才可报告结束。
    pub fn 暂停结果(&self) -> Option<(&str, &str)> {
        if self.目标状态.as_deref() != Some("paused") {
            return None;
        }
        let 轮次 = self.暂停轮次.as_deref()?;
        Some((轮次, self.已完成.get(轮次)?.as_str()))
    }

    pub fn 处理通知(&mut self, 消息: &Value) -> Result<(), 目标投影错误> {
        let 参数 = &消息["params"];
        if 参数["threadId"].as_str() != Some(&self.线程) {
            return Ok(());
        }
        match 消息["method"].as_str() {
            Some("turn/started") => {
                let Some(轮次) = 参数
                    .pointer("/turn/id")
                    .and_then(Value::as_str)
                    .filter(|值| !值.is_empty())
                else {
                    return Ok(());
                };
                if self.退役轮次.contains(轮次) {
                    return Ok(());
                }
                if self.已开始.contains(轮次) {
                    return Ok(());
                }
                self.检查容量(轮次)?;
                self.已开始.insert(轮次.to_owned());
                if self.已完成.contains_key(轮次) {
                    if self.目标状态.as_deref() == Some("paused")
                        && self.暂停轮次.is_none()
                        && self.当前轮次.as_deref() == Some(轮次)
                        && !self.暂停前已完成.contains(轮次)
                    {
                        self.暂停轮次 = Some(轮次.to_owned());
                    }
                } else {
                    self.当前轮次 = Some(轮次.to_owned());
                    if self.目标状态.as_deref() == Some("paused") && self.暂停轮次.is_none()
                    {
                        self.暂停轮次 = Some(轮次.to_owned());
                    }
                }
            }
            Some("turn/completed") => {
                let Some(轮次) = 参数
                    .pointer("/turn/id")
                    .and_then(Value::as_str)
                    .filter(|值| !值.is_empty())
                else {
                    return Ok(());
                };
                if self.退役轮次.contains(轮次) {
                    return Ok(());
                }
                self.检查容量(轮次)?;
                if self.当前轮次.is_none() {
                    self.当前轮次 = Some(轮次.to_owned());
                }
                if let Some(状态) = 参数.pointer("/turn/status").and_then(Value::as_str) {
                    self.已完成
                        .entry(轮次.to_owned())
                        .or_insert_with(|| 状态.to_owned());
                }
            }
            Some("thread/goal/updated") => {
                if 参数.pointer("/goal/threadId").and_then(Value::as_str) != Some(&self.线程) {
                    return Ok(());
                }
                let Some(状态) = 参数.pointer("/goal/status").and_then(Value::as_str) else {
                    return Ok(());
                };
                self.版本 = self.版本.wrapping_add(1);
                if 状态 == "paused" && self.目标状态.as_deref() != Some("paused") {
                    self.暂停前已完成 = self.已完成.keys().cloned().collect();
                    self.暂停轮次 = 参数["turnId"]
                        .as_str()
                        .filter(|值| !值.is_empty())
                        .map(str::to_owned)
                        .or_else(|| {
                            self.当前轮次
                                .as_ref()
                                .filter(|值| !self.已完成.contains_key(*值))
                                .cloned()
                        });
                } else if 状态 != "paused" {
                    self.暂停轮次 = None;
                    self.暂停前已完成.clear();
                }
                self.目标状态 = Some(状态.to_owned());
            }
            Some("thread/goal/cleared") => {
                self.版本 = self.版本.wrapping_add(1);
                self.目标状态 = None;
                self.暂停轮次 = None;
                self.暂停前已完成.clear();
            }
            _ => {}
        }
        Ok(())
    }

    fn 检查容量(&mut self, 轮次: &str) -> Result<(), 目标投影错误> {
        if !self.已观察.contains(轮次) && self.已观察.len() >= 轮次记录上限 {
            return Err(目标投影错误::轮次记录超限);
        }
        self.已观察.insert(轮次.to_owned());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn 轮次事件(方法: &str, 线程: &str, 轮次: &str, 状态: &str) -> Value {
        json!({"method": 方法, "params": {"threadId": 线程, "turn": {"id": 轮次, "status": 状态}}})
    }

    fn 暂停事件(线程: &str) -> Value {
        json!({"method": "thread/goal/updated", "params": {"threadId": 线程, "goal": {"threadId": 线程, "status": "paused"}}})
    }

    #[test]
    fn 历史重复事件不能覆盖当前轮次() {
        let mut 投影 = 目标投影::新建("a".into());
        for 事件 in [
            轮次事件("turn/started", "a", "old", "inProgress"),
            轮次事件("turn/completed", "a", "old", "completed"),
            轮次事件("turn/started", "a", "new", "inProgress"),
            轮次事件("turn/started", "a", "old", "inProgress"),
            轮次事件("turn/completed", "a", "old", "completed"),
        ] {
            投影.处理通知(&事件).unwrap();
        }
        assert_eq!(投影.当前轮次(), Some("new"));
    }

    #[test]
    fn 暂停后的完成先于开始仍能关联轮次() {
        let mut 投影 = 目标投影::新建("a".into());
        投影.处理通知(&暂停事件("a")).unwrap();
        投影
            .处理通知(&轮次事件("turn/completed", "a", "one", "interrupted"))
            .unwrap();
        assert_eq!(投影.暂停结果(), None);
        投影
            .处理通知(&轮次事件("turn/started", "a", "one", "inProgress"))
            .unwrap();
        assert_eq!(投影.暂停结果(), Some(("one", "interrupted")));
    }

    #[test]
    fn 暂停前完成的旧轮次不能绑定暂停() {
        let mut 投影 = 目标投影::新建("a".into());
        投影
            .处理通知(&轮次事件("turn/completed", "a", "old", "completed"))
            .unwrap();
        投影.处理通知(&暂停事件("a")).unwrap();
        投影
            .处理通知(&轮次事件("turn/started", "a", "old", "inProgress"))
            .unwrap();
        assert_eq!(投影.暂停结果(), None);
        投影
            .处理通知(&轮次事件("turn/started", "a", "new", "inProgress"))
            .unwrap();
        投影
            .处理通知(&轮次事件("turn/completed", "a", "new", "interrupted"))
            .unwrap();
        assert_eq!(投影.暂停结果(), Some(("new", "interrupted")));
    }

    #[test]
    fn 不同线程事件隔离且状态记录有界() {
        let mut 投影 = 目标投影::新建("a".into());
        投影
            .处理通知(&轮次事件("turn/started", "b", "other", "inProgress"))
            .unwrap();
        assert_eq!(投影.当前轮次(), None);
        for 数字 in 0..轮次记录上限 {
            投影
                .处理通知(&轮次事件(
                    "turn/started",
                    "a",
                    &数字.to_string(),
                    "inProgress",
                ))
                .unwrap();
        }
        assert_eq!(
            投影.处理通知(&轮次事件("turn/started", "a", "overflow", "inProgress")),
            Err(目标投影错误::轮次记录超限)
        );
    }

    #[test]
    fn 开始和完成事件共同占用一个轮次记录() {
        let mut 投影 = 目标投影::新建("a".into());
        for 数字 in 0..轮次记录上限 {
            let 轮次 = 数字.to_string();
            投影
                .处理通知(&轮次事件("turn/started", "a", &轮次, "inProgress"))
                .unwrap();
            投影
                .处理通知(&轮次事件("turn/completed", "a", &轮次, "completed"))
                .unwrap();
        }
        assert_eq!(
            投影.处理通知(&轮次事件("turn/started", "a", "overflow", "inProgress")),
            Err(目标投影错误::轮次记录超限)
        );
    }

    #[test]
    fn 上个激活周期的延迟事件不会影响当前轮次() {
        let mut 投影 = 目标投影::新建("a".into());
        投影
            .处理通知(&轮次事件("turn/started", "a", "old", "inProgress"))
            .unwrap();
        let 旧回读 = 投影.捕获回读标记();
        投影.开始新激活周期();
        投影
            .处理通知(&轮次事件("turn/started", "a", "new", "inProgress"))
            .unwrap();
        投影
            .处理通知(&轮次事件("turn/completed", "a", "old", "interrupted"))
            .unwrap();
        assert!(
            !投影
                .应用回读(旧回读, json!({"threadId":"a", "status":"paused"}))
                .unwrap()
        );
        assert_eq!(投影.当前轮次(), Some("new"));
        assert_eq!(投影.暂停结果(), None);
    }

    #[test]
    fn 过期或其他线程的回读不会覆盖新的目标状态() {
        let mut 投影 = 目标投影::新建("a".into());
        let 过期 = 投影.捕获回读标记();
        投影.处理通知(&暂停事件("a")).unwrap();
        assert!(
            !投影
                .应用回读(过期, json!({"threadId":"a", "status":"active"}))
                .unwrap()
        );
        let 当前 = 投影.捕获回读标记();
        assert!(
            !投影
                .应用回读(当前, json!({"threadId":"b", "status":"active"}))
                .unwrap()
        );
        投影
            .处理通知(&轮次事件("turn/started", "a", "one", "inProgress"))
            .unwrap();
        投影
            .处理通知(&轮次事件("turn/completed", "a", "one", "interrupted"))
            .unwrap();
        assert_eq!(投影.暂停结果(), Some(("one", "interrupted")));
    }

    #[test]
    fn 当前轮次暂停后完成只与该轮次关联() {
        let mut 投影 = 目标投影::新建("a".into());
        投影
            .处理通知(&轮次事件("turn/started", "a", "current", "inProgress"))
            .unwrap();
        投影.处理通知(&暂停事件("a")).unwrap();
        投影
            .处理通知(&轮次事件("turn/completed", "a", "old", "interrupted"))
            .unwrap();
        assert_eq!(投影.暂停结果(), None);
        投影
            .处理通知(&轮次事件("turn/completed", "a", "current", "completed"))
            .unwrap();
        assert_eq!(投影.暂停结果(), Some(("current", "completed")));
    }

    #[test]
    fn 清除目标与别的线程事件不会制造暂停结果() {
        let mut 投影 = 目标投影::新建("a".into());
        投影
            .处理通知(&轮次事件("turn/started", "a", "current", "inProgress"))
            .unwrap();
        投影.处理通知(&暂停事件("a")).unwrap();
        投影
            .处理通知(&轮次事件(
                "turn/completed",
                "b",
                "current",
                "interrupted",
            ))
            .unwrap();
        assert_eq!(投影.暂停结果(), None);
        投影
            .处理通知(&json!({"method":"thread/goal/cleared", "params":{"threadId":"a"}}))
            .unwrap();
        投影
            .处理通知(&轮次事件(
                "turn/completed",
                "a",
                "current",
                "interrupted",
            ))
            .unwrap();
        assert_eq!(投影.目标状态(), None);
        assert_eq!(投影.暂停结果(), None);
    }

    #[tokio::test]
    #[ignore = "requires explicitly configured IKunCode test home and a real Goal request"]
    async fn 官方目标事件经过原生连接投影() {
        use crate::codex::app_server::{AppServerEvent, AppServerProcess};
        use crate::codex::connection::Codex连接;
        use crate::codex::thread::Codex会话;
        use std::time::Duration;

        let 程序 = std::env::var_os("TWINNY_TEST_CODEX").expect("test Codex binary");
        let 主目录 = std::env::var_os("TWINNY_TEST_LIVE_HOME").expect("configured IKunCode home");
        let 工作目录 = std::env::temp_dir();
        let mut 进程 =
            AppServerProcess::spawn(&程序, &工作目录, Some(std::path::Path::new(&主目录)))
                .await
                .unwrap();
        进程.initialize(99, json!({"clientInfo":{"name":"twinny-goal-smoke","version":"0.1.0"},"capabilities":{"experimentalApi":true}})).await.unwrap();
        let (连接, mut 事件) = Codex连接::启动(进程);
        let (会话, 设置) = Codex会话::新建(连接.clone(), json!({"cwd":工作目录.to_str().unwrap(),"model":"gpt-6.1-terra","modelProvider":"custom","approvalPolicy":"never","sandbox":"read-only"}).as_object().unwrap().clone()).await.unwrap();
        assert_eq!(设置["model"], "gpt-6.1-terra");
        assert_eq!(设置["modelProvider"], "custom");
        assert_eq!(设置["reasoningEffort"], "high");
        let 线程 = 会话.标识().to_owned();
        let 响应 = 会话.设置目标(json!({"objective":"Reply TWINNY_GOAL_OK and mark the goal complete using the available goal tool.","status":"active","origin":"user"}).as_object().unwrap().clone()).await.unwrap();
        let mut 投影 = 目标投影::新建(线程.clone());
        let 标记 = 投影.捕获回读标记();
        assert!(投影.应用回读(标记, 响应["goal"].clone()).unwrap());
        let 结果 = tokio::time::timeout(Duration::from_secs(90), async {
            let mut 文本 = String::new();
            let mut 完成轮次 = None;
            while let Some(事件) = 事件.recv().await {
                if let AppServerEvent::Notification(消息) = 事件 {
                    投影.处理通知(&消息).unwrap();
                    if 消息["params"]["threadId"] == 线程.as_str() {
                        if 消息["method"] == "item/agentMessage/delta" {
                            if let Some(片段) = 消息["params"]["delta"].as_str() {
                                文本.push_str(片段);
                            }
                        } else if 消息["method"] == "turn/completed" {
                            完成轮次 = 消息
                                .pointer("/params/turn/id")
                                .and_then(Value::as_str)
                                .map(str::to_owned);
                        }
                    }
                    if matches!(
                        投影.目标状态(),
                        Some("blocked" | "usageLimited" | "budgetLimited")
                    ) {
                        return (投影.目标状态().map(str::to_owned), 文本, 完成轮次);
                    }
                    if 投影.目标状态() == Some("complete")
                        && 完成轮次.as_deref() == 投影.当前轮次()
                        && 完成轮次.is_some()
                    {
                        return (Some("complete".to_owned()), 文本, 完成轮次);
                    }
                }
            }
            (None, 文本, 完成轮次)
        })
        .await;
        let _ = 会话.清除目标(Default::default()).await;
        let _ = 连接.请求("thread/archive", json!({"threadId":线程})).await;
        连接.关闭().await.unwrap();
        let (状态, 文本, 轮次) = 结果.expect("Goal event stream timed out");
        assert_eq!(状态.as_deref(), Some("complete"));
        assert!(轮次.is_some());
        assert!(文本.contains("TWINNY_GOAL_OK"));
    }
}
