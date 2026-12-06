use std::time::{Duration, Instant};

use serde_json::{Value, json};
use thiserror::Error;

const 待确认事件上限: usize = 4096;
const 待确认字节上限: usize = 8 * 1024 * 1024;
const 最终消息回退时间: Duration = Duration::from_secs(30);

#[derive(Debug, Error)]
pub enum 轮次聚合错误 {
    #[error("A thread ID is required")]
    会话标识无效,
    #[error("Turn notification buffer exceeded its limit")]
    待确认事件超限,
    #[error("Turn start was already confirmed")]
    已确认启动,
    #[error("Codex returned a missing or invalid turn ID; the start outcome is unknown")]
    轮次标识无效,
}

/// 单个调用拥有的轮次状态。调用方按连接顺序处理通知及返回的事件。
pub struct 轮次聚合 {
    会话: String,
    轮次: Option<String>,
    已确认: bool,
    启动失败: bool,
    等待: Vec<Value>,
    等待字节: usize,
    消息: Vec<(String, String)>,
    图片: Vec<(String, Value)>,
    最终文本: Option<String>,
    完成: Option<Value>,
    失败: Option<Value>,
    回退期限: Option<Instant>,
    开始时间: Instant,
}

impl 轮次聚合 {
    pub fn 新建(会话: String) -> Result<Self, 轮次聚合错误> {
        if 会话.is_empty() {
            return Err(轮次聚合错误::会话标识无效);
        }
        Ok(Self {
            会话,
            轮次: None,
            已确认: false,
            启动失败: false,
            等待: Vec::new(),
            等待字节: 0,
            消息: Vec::new(),
            图片: Vec::new(),
            最终文本: None,
            完成: None,
            失败: None,
            回退期限: None,
            开始时间: Instant::now(),
        })
    }

    /// 启动响应确定目标轮次后，再应用此前收到的通知。
    pub fn 确认启动(&mut self, 响应: &Value) -> Result<Vec<Value>, 轮次聚合错误> {
        if self.启动失败 {
            return Err(轮次聚合错误::轮次标识无效);
        }
        if self.已确认 {
            return Err(轮次聚合错误::已确认启动);
        }
        let Some(轮次) = 响应
            .pointer("/turn/id")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
        else {
            self.启动失败 = true;
            return Err(轮次聚合错误::轮次标识无效);
        };
        self.已确认 = true;
        self.轮次 = Some(轮次.to_owned());
        let mut 事件 = vec![json!({"type":"turnStarted","turnId":轮次})];
        self.等待字节 = 0;
        for 通知 in std::mem::take(&mut self.等待) {
            self.应用(&通知, &mut 事件);
        }
        Ok(事件)
    }

