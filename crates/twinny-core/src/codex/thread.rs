use serde_json::{Map, Value, json};
use thiserror::Error;

use super::connection::{Codex连接, 连接错误};
use super::provider_switch::{
    切换失败分类, 切换核验器, 切换错误详情, 压缩响应状态
};

#[derive(Debug, Error)]
pub enum 会话错误 {
    #[error(transparent)]
    连接(#[from] 连接错误),
    #[error("{0}")]
    切换被拒绝(#[from] 切换错误详情),
    #[error("Codex returned a missing or unexpected thread ID")]
    会话标识无效,
    #[error("Thread-bound parameters cannot override threadId")]
    会话参数冲突,
    #[error("A turn ID is required")]
    轮次标识无效,
    #[error("Steer parameters cannot override expectedTurnId")]
    轮次参数冲突,
    #[error("Invalid text element byte range")]
    文本范围无效,
    #[error("Codex selected a different model for the thread")]
    模型不匹配 { 会话: String },
    #[error("Codex selected a different provider for the thread")]
    供应商不匹配 { 会话: String },
    #[error("Codex selected a different reasoning effort for the thread")]
    推理强度不匹配 { 会话: String },
}

/// 可供外部桥接保留原有 JSON-RPC 编号、取消和事件顺序的轮次请求。
pub struct 轮次请求 {
    pub 方法: &'static str,
    pub 参数: Value,
}

impl 轮次请求 {
    /// 保留客户端编号和连接的可取消请求语义；取消不代表上游未执行。
    pub async fn 发送可取消(
        &self,
        连接: &Codex连接,
        编号: Value,
    ) -> Result<u64, 连接错误> {
        连接
            .发送原始可取消(json!({"id": 编号, "method": self.方法, "params": self.参数}))
            .await
    }
}

pub enum 轮次动作 {
    开始,
    引导 { 轮次: String },
    取消 { 轮次: String },
}

pub enum 轮次输入 {
    文本(String),
    条目(Vec<Value>),
}

impl 轮次输入 {
    fn 转为条目(self) -> Vec<Value> {
        match self {
            Self::文本(文本) => vec![json!({"type":"text", "text":文本, "text_elements":[]})],
            Self::条目(条目) => 条目,
        }
    }
}

pub struct 轮次启动选项 {
    pub 输入: 轮次输入,
    pub 工作目录: String,
    pub 当前会话名称: Option<String>,
    pub 沙箱策略: Option<Value>,
    pub 模型: Option<String>,
    pub 模式: Option<String>,
    pub 推理强度: Option<String>,
}

/// 按现有产品语义构造启动参数，并保留图片等非文本输入的顺序。
pub fn 构造轮次启动(
    会话: &str, 选项: 轮次启动选项
) -> Result<轮次请求, 会话错误> {
    let mut 输入 = 选项.输入.转为条目();
    if let Some(名称) = 选项.当前会话名称 {
        let 名称 = 名称
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let 前缀 = format!("<current_thread_name>{名称}</current_thread_name>\n");
        if let Some(文本) = 输入.iter_mut().find(|项| 项["type"] == "text") {
            let 原文 = 文本
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let 新文本 = format!("{前缀}{原文}");
            if let Some(元素) = 文本.get_mut("text_elements") {
                let 元素 = 元素.as_array_mut().ok_or(会话错误::文本范围无效)?;
                for 项 in 元素 {
                    let 范围 = 项
                        .get_mut("byteRange")
                        .and_then(Value::as_object_mut)
                        .ok_or(会话错误::文本范围无效)?;
                    let 起点 = 范围
                        .get("start")
                        .and_then(Value::as_u64)
                        .and_then(|值| usize::try_from(值).ok())
                        .ok_or(会话错误::文本范围无效)?;
                    let 终点 = 范围
                        .get("end")
                        .and_then(Value::as_u64)
                        .and_then(|值| usize::try_from(值).ok())
                        .ok_or(会话错误::文本范围无效)?;
                    if 起点 > 终点
                        || 终点 > 原文.len()
                        || !原文.is_char_boundary(起点)
                        || !原文.is_char_boundary(终点)
                    {
                        return Err(会话错误::文本范围无效);
                    }
                    let 新起点 = 起点.checked_add(前缀.len()).ok_or(会话错误::文本范围无效)?;
                    let 新终点 = 终点.checked_add(前缀.len()).ok_or(会话错误::文本范围无效)?;
                    范围.insert("start".into(), json!(新起点));
                    范围.insert("end".into(), json!(新终点));
                }
            }
            if let Some(对象) = 文本.as_object_mut() {
                对象.insert("text".into(), Value::String(新文本));
            }
        } else {
            输入.insert(0, json!({"type":"text", "text":前缀, "text_elements":[]}));
        }
    }
    let mut 参数 = Map::new();
    参数.insert("input".into(), Value::Array(输入));
    参数.insert("cwd".into(), Value::String(选项.工作目录));
    参数.insert("approvalPolicy".into(), Value::String("never".into()));
    if let Some(策略) = 选项.沙箱策略 {
        参数.insert("sandboxPolicy".into(), 策略);
    }
    if let Some(模型) = 选项.模型.filter(|值| !值.is_empty()) {
        参数.insert("collaborationMode".into(), json!({
            "mode":选项.模式.unwrap_or_else(|| "default".into()),
            "settings":{"model":模型, "reasoning_effort":选项.推理强度, "developer_instructions":null}
        }));
    }
    构造轮次请求(会话, 轮次动作::开始, 参数)
}

pub fn 构造轮次引导(
    会话: &str,
    轮次: &str,
    输入: 轮次输入,
) -> Result<轮次请求, 会话错误> {
    let mut 参数 = Map::new();
    参数.insert("input".into(), Value::Array(输入.转为条目()));
    构造轮次请求(
        会话,
        轮次动作::引导 {
            轮次: 轮次.into()
        },
        参数,
    )
}

/// 只绑定调用方指定的会话与轮次；不推断远端状态，也不自动重试。
pub fn 构造轮次请求(
    会话: &str,
    动作: 轮次动作,
    mut 参数: Map<String, Value>,
) -> Result<轮次请求, 会话错误> {
    if 会话.is_empty() {
        return Err(会话错误::会话标识无效);
    }
    let 方法 = match 动作 {
        轮次动作::开始 => "turn/start",
        轮次动作::引导 { 轮次 } => {
            if 轮次.is_empty() {
                return Err(会话错误::轮次标识无效);
            }
            if 参数.contains_key("expectedTurnId") {
                return Err(会话错误::轮次参数冲突);
            }
            参数.insert("expectedTurnId".into(), Value::String(轮次));
            "turn/steer"
        }
        轮次动作::取消 { 轮次 } => {
            if 轮次.is_empty() {
                return Err(会话错误::轮次标识无效);
            }
            if 参数.contains_key("turnId") {
                return Err(会话错误::轮次参数冲突);
            }
            参数.insert("turnId".into(), Value::String(轮次));
            "turn/interrupt"
        }
    };
    Ok(轮次请求 {
        方法,
        参数: 绑定参数(会话, 参数)?,
    })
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

    /// 跨 Provider 恢复旧会话前先校验授权与参数干净度，再用目标配置校对响应。
    pub async fn 按核验器恢复(
        连接: Codex连接,
        核验器: &mut 切换核验器,
        工作目录: &str,
        附加参数: Option<&Map<String, Value>>,
    ) -> Result<(Self, Value), 会话错误> {
        let 参数 = 核验器.构造安全恢复参数(工作目录, 附加参数)?;
        let 标识 = 参数
            .get("threadId")
            .and_then(Value::as_str)
            .filter(|标识| !标识.is_empty())
            .ok_or(会话错误::会话标识无效)?
            .to_owned();
        let 响应 = match 连接.请求("thread/resume", 参数).await {
            Ok(响应) => 响应,
            Err(错误) => {
                let (分类, 摘要) = 分类连接错误(&错误);
                核验器.记录上游请求错误(分类, 摘要);
                return Err(错误.into());
            }
        };
        核验器.核验恢复响应(&响应)?;
        Ok((Self { 连接, 标识 }, 响应))
    }

    pub fn 标识(&self) -> &str {
        &self.标识
    }

    pub async fn 按核验器手动压缩(
        &self,
        核验器: &mut 切换核验器,
    ) -> Result<(Value, 压缩响应状态), 会话错误> {
        let 参数 = 核验器.构造安全手动压缩参数()?;
        if 参数.get("threadId").and_then(Value::as_str) != Some(self.标识.as_str()) {
            return Err(会话错误::会话参数冲突);
        }
        let 响应 = match self.连接.请求("thread/compact/start", 参数).await {
            Ok(响应) => 响应,
            Err(错误) => {
                let (分类, 摘要) = 分类连接错误(&错误);
                核验器.记录上游请求错误(分类, 摘要);
                return Err(错误.into());
            }
        };
        let 状态 = 核验器.核验压缩响应(&响应)?;
        Ok((响应, 状态))
    }

    pub async fn 开始轮次(&self, 参数: Map<String, Value>) -> Result<Value, 会话错误> {
        self.执行轮次请求(轮次动作::开始, 参数).await
    }

    pub async fn 读取(&self, 参数: Map<String, Value>) -> Result<Value, 会话错误> {
        self.会话请求("thread/read", 参数).await
    }

    pub async fn 引导轮次(
        &self,
        轮次: &str,
        参数: Map<String, Value>,
    ) -> Result<Value, 会话错误> {
        self.执行轮次请求(
            轮次动作::引导 {
                轮次: 轮次.into()
            },
            参数,
        )
        .await
    }

    pub async fn 取消轮次(&self, 轮次: &str) -> Result<Value, 会话错误> {
        self.执行轮次请求(
            轮次动作::取消 {
                轮次: 轮次.into()
            },
            Map::new(),
        )
        .await
    }

    async fn 执行轮次请求(
        &self,
        动作: 轮次动作,
        参数: Map<String, Value>,
    ) -> Result<Value, 会话错误> {
        let 请求 = 构造轮次请求(&self.标识, 动作, 参数)?;
        Ok(self.连接.请求(请求.方法, 请求.参数).await?)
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

fn 分类连接错误(错误: &连接错误) -> (切换失败分类, &'static str) {
    match 错误 {
        连接错误::远端(载荷) => {
            let 状态码 = 载荷.get("code").and_then(Value::as_i64);
            let 允许文本回退 = !matches!(
                状态码,
                Some(401 | 403 | 402 | 429 | 400 | 404 | -32601 | -32602)
            );
            let 文本 = [
                载荷.get("message").and_then(Value::as_str).unwrap_or(""),
                载荷
                    .pointer("/data/code")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            ]
            .join(" ")
            .to_ascii_lowercase();
            if matches!(状态码, Some(401 | 403))
                || (允许文本回退
                    && (文本.contains("unauthorized")
                        || 文本.contains("invalid_api_key")
                        || 文本.contains("auth")))
            {
                (切换失败分类::认证失败, 切换失败分类::认证失败.默认说明())
            } else if matches!(状态码, Some(402 | 429))
                || (允许文本回退
                    && (文本.contains("quota")
                        || 文本.contains("billing")
                        || 文本.contains("credit")
                        || 文本.contains("rate limit")))
            {
                (切换失败分类::额度不足, 切换失败分类::额度不足.默认说明())
            } else if matches!(状态码, Some(400 | 404 | -32601 | -32602))
                || (允许文本回退 && (文本.contains("endpoint") || 文本.contains("unsupported")))
            {
                (
                    切换失败分类::端点不兼容,
                    切换失败分类::端点不兼容.默认说明(),
                )
            } else {
                (
                    切换失败分类::网络失败,
                    "上游请求失败，已记录脱敏失败原因并保留原会话",
                )
            }
        }
        _ => (切换失败分类::网络失败, 切换失败分类::网络失败.默认说明()),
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
    use crate::codex::{
        app_server::{AppServerEvent, tests::test_app_server},
        connection::Codex事件接收器,
    };
    use std::time::Duration;

    #[test]
    fn 启动和引导保留输入及模型设置() {
        let 启动 = 构造轮次启动(
            "a",
            轮次启动选项 {
                输入: 轮次输入::条目(vec![
                    json!({"type":"localImage","path":"x","detail":null}),
                    json!({"type":"text","text":"hello","text_elements":[]}),
                ]),
                工作目录: "work".into(),
                当前会话名称: Some("A & <B> \"C\"".into()),
                沙箱策略: Some(json!({"type":"dangerFullAccess"})),
                模型: Some("model".into()),
                模式: None,
                推理强度: Some("high".into()),
            },
        )
        .unwrap();
        assert_eq!(
            启动.参数,
            json!({"threadId":"a","cwd":"work","approvalPolicy":"never", "input":[{"type":"localImage","path":"x","detail":null},{"type":"text","text":"<current_thread_name>A &amp; &lt;B&gt; \"C\"</current_thread_name>\nhello","text_elements":[]}],"sandboxPolicy":{"type":"dangerFullAccess"},"collaborationMode":{"mode":"default","settings":{"model":"model","reasoning_effort":"high","developer_instructions":null}}})
        );
        let 引导 = 构造轮次引导("b", "tb", 轮次输入::文本("next".into())).unwrap();
        assert_eq!(
            引导.参数,
            json!({"threadId":"b","expectedTurnId":"tb","input":[{"type":"text","text":"next","text_elements":[]}]})
        );
    }

    #[test]
    fn 会话名前缀平移文本元素的字节范围() {
        let 选项 = |范围: Value| 轮次启动选项 {
            输入: 轮次输入::条目(vec![
                json!({"type":"text","text":"你好 @abc!","text_elements":范围}),
            ]),
            工作目录: ".".into(),
            当前会话名称: Some("项目 &".into()),
            沙箱策略: None,
            模型: None,
            模式: None,
            推理强度: None,
        };
        let 请求 = 构造轮次启动(
            "t",
            选项(json!([
                {"byteRange":{"start":0,"end":6},"placeholder":"你好"},
                {"byteRange":{"start":7,"end":11},"placeholder":"@abc"}
            ])),
        )
        .unwrap();
        let 文本 = &请求.参数["input"][0];
        let 内容 = 文本["text"].as_str().unwrap();
        let 元素 = 文本["text_elements"].as_array().unwrap();
        for 项 in 元素 {
            let 起点 = 项["byteRange"]["start"].as_u64().unwrap() as usize;
            let 终点 = 项["byteRange"]["end"].as_u64().unwrap() as usize;
            assert_eq!(&内容[起点..终点], 项["placeholder"].as_str().unwrap());
        }
        for 范围 in [
            json!({"start":1,"end":6}),
            json!({"start":7,"end":99}),
            json!({"start":8,"end":7}),
        ] {
            assert!(matches!(
                构造轮次启动("t", 选项(json!([{"byteRange":范围}]))),
                Err(会话错误::文本范围无效)
            ));
        }
    }

    #[test]
    fn 轮次请求绑定会话和轮次并保留其余字段() {
        let 参数 = json!({"input":[{"type":"text","text":"hello"}],"extra":42})
            .as_object()
            .unwrap()
            .clone();
        let 开始 = 构造轮次请求("a", 轮次动作::开始, 参数.clone()).unwrap();
        assert_eq!(开始.方法, "turn/start");
        assert_eq!(
            开始.参数,
            json!({"threadId":"a","input":[{"type":"text","text":"hello"}],"extra":42})
        );
        let 引导 = 构造轮次请求(
            "b",
            轮次动作::引导 {
                轮次: "tb".into()
            },
            参数,
        )
        .unwrap();
        assert_eq!(引导.方法, "turn/steer");
        assert_eq!(引导.参数["threadId"], "b");
        assert_eq!(引导.参数["expectedTurnId"], "tb");
        assert_eq!(引导.参数["extra"], 42);
        let 取消 = 构造轮次请求(
            "a",
            轮次动作::取消 {
                轮次: "ta".into()
            },
            Map::new(),
        )
        .unwrap();
        assert_eq!(取消.方法, "turn/interrupt");
        assert_eq!(取消.参数, json!({"threadId":"a","turnId":"ta"}));
    }

    #[test]
    fn 轮次请求拒绝空标识和覆盖绑定() {
        assert!(matches!(
            构造轮次请求("", 轮次动作::开始, Map::new()),
            Err(会话错误::会话标识无效)
        ));
        assert!(matches!(
            构造轮次请求("a", 轮次动作::引导 { 轮次: "".into() }, Map::new()),
            Err(会话错误::轮次标识无效)
        ));
        assert!(matches!(
            构造轮次请求(
                "a",
                轮次动作::开始,
                json!({"threadId":"b"}).as_object().unwrap().clone()
            ),
            Err(会话错误::会话参数冲突)
        ));
        assert!(matches!(
            构造轮次请求(
                "a",
                轮次动作::引导 {
                    轮次: "ta".into()
                },
                json!({"expectedTurnId":"tb"}).as_object().unwrap().clone()
            ),
            Err(会话错误::轮次参数冲突)
        ));
        assert!(matches!(
            构造轮次请求(
                "a",
                轮次动作::取消 {
                    轮次: "ta".into()
                },
                json!({"turnId":"tb"}).as_object().unwrap().clone()
            ),
            Err(会话错误::轮次参数冲突)
        ));
    }

    async fn 等待并消费<F: std::future::Future>(
        事件: &mut Codex事件接收器,
        操作: F,
    ) -> Option<F::Output> {
        tokio::pin!(操作);
        loop {
            tokio::select! {
                结果 = &mut 操作 => return Some(结果),
                事件 = 事件.recv() => match 事件 {
                    Some(AppServerEvent::ServerRequest(_)) | None => return None,
                    _ => {},
                },
            }
        }
    }

    async fn 清理已创建会话(
        连接: &Codex连接,
        事件: &mut Codex事件接收器,
        标识: &str,
    ) -> bool {
        let 归档 = 连接.请求("thread/archive", json!({"threadId":标识}));
        let 结果 = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::pin!(归档);
            loop {
                tokio::select! {
                    结果 = &mut 归档 => return 结果.is_ok(),
                    项 = 事件.recv() => if 项.is_none() { return false },
                }
            }
        })
        .await
        .unwrap_or(false);
        let _ = 连接.关闭().await;
        结果
    }

    type 双会话结果 = (String, String, String, bool);
    type 双会话观察器 = (
        tokio::sync::oneshot::Sender<String>,
        tokio::sync::oneshot::Receiver<String>,
        tokio::sync::oneshot::Receiver<双会话结果>,
        tokio::sync::oneshot::Receiver<()>,
        tokio::task::JoinHandle<()>,
    );

    fn 观察双会话(
        mut 事件: Codex事件接收器,
        甲: String,
        乙: String,
        确认: Option<tokio::sync::mpsc::Sender<String>>,
    ) -> 双会话观察器 {
        let (目标发送, mut 目标接收) = tokio::sync::oneshot::channel::<String>();
        let (开始发送, 开始接收) = tokio::sync::oneshot::channel();
        let (完成发送, 完成接收) = tokio::sync::oneshot::channel();
        let (失败发送, 失败接收) = tokio::sync::oneshot::channel();
        let 消费者 = tokio::spawn(async move {
            let mut 开始发送 = Some(开始发送);
            let mut 完成发送 = Some(完成发送);
            let mut 失败发送 = Some(失败发送);
            let mut 目标 = None::<String>;
            let mut 目标接收中 = true;
            let mut 轮次输出 = std::collections::HashMap::<
                (String, String),
                (std::collections::VecDeque<u8>, bool),
            >::new();
            let mut 轮次状态 = std::collections::HashMap::<String, String>::new();
            let mut 甲轮次 = None::<String>;
            let mut 甲状态 = None::<String>;
            let mut 乙状态 = None::<String>;
            const 标记: &[u8] = b"TWINNY_SECOND_OK";
            loop {
                let 事件 = tokio::select! {
                    结果 = &mut 目标接收, if 目标接收中 => {
                        目标接收中 = false;
                        match 结果 {
                            Ok(编号) => 目标 = Some(编号),
                            Err(_) => { if let Some(发送) = 失败发送.take() { let _ = 发送.send(()); } }
                        }
                        if let Some(编号) = &目标 {
                            乙状态 = 轮次状态.get(编号).cloned();
                            if let (Some(甲状态), Some(乙状态)) = (&甲状态, &乙状态)
                                && let Some(发送) = 完成发送.take()
                            {
                                let 匹配 = 轮次输出.iter().any(|((轮次, _), (_, 匹配))| 轮次 == 编号 && *匹配);
                                let _ = 发送.send((甲状态.clone(), 乙状态.clone(), 编号.clone(), 匹配));
                            }
                        }
                        continue;
                    }
                    事件 = 事件.recv() => 事件,
                };
                let Some(事件) = 事件 else { break };
                if matches!(事件, AppServerEvent::ServerRequest(_)) {
                    if let Some(发送) = 失败发送.take() {
                        let _ = 发送.send(());
                    }
                    continue;
                }
                let AppServerEvent::Notification(消息) = 事件 else {
                    continue;
                };
                if let Some(确认) = &确认
                    && 消息["method"] == "test/consume"
                    && let Some(阶段) = 消息["params"]["stage"].as_str()
                    && 确认.try_send(阶段.to_owned()).is_err()
                    && let Some(发送) = 失败发送.take()
                {
                    let _ = 发送.send(());
                }
                let 参数 = &消息["params"];
                if 参数["threadId"] == 甲
                    && 消息["method"] == "turn/started"
                    && 甲轮次.is_none()
                    && let Some(编号) = 参数["turn"]["id"].as_str()
                {
                    甲轮次 = Some(编号.to_owned());
                    if let Some(发送) = 开始发送.take() {
                        let _ = 发送.send(编号.to_owned());
                    }
                }
                if 参数["threadId"] == 乙
                    && 消息["method"] == "item/agentMessage/delta"
                    && let (Some(轮次), Some(条目), Some(片段)) = (
                        参数["turnId"].as_str(),
                        参数["itemId"].as_str(),
                        参数["delta"].as_str(),
                    )
                    && (目标.is_none() || Some(轮次) == 目标.as_deref())
                {
                    let 键 = (轮次.to_owned(), 条目.to_owned());
                    if 轮次.len() > 1024
                        || 条目.len() > 1024
                        || (轮次输出.len() >= 64 && !轮次输出.contains_key(&键))
                    {
                        if let Some(发送) = 失败发送.take() {
                            let _ = 发送.send(());
                        }
                    } else {
                        let (窗口, 匹配) = 轮次输出.entry(键).or_default();
                        for 字节 in 片段.bytes() {
                            窗口.push_back(字节);
                            if 窗口.len() > 标记.len() {
                                窗口.pop_front();
                            }
                            if 窗口.len() == 标记.len()
                                && 窗口.iter().copied().eq(标记.iter().copied())
                            {
                                *匹配 = true;
                            }
                        }
                    }
                }
                if 消息["method"] == "turn/completed" {
                    if 参数["threadId"] == 甲 && 参数["turn"]["id"].as_str() == 甲轮次.as_deref()
                    {
                        甲状态 = 参数["turn"]["status"].as_str().map(str::to_owned);
                    } else if 参数["threadId"] == 乙
                        && let (Some(轮次), Some(状态)) =
                            (参数["turn"]["id"].as_str(), 参数["turn"]["status"].as_str())
                    {
                        if 轮次.len() > 1024
                            || 状态.len() > 1024
                            || (轮次状态.len() >= 64 && !轮次状态.contains_key(轮次))
                        {
                            if let Some(发送) = 失败发送.take() {
                                let _ = 发送.send(());
                            }
                        } else {
                            轮次状态.insert(轮次.to_owned(), 状态.to_owned());
                            if Some(轮次) == 目标.as_deref() {
                                乙状态 = Some(状态.to_owned());
                            }
                        }
                    }
                }
                if let (Some(甲状态), Some(乙状态), Some(乙轮次)) = (&甲状态, &乙状态, &目标)
                    && let Some(发送) = 完成发送.take()
                {
                    let 匹配 = 轮次输出
                        .iter()
                        .any(|((轮次, _), (_, 匹配))| 轮次 == 乙轮次 && *匹配);
                    let _ = 发送.send((甲状态.clone(), 乙状态.clone(), 乙轮次.clone(), 匹配));
                }
            }
        });
        (目标发送, 开始接收, 完成接收, 失败接收, 消费者)
    }

    #[tokio::test]
    async fn 目标交付前短增量突发按轮次和条目聚合() {
        let 进程 = test_app_server(
            r#"for ($batch=0; $batch -lt 4; $batch++) { for ($i=0; $i -lt 25; $i++) { [Console]::Out.WriteLine('{"method":"item/agentMessage/delta","params":{"threadId":"b","turnId":"tb","itemId":"ib","delta":"x"}}') }; [Console]::Out.WriteLine('{"method":"test/consume","params":{"stage":"batch"}}'); $ack=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":'+$ack.id+',"result":{}}') }; [Console]::Out.WriteLine('{"method":"item/agentMessage/delta","params":{"threadId":"b","turnId":"tb","itemId":"ib","delta":"TWINNY_SECOND_OK"}}'); [Console]::Out.WriteLine('{"method":"test/consume","params":{"stage":"burst"}}'); $req=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"a","turn":{"id":"ta"}}}'); [Console]::Out.WriteLine('{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"ta","status":"interrupted"}}}'); [Console]::Out.WriteLine('{"method":"turn/completed","params":{"threadId":"b","turn":{"id":"tb","status":"completed"}}}'); [Console]::Out.WriteLine('{"id":'+$req.id+',"result":{}}'); Start-Sleep -Seconds 60"#,
            r#"batch=1; while [ "$batch" -le 4 ]; do i=0; while [ "$i" -lt 25 ]; do printf '%s\n' '{"method":"item/agentMessage/delta","params":{"threadId":"b","turnId":"tb","itemId":"ib","delta":"x"}}'; i=$((i+1)); done; printf '%s\n' '{"method":"test/consume","params":{"stage":"batch"}}'; IFS= read -r ack; printf '{"id":%s,"result":{}}\n' "$batch"; batch=$((batch+1)); done; printf '%s\n' '{"method":"item/agentMessage/delta","params":{"threadId":"b","turnId":"tb","itemId":"ib","delta":"TWINNY_SECOND_OK"}}' '{"method":"test/consume","params":{"stage":"burst"}}'; IFS= read -r req; printf '%s\n' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"ta"}}}' '{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"ta","status":"interrupted"}}}' '{"method":"turn/completed","params":{"threadId":"b","turn":{"id":"tb","status":"completed"}}}' '{"id":5,"result":{}}'; exec sleep 60"#,
        ).await;
        let (连接, 事件) = Codex连接::启动(进程);
        let (确认发送, mut 确认接收) = tokio::sync::mpsc::channel(1);
        let (目标, _开始, 完成, mut 失败, 消费者) =
            观察双会话(事件, "a".into(), "b".into(), Some(确认发送));
        tokio::time::timeout(Duration::from_secs(10), async {
            for _ in 0..4 {
                assert_eq!(确认接收.recv().await.as_deref(), Some("batch"));
                连接.请求("continue", json!({})).await.unwrap();
            }
            assert_eq!(确认接收.recv().await.as_deref(), Some("burst"));
            assert!(失败.try_recv().is_err());
            目标.send("tb".into()).unwrap();
            连接.请求("continue", json!({})).await.unwrap();
            assert_eq!(
                完成.await.unwrap(),
                ("interrupted".into(), "completed".into(), "tb".into(), true)
            );
        })
        .await
        .unwrap();
        assert!(matches!(连接.关闭().await, Ok(())));
        消费者.await.unwrap();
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
            assert!(matches!(连接.关闭().await, Ok(())));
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
        assert!(matches!(连接.关闭().await, Ok(())));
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
        assert!(matches!(连接.关闭().await, Ok(())));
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
        assert!(matches!(连接.关闭().await, Ok(())));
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
        assert!(matches!(连接.关闭().await, Ok(())));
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
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    #[ignore = "requires official Codex and configured IKunCode home; no model request"]
    async fn 官方临时会话验证显式模型和供应商() {
        use crate::codex::app_server::AppServerProcess;
        use std::path::Path;

        let 可执行文件 = std::env::var_os("TWINNY_TEST_CODEX").expect("test Codex binary");
        let 主目录 = std::env::var_os("TWINNY_TEST_LIVE_HOME").expect("configured IKunCode home");
        let 模型 = std::env::var("TWINNY_TEST_MODEL").expect("test model");
        let 供应商 = std::env::var("TWINNY_TEST_MODEL_PROVIDER").expect("test model provider");
        let 强度 = std::env::var("TWINNY_TEST_REASONING_EFFORT").unwrap_or_else(|_| "high".into());
        let 工作目录 = std::env::temp_dir();
        let mut 进程 = AppServerProcess::spawn(&可执行文件, &工作目录, Some(Path::new(&主目录)))
            .await
            .unwrap();
        进程.initialize(99, json!({"clientInfo":{"name":"twinny-provider-smoke","version":"0.1.0"},"capabilities":null})).await.unwrap();
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 消费者 = tokio::spawn(async move { while 事件.recv().await.is_some() {} });
        let (会话, 响应) = Codex会话::新建(连接.clone(), json!({"cwd":工作目录.to_str().unwrap(),"ephemeral":true,"model":模型,"modelProvider":供应商,"config":{"model_reasoning_effort":强度.clone()},"sandbox":"read-only","approvalPolicy":"never"}).as_object().unwrap().clone()).await.unwrap();
        assert!(!会话.标识().is_empty());
        assert_eq!(响应["reasoningEffort"], 强度);
        let (_, 配置响应) = Codex会话::新建(连接.clone(), json!({"cwd":工作目录.to_str().unwrap(),"ephemeral":true,"config":{"model":"gpt-6.1-terra","model_provider":"custom","model_reasoning_effort":"high"},"sandbox":"read-only","approvalPolicy":"never"}).as_object().unwrap().clone()).await.unwrap();
        assert_eq!(配置响应["reasoningEffort"], "high");
        assert!(matches!(连接.关闭().await, Ok(())));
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
        assert!(matches!(连接.关闭().await, Ok(())));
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
        assert!(matches!(连接.关闭().await, Ok(())));
        消费者.await.unwrap();
    }

    #[tokio::test]
    async fn 意外审批通知失败后仍可归档会话() {
        let 进程 = test_app_server(
            r#"[Console]::Out.WriteLine('{"id":"approval","method":"item/commandExecution/requestApproval","params":{}}'); for ($i=0; $i -lt 2; $i++) { $请求=[Console]::In.ReadLine() | ConvertFrom-Json; if ($请求.method -ne 'thread/archive') { exit 2 }; [Console]::Out.WriteLine('{"id":' + $请求.id + ',"result":{}}') }; Start-Sleep -Seconds 60"#,
            r#"printf '%s\n' '{"id":"approval","method":"item/commandExecution/requestApproval","params":{}}'; IFS= read -r first_archive_request; IFS= read -r second_archive_request; case "$first_archive_request$second_archive_request" in *'"method":"thread/archive"'*'"method":"thread/archive"'*) ;; *) exit 2;; esac; printf '%s\n' '{"id":1,"result":{}}' '{"id":2,"result":{}}'; exec sleep 60"#,
        ).await;
        let (连接, 事件) = Codex连接::启动(进程);
        let (_目标, _开始, _完成, 失败, 消费者) =
            观察双会话(事件, "a".into(), "b".into(), None);
        tokio::time::timeout(Duration::from_secs(10), 失败)
            .await
            .unwrap()
            .unwrap();
        // 夹具需要两次请求后才回复，故并发归档。
        let (甲, 乙) = tokio::join!(
            连接.请求("thread/archive", json!({"threadId":"a"})),
            连接.请求("thread/archive", json!({"threadId":"b"}))
        );
        assert!(甲.is_ok() && 乙.is_ok());
        assert!(matches!(连接.关闭().await, Ok(())));
        消费者.await.unwrap();
    }

    #[tokio::test]
    async fn 乙验收只接受目标轮次且不拼接不同条目() {
        let 进程 = test_app_server(
            r#"$请求=[Console]::In.ReadLine() | ConvertFrom-Json; $消息=@('{"method":"turn/started","params":{"threadId":"a","turn":{"id":"ta"}}}','{"method":"item/agentMessage/delta","params":{"threadId":"b","turnId":"tb","itemId":"one","delta":"TWINNY_SECOND_"}}','{"method":"item/agentMessage/delta","params":{"threadId":"b","turnId":"tb","itemId":"two","delta":"OK"}}','{"method":"item/agentMessage/delta","params":{"threadId":"b","turnId":"old","itemId":"x","delta":"TWINNY_SECOND_OK"}}','{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"ta","status":"interrupted"}}}','{"method":"turn/completed","params":{"threadId":"b","turn":{"id":"old","status":"failed"}}}','{"method":"turn/completed","params":{"threadId":"b","turn":{"id":"tb","status":"completed"}}}'); foreach ($行 in $消息) { [Console]::Out.WriteLine($行) }; [Console]::Out.WriteLine('{"id":' + $请求.id + ',"result":{}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; printf '%s\n' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"ta"}}}' '{"method":"item/agentMessage/delta","params":{"threadId":"b","turnId":"tb","itemId":"one","delta":"TWINNY_SECOND_"}}' '{"method":"item/agentMessage/delta","params":{"threadId":"b","turnId":"tb","itemId":"two","delta":"OK"}}' '{"method":"item/agentMessage/delta","params":{"threadId":"b","turnId":"old","itemId":"x","delta":"TWINNY_SECOND_OK"}}' '{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"ta","status":"interrupted"}}}' '{"method":"turn/completed","params":{"threadId":"b","turn":{"id":"old","status":"failed"}}}' '{"method":"turn/completed","params":{"threadId":"b","turn":{"id":"tb","status":"completed"}}}' '{"id":1,"result":{}}'; exec sleep 60"#,
        ).await;
        let (连接, 事件) = Codex连接::启动(进程);
        let (目标, 开始, 完成, _失败, 消费者) = 观察双会话(事件, "a".into(), "b".into(), None);
        连接.请求("probe", json!({})).await.unwrap();
        assert_eq!(开始.await.unwrap(), "ta");
        目标.send("tb".into()).unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(10), 完成)
                .await
                .unwrap()
                .unwrap(),
            ("interrupted".into(), "completed".into(), "tb".into(), false)
        );
        assert!(matches!(连接.关闭().await, Ok(())));
        消费者.await.unwrap();
    }

    #[tokio::test]
    async fn 双会话验收在等待启动和取消响应时持续消费事件() {
        let 进程 = test_app_server(
            r#"$乙启动请求=[Console]::In.ReadLine() | ConvertFrom-Json; for ($通知计数=0; $通知计数 -lt 40; $通知计数++) { [Console]::Out.WriteLine('{"method":"notice"}') }; [Console]::Out.WriteLine('{"method":"test/consume","params":{"stage":"start"}}'); $ack=[Console]::In.ReadLine() | ConvertFrom-Json; if ($ack.method -ne 'test/ack' -or $ack.params.stage -ne 'start') { exit 3 }; [Console]::Out.WriteLine('{"id":' + $ack.id + ',"result":{}}'); [Console]::Out.WriteLine('{"id":' + $乙启动请求.id + ',"result":{"turn":{"id":"tb"}}}'); $甲启动请求=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"a","turn":{"id":"ta"}}}'); [Console]::Out.WriteLine('{"id":' + $甲启动请求.id + ',"result":{"turn":{"id":"ta"}}}'); $cancel=[Console]::In.ReadLine() | ConvertFrom-Json; if ($cancel.method -ne 'turn/interrupt' -or $cancel.params.threadId -ne 'a' -or $cancel.params.turnId -ne 'ta') { exit 2 }; for ($通知计数=0; $通知计数 -lt 40; $通知计数++) { [Console]::Out.WriteLine('{"method":"notice"}') }; [Console]::Out.WriteLine('{"method":"test/consume","params":{"stage":"cancel"}}'); $ack=[Console]::In.ReadLine() | ConvertFrom-Json; if ($ack.method -ne 'test/ack' -or $ack.params.stage -ne 'cancel') { exit 4 }; [Console]::Out.WriteLine('{"id":' + $ack.id + ',"result":{}}'); [Console]::Out.WriteLine('{"method":"item/agentMessage/delta","params":{"threadId":"b","turnId":"tb","itemId":"ib","delta":"TWINNY_SECOND_"}}'); [Console]::Out.WriteLine('{"method":"item/agentMessage/delta","params":{"threadId":"b","turnId":"tb","itemId":"ib","delta":"OK"}}'); [Console]::Out.WriteLine('{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"ta","status":"interrupted"}}}'); [Console]::Out.WriteLine('{"method":"turn/completed","params":{"threadId":"b","turn":{"id":"tb","status":"completed"}}}'); [Console]::Out.WriteLine('{"id":' + $cancel.id + ',"result":{}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r second_turn_start_request; notice_count=0; while [ "$notice_count" -lt 40 ]; do printf '%s\n' '{"method":"notice"}'; notice_count=$((notice_count+1)); done; printf '%s\n' '{"method":"test/consume","params":{"stage":"start"}}'; IFS= read -r ack; case "$ack" in *'"method":"test/ack"'*'"stage":"start"'*|*'"stage":"start"'*'"method":"test/ack"'*) ;; *) exit 3;; esac; printf '%s\n' '{"id":2,"result":{}}' '{"id":1,"result":{"turn":{"id":"tb"}}}'; IFS= read -r first_turn_start_request; printf '%s\n' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"ta"}}}' '{"id":3,"result":{"turn":{"id":"ta"}}}'; IFS= read -r cancel; case "$cancel" in *'"method":"turn/interrupt"'*'"threadId":"a"'*'"turnId":"ta"'*|*'"threadId":"a"'*'"turnId":"ta"'*'"method":"turn/interrupt"'*) ;; *) exit 2;; esac; notice_count=0; while [ "$notice_count" -lt 40 ]; do printf '%s\n' '{"method":"notice"}'; notice_count=$((notice_count+1)); done; printf '%s\n' '{"method":"test/consume","params":{"stage":"cancel"}}'; IFS= read -r ack; case "$ack" in *'"method":"test/ack"'*'"stage":"cancel"'*|*'"stage":"cancel"'*'"method":"test/ack"'*) ;; *) exit 4;; esac; printf '%s\n' '{"id":5,"result":{}}' '{"method":"item/agentMessage/delta","params":{"threadId":"b","turnId":"tb","itemId":"ib","delta":"TWINNY_SECOND_"}}' '{"method":"item/agentMessage/delta","params":{"threadId":"b","turnId":"tb","itemId":"ib","delta":"OK"}}' '{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"ta","status":"interrupted"}}}' '{"method":"turn/completed","params":{"threadId":"b","turn":{"id":"tb","status":"completed"}}}' '{"id":4,"result":{}}'; exec sleep 60"#,
        ).await;
        let (连接, 事件) = Codex连接::启动(进程);
        let 甲 = Codex会话 {
            连接: 连接.clone(),
            标识: "a".into(),
        };
        let 乙 = Codex会话 {
            连接: 连接.clone(),
            标识: "b".into(),
        };
        let (确认发送, mut 确认接收) = tokio::sync::mpsc::channel::<String>(2);
        let (目标, 开始, 完成, _失败, 消费者) =
            观察双会话(事件, "a".into(), "b".into(), Some(确认发送));
        let 确认连接 = 连接.clone();
        let 确认任务 = tokio::spawn(async move {
            while let Some(阶段) = 确认接收.recv().await {
                确认连接
                    .请求("test/ack", json!({"stage":阶段}))
                    .await
                    .unwrap();
            }
        });
        tokio::time::timeout(Duration::from_secs(10), async {
            assert_eq!(乙.开始轮次(Map::new()).await.unwrap()["turn"]["id"], "tb");
            目标.send("tb".into()).unwrap();
            assert_eq!(甲.开始轮次(Map::new()).await.unwrap()["turn"]["id"], "ta");
            let 轮次 = 开始.await.unwrap();
            甲.取消轮次(&轮次).await.unwrap();
            assert_eq!(
                完成.await.unwrap(),
                ("interrupted".into(), "completed".into(), "tb".into(), true)
            );
        })
        .await
        .expect("事件未与 RPC 并发消费");
        assert!(matches!(连接.关闭().await, Ok(())));
        消费者.await.unwrap();
        确认任务.await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires configured IKunCode and two real model requests"]
    async fn 官方双会话轮次及取消竞态() {
        use crate::codex::app_server::AppServerProcess;
        use std::path::Path;

        let 可执行文件 = std::env::var_os("TWINNY_TEST_CODEX").expect("test Codex binary");
        let 主目录 = std::env::var_os("TWINNY_TEST_LIVE_HOME").expect("configured IKunCode home");
        let 模型 = std::env::var("TWINNY_TEST_MODEL").expect("test model");
        let 供应商 = std::env::var("TWINNY_TEST_MODEL_PROVIDER").expect("test model provider");
        let 强度 = std::env::var("TWINNY_TEST_REASONING_EFFORT").unwrap_or_else(|_| "high".into());
        let 工作目录 = std::env::temp_dir();
        let mut 进程 = AppServerProcess::spawn(&可执行文件, &工作目录, Some(Path::new(&主目录)))
            .await
            .unwrap();
        进程.initialize(99, json!({"clientInfo":{"name":"twinny-isolation-smoke","version":"0.1.0"},"capabilities":null})).await.unwrap();
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 参数 = json!({"cwd":工作目录.to_str().unwrap(),"model":模型.clone(),"modelProvider":供应商.clone(),"sandbox":"read-only","approvalPolicy":"never"}).as_object().unwrap().clone();
        let (甲, 甲响应) = 等待并消费(&mut 事件, Codex会话::新建(连接.clone(), 参数.clone()))
            .await
            .expect("事件流提前关闭")
            .unwrap();
        let (乙, 乙响应) = match 等待并消费(&mut 事件, Codex会话::新建(连接.clone(), 参数)).await
        {
            Some(Ok(结果)) => 结果,
            _ => {
                let 已归档 = 清理已创建会话(&连接, &mut 事件, 甲.标识()).await;
                panic!("创建乙会话失败或收到意外审批；甲归档结果: {已归档}");
            }
        };
        let 响应匹配 = [甲响应, 乙响应].iter().all(|响应| {
            响应["modelProvider"] == 供应商
                && 响应["model"] == 模型
                && 响应["reasoningEffort"] == 强度
        });
        let (目标发送, 开始事件, 完成事件, mut 失败事件, 消费者) =
            观察双会话(事件, 甲.标识().to_owned(), 乙.标识().to_owned(), None);
        let mut 甲开始 = None;
        let 结果 = tokio::time::timeout(Duration::from_secs(90), async {
            tokio::select! {
                _ = &mut 失败事件 => None,
                结果 = async {
                    let 乙响应 = 乙.开始轮次(json!({"effort":强度.clone(),"input":[{"type":"text","text":"Reply exactly TWINNY_SECOND_OK; do not use tools.","text_elements":[]}]}).as_object().unwrap().clone()).await.ok()?;
                    let 乙轮次 = 乙响应["turn"]["id"].as_str()?.to_owned();
                    目标发送.send(乙轮次.clone()).ok()?;
                    let 甲连接 = 甲.clone();
                    甲开始 = Some(tokio::spawn(async move {
                        甲连接.开始轮次(json!({"effort":强度.clone(),"input":[{"type":"text","text":"Do not use tools. Consider the implications of safe cancellation for an asynchronous process, then reply ALPHA.","text_elements":[]}]}).as_object().unwrap().clone()).await
                    }));
                    let 甲轮次 = 开始事件.await.ok()?;
                    let 取消结果 = 甲.取消轮次(&甲轮次).await;
                    let (甲状态, 乙状态, 乙完成轮次, 乙输出匹配) = 完成事件.await.ok()?;
                    let 启动响应 = 甲开始.as_mut()?.await.ok()?.ok()?;
                    Some((甲轮次, 取消结果, 甲状态, 乙状态, 乙完成轮次, 乙输出匹配, 启动响应, 乙轮次))
                } => 结果,
            }
        }).await;
        if let Some(任务) = &甲开始
            && !任务.is_finished()
        {
            任务.abort();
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
        assert!(matches!(连接.关闭().await, Ok(())));
        消费者.await.unwrap();
        assert!(已归档, "测试会话归档失败");
        assert!(响应匹配, "官方会话设置与预期不符");
        assert!(
            !matches!(失败事件.try_recv(), Ok(())),
            "收到意外服务端请求或事件积压"
        );
        let (甲轮次, 取消结果, 甲状态, 乙状态, 乙完成轮次, 乙输出匹配, 启动响应, 乙轮次) = 结果
            .expect("双会话轮次超时")
            .expect("事件流关闭、收到意外服务端请求或 RPC 失败");
        assert_eq!(启动响应["turn"]["id"].as_str(), Some(甲轮次.as_str()));
        取消结果.expect("活动轮次取消失败");
        assert_eq!(甲状态, "interrupted", "目标轮次未被取消");
        assert_eq!(乙状态, "completed");
        assert_eq!(乙完成轮次, 乙轮次);
        assert!(乙输出匹配);
    }

    type 引导观察器 = (
        tokio::sync::oneshot::Receiver<String>,
        tokio::sync::oneshot::Receiver<(String, bool)>,
        tokio::sync::oneshot::Receiver<()>,
        tokio::task::JoinHandle<()>,
    );

    fn 观察引导轮次(mut 事件: Codex事件接收器, 会话: String) -> 引导观察器 {
        let (开始发送, 开始接收) = tokio::sync::oneshot::channel();
        let (完成发送, 完成接收) = tokio::sync::oneshot::channel();
        let (失败发送, 失败接收) = tokio::sync::oneshot::channel();
        let 消费者 = tokio::spawn(async move {
            let mut 开始发送 = Some(开始发送);
            let mut 完成发送 = Some(完成发送);
            let mut 失败发送 = Some(失败发送);
            let mut 轮次 = None::<String>;
            let mut 条目 = std::collections::HashMap::<
                (String, String),
                (std::collections::VecDeque<u8>, bool),
            >::new();
            let mut 条目顺序 = std::collections::VecDeque::new();
            let mut 丢失轮次 = std::collections::HashSet::<String>::new();
            let mut 丢失轮次超限 = false;
            const 标记: &[u8] = b"TWINNY_STEER_OK";
            while let Some(事件) = 事件.recv().await {
                if matches!(事件, AppServerEvent::ServerRequest(_)) {
                    if let Some(发送) = 失败发送.take() {
                        let _ = 发送.send(());
                    }
                    continue;
                }
                let AppServerEvent::Notification(消息) = 事件 else {
                    continue;
                };
                let 参数 = &消息["params"];
                if 参数["threadId"] != 会话 {
                    continue;
                }
                if 消息["method"] == "turn/started"
                    && 轮次.is_none()
                    && let Some(编号) = 参数["turn"]["id"].as_str()
                    && 编号.len() <= 1024
                {
                    轮次 = Some(编号.to_owned());
                    条目.retain(|(条目轮次, _), _| 条目轮次 == 编号);
                    条目顺序.retain(|(条目轮次, _)| 条目轮次 == 编号);
                    if let Some(发送) = 开始发送.take() {
                        let _ = 发送.send(编号.to_owned());
                    }
                }
                if 消息["method"] == "item/agentMessage/delta"
                    && let (Some(条目轮次), Some(编号), Some(片段)) = (
                        参数["turnId"].as_str(),
                        参数["itemId"].as_str(),
                        参数["delta"].as_str(),
                    )
                    && 轮次.as_deref().is_none_or(|当前| 当前 == 条目轮次)
                {
                    if 条目轮次.len() > 1024 || 编号.len() > 1024 {
                        if let Some(发送) = 失败发送.take() {
                            let _ = 发送.send(());
                        }
                    } else {
                        let 键 = (条目轮次.to_owned(), 编号.to_owned());
                        if 条目.len() >= 64
                            && !条目.contains_key(&键)
                            && let Some(旧键) = 条目顺序.pop_front()
                        {
                            条目.remove(&旧键);
                            if 丢失轮次.len() < 64 || 丢失轮次.contains(&旧键.0) {
                                丢失轮次.insert(旧键.0);
                            } else {
                                丢失轮次超限 = true;
                            }
                        }
                        if !条目.contains_key(&键) {
                            条目顺序.push_back(键.clone());
                        }
                        let (窗口, 匹配) = 条目.entry(键).or_default();
                        for 字节 in 片段.bytes() {
                            窗口.push_back(字节);
                            if 窗口.len() > 标记.len() {
                                窗口.pop_front();
                            }
                            if 窗口.len() == 标记.len()
                                && 窗口.iter().copied().eq(标记.iter().copied())
                            {
                                *匹配 = true;
                            }
                        }
                    }
                }
                if 消息["method"] == "turn/completed"
                    && 轮次.is_some()
                    && 参数["turn"]["id"].as_str() == 轮次.as_deref()
                    && let Some(状态) = 参数["turn"]["status"].as_str()
                    && let Some(发送) = 完成发送.take()
                {
                    let 匹配 = 条目.values().any(|(_, 匹配)| *匹配);
                    if !匹配 && (丢失轮次超限 || 丢失轮次.contains(轮次.as_ref().unwrap()))
                    {
                        if let Some(发送) = 失败发送.take() {
                            let _ = 发送.send(());
                        }
                    } else {
                        let _ = 发送.send((状态.to_owned(), 匹配));
                    }
                }
            }
        });
        (开始接收, 完成接收, 失败接收, 消费者)
    }

    #[tokio::test]
    async fn 引导观察隔离轮次条目并在请求期间消费事件() {
        let 进程 = test_app_server(
            r#"[Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"a","turn":{"id":"t"}}}'); $请求=[Console]::In.ReadLine() | ConvertFrom-Json; for ($i=0; $i -lt 100; $i++) { [Console]::Out.WriteLine('{"method":"notice"}') }; [Console]::Out.WriteLine('{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"old","itemId":"x","delta":"TWINNY_STEER_OK"}}'); [Console]::Out.WriteLine('{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"t","itemId":"one","delta":"TWINNY_STEER_"}}'); [Console]::Out.WriteLine('{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"t","itemId":"two","delta":"OK"}}'); [Console]::Out.WriteLine('{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"t","status":"completed"}}}'); [Console]::Out.WriteLine('{"id":'+$请求.id+',"result":{}}'); Start-Sleep -Seconds 60"#,
            r#"printf '%s\n' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"t"}}}'; IFS= read -r request; i=0; while [ "$i" -lt 100 ]; do printf '%s\n' '{"method":"notice"}'; i=$((i+1)); done; printf '%s\n' '{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"old","itemId":"x","delta":"TWINNY_STEER_OK"}}' '{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"t","itemId":"one","delta":"TWINNY_STEER_"}}' '{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"t","itemId":"two","delta":"OK"}}' '{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"t","status":"completed"}}}' '{"id":1,"result":{}}'; exec sleep 60"#,
        ).await;
        let (连接, 事件) = Codex连接::启动(进程);
        let (开始, 完成, _失败, 消费者) = 观察引导轮次(事件, "a".into());
        tokio::time::timeout(Duration::from_secs(10), async {
            assert_eq!(开始.await.unwrap(), "t");
            连接.请求("turn/steer", json!({})).await.unwrap();
            assert_eq!(完成.await.unwrap(), ("completed".into(), false));
        })
        .await
        .expect("观察器未持续消费事件");
        tokio::time::timeout(Duration::from_secs(10), async {
            assert!(matches!(连接.关闭().await, Ok(())));
            消费者.await.unwrap();
        })
        .await
        .expect("引导观察器清理超时");
    }

    #[tokio::test]
    async fn 引导观察接收目标条目的分段标记() {
        let 进程 = test_app_server(
            r#"[Console]::Out.WriteLine('{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"t","itemId":"one","delta":"TWINNY_STEER_"}}'); [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"a","turn":{"id":"t"}}}'); [Console]::Out.WriteLine('{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"t","itemId":"one","delta":"OK"}}'); [Console]::Out.WriteLine('{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"t","status":"completed"}}}'); Start-Sleep -Seconds 60"#,
            r#"printf '%s\n' '{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"t","itemId":"one","delta":"TWINNY_STEER_"}}' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"t"}}}' '{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"t","itemId":"one","delta":"OK"}}' '{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"t","status":"completed"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 事件) = Codex连接::启动(进程);
        let (开始, 完成, _失败, 消费者) = 观察引导轮次(事件, "a".into());
        tokio::time::timeout(Duration::from_secs(10), async {
            assert_eq!(开始.await.unwrap(), "t");
            assert_eq!(完成.await.unwrap(), ("completed".into(), true));
        })
        .await
        .expect("未收到目标轮次结果");
        tokio::time::timeout(Duration::from_secs(10), async {
            assert!(matches!(连接.关闭().await, Ok(())));
            消费者.await.unwrap();
        })
        .await
        .expect("引导观察器清理超时");
    }

    #[tokio::test]
    async fn 引导观察旧轮次占满后仍保留提前到达的目标增量() {
        let 进程 = test_app_server(
            r#"for ($i=0; $i -lt 64; $i++) { [Console]::Out.WriteLine('{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"old","itemId":"'+$i+'","delta":"old"}}') }; [Console]::Out.WriteLine('{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"t","itemId":"one","delta":"TWINNY_STEER_"}}'); [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"a","turn":{"id":"t"}}}'); [Console]::Out.WriteLine('{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"t","itemId":"one","delta":"OK"}}'); [Console]::Out.WriteLine('{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"t","status":"completed"}}}'); Start-Sleep -Seconds 60"#,
            r#"i=0; while [ "$i" -lt 64 ]; do printf '{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"old","itemId":"%s","delta":"old"}}\n' "$i"; i=$((i+1)); done; printf '%s\n' '{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"t","itemId":"one","delta":"TWINNY_STEER_"}}' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"t"}}}' '{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"t","itemId":"one","delta":"OK"}}' '{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"t","status":"completed"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 事件) = Codex连接::启动(进程);
        let (开始, 完成, mut 失败, 消费者) = 观察引导轮次(事件, "a".into());
        tokio::time::timeout(Duration::from_secs(10), async {
            assert_eq!(开始.await.unwrap(), "t");
            assert_eq!(完成.await.unwrap(), ("completed".into(), true));
            assert!(matches!(
                失败.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            ));
        })
        .await
        .expect("未收到目标轮次结果");
        let _ = tokio::time::timeout(Duration::from_secs(10), 连接.关闭())
            .await
            .expect("关闭超时");
        tokio::time::timeout(Duration::from_secs(10), 消费者)
            .await
            .expect("消费者未退出")
            .unwrap();
    }

    #[tokio::test]
    async fn 引导观察目标证据被淘汰时报告无法验证() {
        let 进程 = test_app_server(
            r#"[Console]::Out.WriteLine('{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"t","itemId":"one","delta":"TWINNY_STEER_"}}'); for ($i=0; $i -lt 64; $i++) { [Console]::Out.WriteLine('{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"old","itemId":"'+$i+'","delta":"old"}}') }; [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"a","turn":{"id":"t"}}}'); [Console]::Out.WriteLine('{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"t","itemId":"one","delta":"OK"}}'); [Console]::Out.WriteLine('{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"t","status":"completed"}}}'); Start-Sleep -Seconds 60"#,
            r#"printf '%s\n' '{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"t","itemId":"one","delta":"TWINNY_STEER_"}}'; i=0; while [ "$i" -lt 64 ]; do printf '{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"old","itemId":"%s","delta":"old"}}\n' "$i"; i=$((i+1)); done; printf '%s\n' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"t"}}}' '{"method":"item/agentMessage/delta","params":{"threadId":"a","turnId":"t","itemId":"one","delta":"OK"}}' '{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"t","status":"completed"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 事件) = Codex连接::启动(进程);
        let (开始, 完成, 失败, 消费者) = 观察引导轮次(事件, "a".into());
        tokio::time::timeout(Duration::from_secs(10), async {
            assert_eq!(开始.await.unwrap(), "t");
            assert!(失败.await.is_ok());
            assert!(完成.await.is_err());
        })
        .await
        .expect("未报告丢失的目标证据");
        let _ = tokio::time::timeout(Duration::from_secs(10), 连接.关闭())
            .await
            .expect("关闭超时");
        tokio::time::timeout(Duration::from_secs(10), 消费者)
            .await
            .expect("消费者未退出")
            .unwrap();
    }

    #[tokio::test]
    #[ignore = "requires configured IKunCode and one real model request"]
    async fn 官方活动轮次接受原生引导() {
        use crate::codex::app_server::AppServerProcess;
        use std::path::Path;

        let 可执行文件 = std::env::var_os("TWINNY_TEST_CODEX").expect("test Codex binary");
        let 主目录 = std::env::var_os("TWINNY_TEST_LIVE_HOME").expect("configured IKunCode home");
        let 工作目录 = std::env::temp_dir();
        let mut 进程 = AppServerProcess::spawn(&可执行文件, &工作目录, Some(Path::new(&主目录)))
            .await
            .unwrap();
        进程.initialize(99, json!({"clientInfo":{"name":"twinny-steer-smoke","version":"0.1.0"},"capabilities":null})).await.unwrap();
        let (连接, mut 事件) = Codex连接::启动(进程);
        let (会话, _) = 等待并消费(&mut 事件, Codex会话::新建(连接.clone(), json!({"cwd":工作目录.to_str().unwrap(),"model":"gpt-6.1-terra","modelProvider":"custom","config":{"model_reasoning_effort":"high"},"sandbox":"read-only","approvalPolicy":"never"}).as_object().unwrap().clone())).await.expect("事件流提前关闭").unwrap();
        let (开始事件, 完成事件, mut 失败事件, 消费者) =
            观察引导轮次(事件, 会话.标识().to_owned());
        let 启动会话 = 会话.clone();
        let mut 启动 = tokio::spawn(async move {
            启动会话.开始轮次(json!({"effort":"high","input":[{"type":"text","text":"Do not use tools. Briefly consider safe asynchronous task control, then answer READY.","text_elements":[]}]}).as_object().unwrap().clone()).await
        });
        let mut 轮次 = None::<String>;
        let 结果 = tokio::time::timeout(Duration::from_secs(90), async {
            tokio::select! {
                _ = &mut 失败事件 => None,
                结果 = async {
                    let 编号 = 开始事件.await.ok()?;
                    轮次 = Some(编号.clone());
                    let 引导结果 = 会话.引导轮次(&编号, json!({"input":[{"type":"text","text":"Instead reply TWINNY_STEER_OK. Do not use tools.","text_elements":[]}]}).as_object().unwrap().clone()).await;
                    let (状态, 匹配) = 完成事件.await.ok()?;
                    Some((状态, 引导结果, 匹配))
                } => 结果,
            }
        }).await;
        let 启动结果 = tokio::time::timeout(Duration::from_secs(10), &mut 启动).await;
        if 启动结果.is_err() {
            启动.abort();
        }
        if !matches!(结果, Ok(Some(_)))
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
        assert!(matches!(连接.关闭().await, Ok(())));
        消费者.await.unwrap();
        assert!(
            !matches!(失败事件.try_recv(), Ok(())),
            "收到意外服务端请求或事件积压"
        );
        assert!(已归档, "测试会话归档失败");
        let 启动响应 = 启动结果
            .expect("启动请求超时")
            .expect("启动任务失败")
            .expect("启动轮次失败");
        assert_eq!(启动响应["turn"]["id"].as_str(), 轮次.as_deref());
        let (状态, 引导结果, 匹配) = 结果
            .expect("引导轮次超时")
            .expect("事件流提前关闭或收到意外审批");
        引导结果.expect("原生 Steer 未被接受");
        assert_eq!(状态, "completed");
        assert!(匹配, "流式回复未体现引导内容");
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
        assert!(matches!(连接.关闭().await, Ok(())));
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
        assert!(matches!(连接.关闭().await, Ok(())));
        消费者.await.unwrap();
    }

    #[tokio::test]
    async fn 跨供应商未授权恢复在发送请求前即被本地阻断() {
        use super::super::provider_switch::{
            供应商目标配置, 切换失败分类, 历史会话基线, 跨供应商转发授权, 转发数据范围,
        };
        use std::path::PathBuf;

        let 进程 = test_app_server(
            r#"if ($null -ne ($unexpectedRequest = [Console]::In.ReadLine())) { exit 9 }"#,
            r#"if IFS= read -r unexpected_request; then exit 9; fi"#,
        )
        .await;
        let (连接, _事件) = Codex连接::启动(进程);
        let 基线 = 历史会话基线 {
            会话标识: "thread-switch-1".into(),
            原供应商: "ikuncode".into(),
            原模型: "gpt-6.1-terra".into(),
            包含历史上下文: true,
            配置域路径: PathBuf::from("/tmp/codex-home-isolated"),
        };
        let 目标 = 供应商目标配置 {
            供应商: "deepseek".into(),
            模型: "deepseek-chat".into(),
            端点: "https://api.deepseek.com/v1".into(),
            推理强度: Some("medium".into()),
            上下文窗口: Some(128_000),
            配置域路径: PathBuf::from("/tmp/codex-home-isolated"),
        };
        let mut 核验器 = 切换核验器::新建(基线, 目标).unwrap();
        let 结果 = Codex会话::按核验器恢复(连接.clone(), &mut 核验器, ".", None).await;
        assert!(matches!(
            结果,
            Err(会话错误::切换被拒绝(ref 详情))
                if 详情.分类 == 切换失败分类::缺少跨供应商转发授权
        ));
        let 部分授权 = 跨供应商转发授权 {
            会话标识: "thread-switch-1".into(),
            目标供应商: "deepseek".into(),
            目标模型: "deepseek-chat".into(),
            目标端点: "https://api.deepseek.com/v1".into(),
            授权范围: vec![转发数据范围::历史提示],
            已明确授权: true,
        };
        核验器
            .核验恢复与转发授权(Some(&部分授权), &[转发数据范围::历史提示])
            .unwrap();
        let 结果 = Codex会话::按核验器恢复(连接.clone(), &mut 核验器, ".", None).await;
        assert!(matches!(
            结果,
            Err(会话错误::切换被拒绝(ref 详情))
                if 详情.分类 == 切换失败分类::缺少跨供应商转发授权
        ));
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 跨供应商已授权恢复与手动压缩核验目标模型和供应商() {
        use super::super::provider_switch::{
            供应商目标配置, 切换失败分类, 历史会话基线, 跨供应商转发授权, 转发数据范围,
        };
        use std::path::PathBuf;

        let 进程 = test_app_server(
            r#"$resumeRequest=[Console]::In.ReadLine() | ConvertFrom-Json; if ($resumeRequest.method -ne 'thread/resume' -or $resumeRequest.params.threadId -ne 'thread-switch-1' -or $resumeRequest.params.model -ne 'deepseek-chat' -or $resumeRequest.params.modelProvider -ne 'deepseek') { exit 2 }; [Console]::Out.WriteLine('{"id":1,"result":{"thread":{"id":"thread-switch-1"},"model":"deepseek-chat","modelProvider":"deepseek","reasoningEffort":"medium"}}'); $ackCompactRequest=[Console]::In.ReadLine() | ConvertFrom-Json; if ($ackCompactRequest.method -ne 'thread/compact/start') { exit 3 }; [Console]::Out.WriteLine('{"id":2,"result":{}}'); $firstCompactRequest=[Console]::In.ReadLine() | ConvertFrom-Json; if ($firstCompactRequest.method -ne 'thread/compact/start' -or $firstCompactRequest.params.threadId -ne 'thread-switch-1' -or $null -ne $firstCompactRequest.params.model -or $null -ne $firstCompactRequest.params.modelProvider) { exit 4 }; [Console]::Out.WriteLine('{"id":3,"result":{"model":"deepseek-chat","modelProvider":"deepseek"}}'); $secondCompactRequest=[Console]::In.ReadLine() | ConvertFrom-Json; if ($secondCompactRequest.method -ne 'thread/compact/start') { exit 5 }; [Console]::Out.WriteLine('{"id":4,"result":{"model":"gpt-6.1-terra","modelProvider":"ikuncode"}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r resume_request; case "$resume_request" in *'"method":"thread/resume"'*'"model":"deepseek-chat"'*'"modelProvider":"deepseek"'*) ;; *) exit 2;; esac; printf '%s\n' '{"id":1,"result":{"thread":{"id":"thread-switch-1"},"model":"deepseek-chat","modelProvider":"deepseek","reasoningEffort":"medium"}}'; IFS= read -r ack_compact_request; case "$ack_compact_request" in *'"method":"thread/compact/start"'*) ;; *) exit 3;; esac; printf '%s\n' '{"id":2,"result":{}}'; IFS= read -r first_compact_request; case "$first_compact_request" in *'"method":"thread/compact/start"'*'"threadId":"thread-switch-1"'*) ;; *) exit 4;; esac; printf '%s\n' '{"id":3,"result":{"model":"deepseek-chat","modelProvider":"deepseek"}}'; IFS= read -r second_compact_request; case "$second_compact_request" in *'"method":"thread/compact/start"'*) ;; *) exit 5;; esac; printf '%s\n' '{"id":4,"result":{"model":"gpt-6.1-terra","modelProvider":"ikuncode"}}'; exec sleep 60"#,
        )
        .await;
        let (连接, _事件) = Codex连接::启动(进程);
        let 基线 = 历史会话基线 {
            会话标识: "thread-switch-1".into(),
            原供应商: "ikuncode".into(),
            原模型: "gpt-6.1-terra".into(),
            包含历史上下文: true,
            配置域路径: PathBuf::from("/tmp/codex-home-isolated"),
        };
        let 目标 = 供应商目标配置 {
            供应商: "deepseek".into(),
            模型: "deepseek-chat".into(),
            端点: "https://api.deepseek.com/v1".into(),
            推理强度: Some("medium".into()),
            上下文窗口: Some(128_000),
            配置域路径: PathBuf::from("/tmp/codex-home-isolated"),
        };
        let mut 核验器 = 切换核验器::新建(基线, 目标).unwrap();
        let 授权 = 跨供应商转发授权 {
            会话标识: "thread-switch-1".into(),
            目标供应商: "deepseek".into(),
            目标模型: "deepseek-chat".into(),
            目标端点: "https://api.deepseek.com/v1".into(),
            授权范围: vec![
                转发数据范围::历史提示,
                转发数据范围::工具输出,
                转发数据范围::历史摘要,
            ],
            已明确授权: true,
        };
        核验器
            .核验恢复与转发授权(
                Some(&授权),
                &[转发数据范围::历史提示, 转发数据范围::历史摘要],
            )
            .unwrap();

        let (会话, _) = Codex会话::按核验器恢复(连接.clone(), &mut 核验器, ".", None)
            .await
            .unwrap();
        assert_eq!(会话.标识(), "thread-switch-1");

        let 部分授权 = 跨供应商转发授权 {
            授权范围: vec![转发数据范围::历史提示, 转发数据范围::历史摘要],
            ..授权.clone()
        };
        核验器
            .核验恢复与转发授权(
                Some(&部分授权),
                &[转发数据范围::历史提示, 转发数据范围::历史摘要],
            )
            .unwrap();
        assert!(matches!(
            会话.按核验器手动压缩(&mut 核验器).await,
            Err(会话错误::切换被拒绝(ref 详情))
                if 详情.分类 == 切换失败分类::缺少跨供应商转发授权
        ));
        核验器
            .核验恢复与转发授权(
                Some(&授权),
                &[
                    转发数据范围::历史提示,
                    转发数据范围::工具输出,
                    转发数据范围::历史摘要,
                ],
            )
            .unwrap();
        核验器
            .核验恢复响应(&json!({
                "thread":{"id":"thread-switch-1"},
                "model":"deepseek-chat",
                "modelProvider":"deepseek",
                "reasoningEffort":"medium"
            }))
            .unwrap();

        let (_, 待事件状态) = 会话.按核验器手动压缩(&mut 核验器).await.unwrap();
        assert_eq!(待事件状态, 压缩响应状态::请求已受理待事件确认);

        let (压缩成功, 已确认状态) = 会话.按核验器手动压缩(&mut 核验器).await.unwrap();
        assert_eq!(压缩成功["model"], "deepseek-chat");
        assert_eq!(已确认状态, 压缩响应状态::模型配置已确认);

        let 压缩错模型 = 会话.按核验器手动压缩(&mut 核验器).await;
        assert!(matches!(
            压缩错模型,
            Err(会话错误::切换被拒绝(ref 详情))
                if 详情.分类 == 切换失败分类::压缩模型不一致
        ));
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 恢复请求远端失败时同步记录核验器分类和诊断证据() {
        use super::super::provider_switch::{
            供应商目标配置, 切换失败分类, 历史会话基线, 跨供应商转发授权, 转发数据范围,
        };
        use std::path::PathBuf;

        let 进程 = test_app_server(
            r#"$resumeRequest=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":1,"error":{"code":429,"message":"auth quota exhausted"}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r resume_request; printf '%s\n' '{"id":1,"error":{"code":429,"message":"auth quota exhausted"}}'; exec sleep 60"#,
        )
        .await;
        let (连接, _事件) = Codex连接::启动(进程);
        let 基线 = 历史会话基线 {
            会话标识: "thread-switch-1".into(),
            原供应商: "ikuncode".into(),
            原模型: "gpt-6.1-terra".into(),
            包含历史上下文: true,
            配置域路径: PathBuf::from("/tmp/codex-home-isolated"),
        };
        let 目标 = 供应商目标配置 {
            供应商: "deepseek".into(),
            模型: "deepseek-chat".into(),
            端点: "https://api.deepseek.com/v1".into(),
            推理强度: Some("medium".into()),
            上下文窗口: Some(128_000),
            配置域路径: PathBuf::from("/tmp/codex-home-isolated"),
        };
        let mut 核验器 = 切换核验器::新建(基线, 目标).unwrap();
        let 授权 = 跨供应商转发授权 {
            会话标识: "thread-switch-1".into(),
            目标供应商: "deepseek".into(),
            目标模型: "deepseek-chat".into(),
            目标端点: "https://api.deepseek.com/v1".into(),
            授权范围: vec![
                转发数据范围::历史提示,
                转发数据范围::工具输出,
                转发数据范围::历史摘要,
            ],
            已明确授权: true,
        };
        核验器
            .核验恢复与转发授权(
                Some(&授权),
                &[
                    转发数据范围::历史提示,
                    转发数据范围::工具输出,
                    转发数据范围::历史摘要,
                ],
            )
            .unwrap();

        let 结果 = Codex会话::按核验器恢复(连接.clone(), &mut 核验器, ".", None).await;
        assert!(matches!(结果, Err(会话错误::连接(_))));
        let 证据 = 核验器.脱敏证据();
        assert_eq!(证据["lastError"]["code"], 切换失败分类::额度不足.错误码());
        assert_eq!(证据["lastError"]["owner"], "provider_upstream");
        assert!(matches!(连接.关闭().await, Ok(())));
    }
}