    pub fn 记录通知(&mut self, 通知: Value) -> Result<Vec<Value>, 轮次聚合错误> {
        if self.启动失败 {
            return Err(轮次聚合错误::轮次标识无效);
        }
        if !self.已确认 {
            let 方法 = 通知.get("method").and_then(Value::as_str).unwrap_or("");
            let 参数 = &通知["params"];
            let 线程 = 参数
                .get("threadId")
                .or_else(|| 参数.get("thread_id"))
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty());
            if 线程.is_some_and(|v| v != self.会话)
                || (方法 != "error" && 线程 != Some(self.会话.as_str()))
            {
                return Ok(Vec::new());
            }
            let 字节 = serde_json::to_vec(&通知).map_or(待确认字节上限 + 1, |v| v.len());
            if self.等待.len() >= 待确认事件上限
                || self.等待字节.saturating_add(字节) > 待确认字节上限
            {
                return Err(轮次聚合错误::待确认事件超限);
            }
            self.等待字节 += 字节;
            self.等待.push(通知);
            return Ok(Vec::new());
        }
        let mut 事件 = Vec::new();
        self.应用(&通知, &mut 事件);
        Ok(事件)
    }

    pub fn 引导成功(&mut self, 轮次: &str) {
        if self.完成.is_none() && self.失败.is_none() && self.匹配轮次(Some(轮次)) {
            self.回退期限 = None;
        }
    }

    pub fn 回退期限(&self) -> Option<Instant> {
        self.回退期限
    }

    pub fn 检查回退(&mut self, 当前: Instant) -> bool {
        if self.完成.is_none()
            && self.失败.is_none()
            && self.回退期限.is_some_and(|期限| 当前 >= 期限)
        {
            self.回退期限 = None;
            self.完成 = Some(json!({"status":"completed"}));
            return true;
        }
        false
    }

    pub fn 错误(&self) -> Option<&Value> {
        self.失败.as_ref()
    }

    pub fn 结果(&self) -> Option<Value> {
        let 完成 = self.完成.as_ref()?;
        let 状态 = match 完成.get("status").and_then(Value::as_str) {
            Some("failed") => "failed",
            Some("interrupted") => "interrupted",
            _ => "completed",
        };
        let 文本 = self.最终文本.clone().unwrap_or_else(|| {
            self.消息
                .iter()
                .map(|(_, v)| v.trim())
                .filter(|v| !v.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n")
        });
        let 用时 = 完成
            .get("durationMs")
            .filter(|v| v.is_number())
            .cloned()
            .unwrap_or_else(|| json!(self.开始时间.elapsed().as_millis() as u64));
        let mut 结果 = json!({"threadId":self.会话,"turnId":self.轮次,"text":文本,"status":状态,"durationMs":用时});
        if 状态 == "failed"
            && let Some(错误) = 完成.get("error").filter(|v| !v.is_null())
        {
            let 文本 = 错误
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| match 错误 {
                    Value::String(v) => v.clone(),
                    Value::Object(_) => "[object Object]".into(),
                    _ => 错误.to_string(),
                });
            结果["error"] = json!(文本);
        }
        if !self.图片.is_empty() {
            结果["generatedImages"] =
                Value::Array(self.图片.iter().map(|(_, v)| v.clone()).collect());
        }
        Some(结果)
    }

    fn 匹配轮次(&self, 轮次: Option<&str>) -> bool {
        let 轮次 = 轮次.filter(|值| !值.is_empty());
        self.轮次
            .as_deref()
            .is_none_or(|当前| 轮次.is_none_or(|值| 值 == 当前))
    }

    fn 绑定通知轮次(&mut self, 轮次: Option<&str>, 事件: &mut Vec<Value>) {
        if self.轮次.is_none()
            && let Some(轮次) = 轮次.filter(|v| !v.is_empty())
        {
            self.轮次 = Some(轮次.to_owned());
            事件.push(json!({"type":"turnStarted","turnId":轮次}));
        }
    }

    fn 应用(&mut self, 通知: &Value, 事件: &mut Vec<Value>) {
        let 方法 = 通知.get("method").and_then(Value::as_str).unwrap_or("");
        let 参数 = &通知["params"];
        let 线程 = 参数
            .get("threadId")
            .or_else(|| 参数.get("thread_id"))
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty());
        if 方法 == "error" {
            if 线程.is_some_and(|v| v != self.会话)
                || !self.匹配轮次(
                    参数
                        .get("turnId")
                        .or_else(|| 参数.get("turn_id"))
                        .and_then(Value::as_str),
                )
            {
                return;
            }
            事件.push(json!({"type":"error","params":参数}));
            if 参数.get("willRetry") != Some(&Value::Bool(true)) {
                self.失败 = Some(参数.clone());
                self.回退期限 = None;
            }
            return;
        }
        if 线程 != Some(self.会话.as_str()) {
            return;
        }
        let 轮次 = if 方法 == "turn/started" || 方法 == "turn/completed" {
            参数.pointer("/turn/id").and_then(Value::as_str)
        } else {
            参数.get("turnId").and_then(Value::as_str)
        };
        if !self.匹配轮次(轮次) {
            return;
        }
        match 方法 {
            "turn/started" => self.绑定通知轮次(轮次, 事件),
            "item/completed" => {
                self.绑定通知轮次(轮次, 事件);
                self.记录条目(&参数["item"], 轮次, true, 事件);
            }
            "turn/completed" if 参数["turn"].is_object() => {
                self.绑定通知轮次(轮次, 事件);
                if let Some(条目) = 参数["turn"]["items"].as_array() {
                    for 项 in 条目 {
                        self.记录条目(项, 轮次, false, 事件);
                    }
                }
                self.回退期限 = None;
                self.完成 = Some(参数["turn"].clone());
                事件.push(json!({"type":"completed"}));
            }
            "thread/tokenUsage/updated" | "thread/goal/updated" | "thread/goal/cleared" => {
                事件.push(json!({"type":"notification","method":方法,"params":参数}))
            }
            _ => {}
        }
    }

    fn 记录条目(
        &mut self, 项: &Value, 轮次: Option<&str>, 通知: bool, 事件: &mut Vec<Value>
    ) {
        let 种类 = 项.get("type").and_then(Value::as_str).unwrap_or("");
        if 种类 == "plan" && 通知 {
            if let (Some(轮次), Some(文本)) = (轮次, 项.get("text").and_then(Value::as_str))
            {
                事件.push(json!({"type":"plan","plan":{"threadId":self.会话,"turnId":轮次,"explanation":文本,"plan":[]}}));
            }
            return;
        }
        let Some(编号) = 项
            .get("id")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
        else {
            return;
        };
        if 种类 == "agentMessage" {
            let Some(文本) = 项.get("text").and_then(Value::as_str) else {
                return;
            };
            if let Some((_, 旧)) = self.消息.iter_mut().find(|(v, _)| v == 编号) {
                *旧 = 文本.to_owned();
            } else {
                self.消息.push((编号.to_owned(), 文本.to_owned()));
            }
            let 阶段 = 项.get("phase");
            if 阶段.and_then(Value::as_str) == Some("final_answer") {
                self.最终文本 = Some(文本.to_owned());
                if 通知 && self.完成.is_none() && self.失败.is_none() {
                    self.回退期限 = Some(Instant::now() + 最终消息回退时间);
                }
            }
            if 通知 {
                let mut 消息 = json!({"id":编号,"text":文本});
                if 阶段.is_some_and(|v| v.is_null() || v == "commentary" || v == "final_answer") {
                    消息["phase"] = 阶段.unwrap().clone();
                }
                事件.push(json!({"type":"agentMessage","message":消息}));
            }
        } else if 种类 == "imageGeneration" {
            let mut 图片 = json!({"id":编号});
            for (目标, 来源) in [
                ("status", "status"),
                ("savedPath", "saved_path"),
                ("revisedPrompt", "revised_prompt"),
                ("result", "result"),
            ] {
                if let Some(值) = 项
                    .get(目标)
                    .and_then(Value::as_str)
                    .or_else(|| 项.get(来源).and_then(Value::as_str))
                    .filter(|v| !v.is_empty())
                {
                    图片[目标] = json!(值);
                }
            }
            if let Some((_, 旧)) = self.图片.iter_mut().find(|(v, _)| v == 编号) {
                *旧 = 图片.clone();
            } else {
                self.图片.push((编号.to_owned(), 图片.clone()));
            }
            if 通知 {
                事件.push(json!({"type":"imageGeneration","image":图片}));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 无效启动响应不会确认或消费缓存且保持失败状态() {
        for 响应 in [
            json!({}),
            json!({"turn":{"id":null}}),
            json!({"turn":{"id":""}}),
            json!({"turn":{"id":123}}),
            json!({"turn":"invalid"}),
        ] {
            let mut 聚合 = 轮次聚合::新建("a".into()).unwrap();
            let 旧通知 = json!({"method":"turn/completed","params":{"threadId":"a","turn":{"id":"old","status":"completed"}}});
            assert!(聚合.记录通知(旧通知.clone()).unwrap().is_empty());
            let 已缓存字节 = 聚合.等待字节;
            assert!(matches!(
                聚合.确认启动(&响应),
                Err(轮次聚合错误::轮次标识无效)
            ));
            assert!(!聚合.已确认);
            assert_eq!(聚合.轮次, None);
            assert_eq!(聚合.等待, vec![旧通知.clone()]);
            assert_eq!(聚合.等待字节, 已缓存字节);
            assert!(聚合.结果().is_none());
            assert!(matches!(
                聚合.确认启动(&json!({"turn":{"id":"new"}})),
                Err(轮次聚合错误::轮次标识无效)
            ));
            assert!(matches!(
                聚合.记录通知(旧通知),
                Err(轮次聚合错误::轮次标识无效)
            ));
            assert!(聚合.结果().is_none());
        }
    }

    #[test]
    fn 启动响应前事件按已确认轮次过滤并按序交付() {
        let mut 聚合 = 轮次聚合::新建("a".into()).unwrap();
        for (线程, 轮次, 文本) in [
            ("b", "tb", "other thread"),
            ("a", "old", "old turn"),
            ("a", "ta", "answer"),
        ] {
            assert!(聚合.记录通知(json!({"method":"item/completed","params":{"threadId":线程,"turnId":轮次,"item":{"type":"agentMessage","id":"item","text":文本,"phase":"final_answer"}}})).unwrap().is_empty());
        }
        let 事件 = 聚合.确认启动(&json!({"turn":{"id":"ta"}})).unwrap();
        assert_eq!(事件.len(), 2);
        assert_eq!(事件[0], json!({"type":"turnStarted","turnId":"ta"}));
        assert_eq!(事件[1]["message"]["text"], "answer");
        聚合.记录通知(json!({"method":"turn/completed","params":{"threadId":"b","turn":{"id":"tb","status":"failed"}}})).unwrap();
        assert!(聚合.结果().is_none());
        聚合.记录通知(json!({"method":"turn/completed","params":{"threadId":"a","turn":{"id":"ta","status":"completed","durationMs":12,"items":[]}}})).unwrap();
        assert_eq!(
            聚合.结果().unwrap(),
            json!({"threadId":"a","turnId":"ta","text":"answer","status":"completed","durationMs":12})
        );
    }

    #[test]
    fn 引导成功仅取消匹配轮次的最终消息回退() {
        let mut 聚合 = 轮次聚合::新建("a".into()).unwrap();
        聚合.确认启动(&json!({"turn":{"id":"ta"}})).unwrap();
        聚合.记录通知(json!({"method":"item/completed","params":{"threadId":"a","turnId":"ta","item":{"type":"agentMessage","id":"m","text":"first","phase":"final_answer"}}})).unwrap();
        let 期限 = 聚合.回退期限().unwrap();
        聚合.引导成功("other");
        assert_eq!(聚合.回退期限(), Some(期限));
        聚合.引导成功("ta");
        assert_eq!(聚合.回退期限(), None);
        assert!(!聚合.检查回退(期限));
        聚合.记录通知(json!({"method":"item/completed","params":{"threadId":"a","turnId":"ta","item":{"type":"agentMessage","id":"m2","text":"second","phase":"final_answer"}}})).unwrap();
        assert!(聚合.检查回退(聚合.回退期限().unwrap()));
        assert_eq!(聚合.结果().unwrap()["text"], "second");
    }

    #[test]
    fn 可重试错误不终止轮次且图片与消息保留顺序() {
        let mut 聚合 = 轮次聚合::新建("a".into()).unwrap();
        聚合.确认启动(&json!({"turn":{"id":"t"}})).unwrap();
        let 事件 = 聚合.记录通知(json!({"method":"error","params":{"threadId":"a","turnId":"t","willRetry":true,"message":"retry"}})).unwrap();
        assert_eq!(事件[0]["type"], "error");
        assert!(聚合.错误().is_none());
        聚合.记录通知(json!({"method":"item/completed","params":{"threadId":"a","turnId":"t","item":{"type":"agentMessage","id":"m","text":"first"}}})).unwrap();
        聚合.记录通知(json!({"method":"item/completed","params":{"threadId":"a","turnId":"t","item":{"type":"imageGeneration","id":"i","saved_path":"file.png"}}})).unwrap();
        聚合.记录通知(json!({"method":"turn/completed","params":{"threadId":"a","turn":{"id":"t","status":"interrupted","items":[{"type":"agentMessage","id":"m","text":"updated"}]}}})).unwrap();
        let 结果 = 聚合.结果().unwrap();
        assert_eq!(结果["text"], "updated");
        assert_eq!(结果["status"], "interrupted");
        assert_eq!(
            结果["generatedImages"],
            json!([{"id":"i","savedPath":"file.png"}])
        );
    }

    #[test]
    fn 缺少轮次标识按旧语义限于同一会话() {
        let mut 聚合 = 轮次聚合::新建("a".into()).unwrap();
        聚合.确认启动(&json!({"turn":{"id":"t"}})).unwrap();
        let 项 = json!({"type":"agentMessage","id":"m","text":"text"});
        assert!(
            聚合
                .记录通知(
                    json!({"method":"item/completed","params":{"threadId":"b","item":项}})
                )
                .unwrap()
                .is_empty()
        );
        let 事件 = 聚合
            .记录通知(json!({"method":"item/completed","params":{"threadId":"a","item":项}}))
            .unwrap();
        assert_eq!(事件.len(), 1);
        assert_eq!(事件[0]["message"]["text"], "text");
        assert!(聚合.记录通知(json!({"method":"turn/completed","params":{"threadId":"b","turn":{"status":"completed"}}})).unwrap().is_empty());
        聚合.记录通知(json!({"method":"turn/completed","params":{"threadId":"a","turn":{"status":"completed"}}})).unwrap();
        assert_eq!(聚合.结果().unwrap()["turnId"], "t");
    }
}
