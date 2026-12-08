use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::connection::{
    Codex连接, 内部请求响应, 写入终结屏障, 带事件水位的响应, 连接错误
};
use super::thread::{
    会话错误, 构造轮次启动, 构造轮次引导, 构造轮次请求, 轮次动作, 轮次启动选项, 轮次输入,
};
use super::tool_call_integrity::工具配对追踪器;
use serde_json::Map;
use serde_json::{Value, json};
use thiserror::Error;

const 待确认事件上限: usize = 4096;
const 待确认字节上限: usize = 8 * 1024 * 1024;
const 输出条目上限: usize = 4096;
const 输出字节上限: usize = 8 * 1024 * 1024;
const 最终消息回退时间: Duration = Duration::from_secs(30);
static 执行编号: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Error)]
pub enum 轮次执行错误 {
    #[error(transparent)]
    聚合(#[from] 轮次聚合错误),
    #[error(transparent)]
    会话(#[from] 会话错误),
    #[error(transparent)]
    连接(#[from] 连接错误),
    #[error("Turn request is not valid in this state")]
    状态无效,
    #[error("Response belongs to another turn")]
    响应归属无效,
    #[error("Response event watermark has not been applied or event order is invalid")]
    水位不匹配,
    #[error("Tool call integrity isolated for thread; session blocked")]
    工具配对已隔离,
}

enum 操作 {
    启动,
    引导(String),
    中断,
}

/// 请求等待可取消；丢弃将关闭本地等待，但不意味着远端未执行。
pub struct 轮次操作 {
    编号: u64,
    操作: Option<操作>,
    响应: 内部请求响应,
    结果未知: Arc<AtomicBool>,
}

pub struct 轮次响应 {
    编号: u64,
    操作: Option<操作>,
    响应: Option<带事件水位的响应>,
    结果未知: Arc<AtomicBool>,
}

impl 轮次操作 {
    pub fn 取消等待(&mut self) {
        self.结果未知.store(true, Ordering::Release);
        self.响应.取消();
    }
    pub async fn 等待(mut self) -> Result<轮次响应, 连接错误> {
        let 响应 = self.响应.等待().await?;
        Ok(轮次响应 {
            编号: self.编号,
            操作: self.操作.take(),
            响应: Some(响应),
            结果未知: self.结果未知.clone(),
        })
    }
}

impl Drop for 轮次操作 {
    fn drop(&mut self) {
        if self.操作.is_some() {
            self.结果未知.store(true, Ordering::Release);
        }
    }
}

impl 轮次响应 {
    pub fn 事件水位(&self) -> u64 {
        self.响应.as_ref().expect("response pending").事件水位
    }
}

impl Drop for 轮次响应 {
    fn drop(&mut self) {
        if self.操作.is_some() {
            self.结果未知.store(true, Ordering::Release);
        }
    }
}

/// 桥独占消费连接事件；响应必须在其精确事件水位处应用。
pub struct 轮次执行 {
    编号: u64,
    操作标识: String,
    代次: u64,
    连接: Codex连接,
    聚合: 轮次聚合,
    启动已发送: bool,
    终止: bool,
    最后序号: u64,
    引导中: bool,
    结果未知: Arc<AtomicBool>,
}

impl 轮次执行 {
    pub fn 新建(
        连接: Codex连接,
        会话: String,
        操作标识: String,
        代次: u64,
    ) -> Result<Self, 轮次执行错误> {
        if 操作标识.is_empty() {
            return Err(轮次执行错误::状态无效);
        }
        Ok(Self {
            编号: 执行编号.fetch_add(1, Ordering::Relaxed),
            操作标识,
            代次,
            连接,
            聚合: 轮次聚合::新建(会话)?,
            启动已发送: false,
            终止: false,
            最后序号: 0,
            引导中: false,
            结果未知: Arc::new(AtomicBool::new(false)),
        })
    }

    fn 发送(
        &self,
        请求: super::thread::轮次请求,
        操作: 操作,
    ) -> (轮次操作, 写入终结屏障) {
        let (响应, 屏障) = self.连接.发起内部请求(请求.方法, 请求.参数);
        (
            轮次操作 {
                编号: self.编号,
                操作: Some(操作),
                响应,
                结果未知: self.结果未知.clone(),
            },
            屏障,
        )
    }

    pub fn 启动(
        &mut self,
        选项: 轮次启动选项,
    ) -> Result<(轮次操作, 写入终结屏障), 轮次执行错误> {
        if self.聚合.工具配对已隔离() {
            return Err(轮次执行错误::工具配对已隔离);
        }
        if self.启动已发送 || self.已封存() {
            return Err(轮次执行错误::状态无效);
        }
        let 请求 = 构造轮次启动(&self.聚合.会话, 选项)?;
        self.启动已发送 = true;
        Ok(self.发送(请求, 操作::启动))
    }

    pub fn 引导(
        &mut self,
        输入: 轮次输入,
    ) -> Result<(轮次操作, 写入终结屏障), 轮次执行错误> {
        if self.聚合.工具配对已隔离() {
            return Err(轮次执行错误::工具配对已隔离);
        }
        if self.引导中 {
            return Err(轮次执行错误::状态无效);
        }
        let 轮次 = self.活动轮次()?.to_owned();
        let 请求 = 构造轮次引导(&self.聚合.会话, &轮次, 输入)?;
        self.引导中 = true;
        Ok(self.发送(请求, 操作::引导(轮次)))
    }

    pub fn 中断(&self) -> Result<(轮次操作, 写入终结屏障), 轮次执行错误> {
        let 轮次 = self.活动轮次()?.to_owned();
        let 请求 = 构造轮次请求(&self.聚合.会话, 轮次动作::取消 { 轮次 }, Map::new())?;
        Ok(self.发送(请求, 操作::中断))
    }

    fn 活动轮次(&self) -> Result<&str, 轮次执行错误> {
        if self.已封存() || self.聚合.结果().is_some() || self.聚合.错误().is_some() {
            return Err(轮次执行错误::状态无效);
        }
        self.聚合.轮次.as_deref().ok_or(轮次执行错误::状态无效)
    }

    pub fn 记录通知(
        &mut self,
        序号: u64,
        通知: Value,
    ) -> Result<Vec<Value>, 轮次执行错误> {
        if !self.启动已发送 || self.已封存() {
            return Err(轮次执行错误::状态无效);
        }
        if 序号 <= self.最后序号 {
            self.终止 = true;
            return Err(轮次执行错误::水位不匹配);
        }
        self.最后序号 = 序号;
        match self.聚合.记录带序号通知(序号, 通知) {
            Ok(事件) => Ok(self.标记事件(事件)),
            Err(错误) => {
                self.终止 = true;
                Err(错误.into())
            }
        }
    }

    pub fn 应用响应(
        &mut self,
        mut 响应: 轮次响应,
        已应用水位: u64,
    ) -> Result<Vec<Value>, 轮次执行错误> {
        if 响应.编号 != self.编号 {
            return Err(轮次执行错误::响应归属无效);
        }
        if 响应.事件水位() != 已应用水位 || self.最后序号 > 已应用水位 {
            self.终止 = true;
            return Err(轮次执行错误::水位不匹配);
        }
        if self.已封存() {
            return Err(轮次执行错误::状态无效);
        }
        let 操作 = 响应.操作.take().expect("response pending");
        let 结果 = 响应.响应.take().expect("response pending");
        match 操作 {
            操作::启动 => match 结果.结果 {
                Ok(值) => match self.聚合.确认启动(&值) {
                    Ok(事件) => Ok(self.标记事件(事件)),
                    Err(错误) => {
                        self.终止 = true;
                        Err(错误.into())
                    }
                },
                Err(错误) => {
                    self.终止 = true;
                    Err(错误.into())
                }
            },
            操作::引导(轮次) => {
                self.引导中 = false;
                结果.结果?;
                self.聚合.引导成功截至(&轮次, 结果.事件水位);
                Ok(Vec::new())
            }
            操作::中断 => {
                结果.结果?;
                Ok(Vec::new())
            }
        }
    }

    pub fn 回退期限(&self) -> Option<Instant> {
        self.聚合.回退期限()
    }
    fn 标记事件(&self, mut 事件: Vec<Value>) -> Vec<Value> {
        for 项 in &mut 事件 {
            项["operationId"] = json!(self.操作标识);
            项["threadId"] = json!(self.聚合.会话);
            项["generation"] = json!(self.代次.to_string());
        }
        事件
    }
    /// 本地取消不能证明远端未执行；调用方须另行处置请求和写入屏障。
    pub fn 封存(&mut self) -> Value {
        self.终止 = true;
        json!({"type":"outcomeUnknown","operationId":self.操作标识,"threadId":self.聚合.会话,"generation":self.代次.to_string()})
    }
    fn 已封存(&self) -> bool {
        self.终止 || self.结果未知.load(Ordering::Acquire)
    }
    pub fn 检查回退(&mut self, 当前: Instant) -> bool {
        if !self.已封存() && !self.引导中 && self.聚合.检查回退(当前) {
            self.结果未知.store(true, Ordering::Release);
            return true;
        }
        false
    }
    pub fn 结果(&self) -> Option<Value> {
        if self.已封存() {
            None
        } else {
            self.聚合.结果()
        }
    }
    pub fn 错误(&self) -> Option<&Value> {
        if self.已封存() {
            None
        } else {
            self.聚合.错误()
        }
    }
    pub fn 工具配对已隔离(&self) -> bool {
        self.聚合.工具配对已隔离()
    }
    pub fn 工具配对诊断(&self) -> Option<Value> {
        self.聚合.工具配对诊断()
    }
    pub fn 记录工具服务端请求(&mut self, 请求: &Value) {
        self.聚合.记录工具服务端请求(请求);
    }
    pub fn 完成工具服务端请求(&mut self, 请求标识: &Value) -> bool {
        self.聚合.完成工具服务端请求(请求标识)
    }
    pub fn 记录工具传输中断(&mut self) {
        self.聚合.记录工具传输中断();
    }
}

#[derive(Debug, Error)]
pub enum 轮次聚合错误 {
    #[error("A thread ID is required")]
    会话标识无效,
    #[error("Turn notification buffer exceeded its limit")]
    待确认事件超限,
    #[error("Turn output exceeded its limit; outcome is unknown")]
    输出超限,
    #[error("Turn start was already confirmed")]
    已确认启动,
    #[error("Codex returned a missing or invalid turn ID; the start outcome is unknown")]
    轮次标识无效,
    #[error("Codex returned an invalid turn completion status; outcome is unknown")]
    轮次终态无效,
}

/// 单个调用拥有的轮次状态。调用方按连接顺序处理通知及返回的事件。
pub struct 轮次聚合 {
    会话: String,
    轮次: Option<String>,
    已确认: bool,
    启动失败: bool,
    等待: Vec<(u64, Value)>,
    等待字节: usize,
    消息: Vec<(String, String)>,
    消息索引: HashMap<String, usize>,
    图片: Vec<(String, Value)>,
    图片索引: HashMap<String, usize>,
    输出字节: usize,
    输出已超限: bool,
    最终文本: Option<String>,
    完成: Option<Value>,
    失败: Option<Value>,
    回退期限: Option<Instant>,
    最终消息序号: u64,
    开始时间: Instant,
    配对追踪: 工具配对追踪器,
}

impl 轮次聚合 {
    pub fn 新建(会话: String) -> Result<Self, 轮次聚合错误> {
        if 会话.is_empty() {
            return Err(轮次聚合错误::会话标识无效);
        }
        Ok(Self {
            配对追踪: 工具配对追踪器::新建(会话.clone()),
            会话,
            轮次: None,
            已确认: false,
            启动失败: false,
            等待: Vec::new(),
            等待字节: 0,
            消息: Vec::new(),
            消息索引: HashMap::new(),
            图片: Vec::new(),
            图片索引: HashMap::new(),
            输出字节: 0,
            输出已超限: false,
            最终文本: None,
            完成: None,
            失败: None,
            回退期限: None,
            最终消息序号: 0,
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
        for (序号, 通知) in std::mem::take(&mut self.等待) {
            self.应用(序号, &通知, &mut 事件)?;
        }
        Ok(事件)
    }

    pub fn 记录通知(&mut self, 通知: Value) -> Result<Vec<Value>, 轮次聚合错误> {
        self.记录带序号通知(0, 通知)
    }

    fn 记录带序号通知(
        &mut self,
        序号: u64,
        通知: Value,
    ) -> Result<Vec<Value>, 轮次聚合错误> {
        if self.输出已超限 {
            return Err(轮次聚合错误::输出超限);
        }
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
            if !matches!(方法, "thread/compacted" | "context/compacted") {
                let 轮次 = match 方法 {
                    "turn/started" | "turn/completed" => 参数.pointer("/turn/id"),
                    "item/started" | "item/completed" | "error" => {
                        参数.get("turnId").or_else(|| 参数.get("turn_id"))
                    }
                    "thread/tokenUsage/updated" | "thread/goal/updated" | "thread/goal/cleared" => {
                        参数.get("turnId")
                    }
                    _ => None,
                };
                if !轮次
                    .and_then(Value::as_str)
                    .is_some_and(|值| !值.is_empty())
                {
                    return Ok(Vec::new());
                }
            }
            let 字节 = serde_json::to_vec(&通知).map_or(待确认字节上限 + 1, |v| v.len());
            if self.等待.len() >= 待确认事件上限
                || self.等待字节.saturating_add(字节) > 待确认字节上限
            {
                return Err(轮次聚合错误::待确认事件超限);
            }
            self.等待字节 += 字节;
            self.等待.push((序号, 通知));
            return Ok(Vec::new());
        }
        let mut 事件 = Vec::new();
        self.应用(序号, &通知, &mut 事件)?;
        Ok(事件)
    }

    pub fn 引导成功(&mut self, 轮次: &str) {
        self.引导成功截至(轮次, u64::MAX);
    }

    fn 引导成功截至(&mut self, 轮次: &str, 水位: u64) {
        if self.完成.is_none()
            && self.失败.is_none()
            && self.最终消息序号 <= 水位
            && self.匹配轮次(Some(轮次))
        {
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
            return true;
        }
        false
    }

    pub fn 错误(&self) -> Option<&Value> {
        self.失败.as_ref()
    }

    pub fn 工具配对已隔离(&self) -> bool {
        self.配对追踪.是否已隔离()
    }

    pub fn 工具配对诊断(&self) -> Option<Value> {
        (self.配对追踪.诊断条数() > 0 || self.配对追踪.是否已隔离())
            .then(|| self.配对追踪.脱敏诊断报告())
    }

    pub fn 记录工具服务端请求(&mut self, 请求: &Value) {
        self.配对追踪.记录服务端请求(请求);
    }

    pub fn 完成工具服务端请求(&mut self, 请求标识: &Value) -> bool {
        self.配对追踪.完成服务端请求(请求标识)
    }

    pub fn 记录工具传输中断(&mut self) {
        self.配对追踪.记录传输中断();
    }

    pub fn 结果(&self) -> Option<Value> {
        if self.输出已超限 {
            return None;
        }
        let 完成 = self.完成.as_ref()?;
        let 已隔离 = self.配对追踪.是否已隔离();
        let 状态 = match 完成.get("status").and_then(Value::as_str) {
            Some("failed") => "failed",
            Some("interrupted") => "interrupted",
            Some("completed") => {
                if 已隔离 {
                    "failed"
                } else {
                    "completed"
                }
            }
            _ => return None,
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
        if 已隔离 {
            if 结果.get("error").is_none() {
                结果["error"] = json!("Tool call integrity isolated for thread; session blocked");
            }
            结果["toolCallIntegrity"] = self.配对追踪.脱敏诊断报告();
        }
        if !self.图片.is_empty() {
            结果["generatedImages"] =
                Value::Array(self.图片.iter().map(|(_, v)| v.clone()).collect());
        }
        Some(结果)
    }

    fn 匹配轮次(&self, 轮次: Option<&str>) -> bool {
        matches!((self.轮次.as_deref(), 轮次.filter(|值| !值.is_empty())), (Some(当前), Some(值)) if 当前 == 值)
    }

    fn 绑定通知轮次(&mut self, 轮次: Option<&str>, 事件: &mut Vec<Value>) {
        if self.轮次.is_none()
            && let Some(轮次) = 轮次.filter(|v| !v.is_empty())
        {
            self.轮次 = Some(轮次.to_owned());
            事件.push(json!({"type":"turnStarted","turnId":轮次}));
        }
    }

    fn 应用(
        &mut self,
        序号: u64,
        通知: &Value,
        事件: &mut Vec<Value>,
    ) -> Result<(), 轮次聚合错误> {
        if self.完成.is_some() || self.失败.is_some() {
            return Ok(());
        }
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
                return Ok(());
            }
            self.配对追踪.记录通知(通知);
            事件.push(json!({"type":"error","params":参数}));
            if 参数.get("willRetry") != Some(&Value::Bool(true)) {
                self.失败 = Some(参数.clone());
                self.回退期限 = None;
            }
            return Ok(());
        }
        if 线程 != Some(self.会话.as_str()) {
            return Ok(());
        }
        if matches!(
            方法,
            "thread/compacted" | "context/compacted" | "serverRequest/resolved"
        ) {
            self.配对追踪.记录通知(通知);
            return Ok(());
        }
        let 轮次 = if 方法 == "turn/started" || 方法 == "turn/completed" {
            参数.pointer("/turn/id").and_then(Value::as_str)
        } else {
            参数.get("turnId").and_then(Value::as_str)
        };
        if !self.匹配轮次(轮次) {
            if matches!(方法, "item/started" | "item/completed") && self.配对追踪.关注通知(通知)
            {
                self.配对追踪.记录通知(通知);
            }
            return Ok(());
        }
        match 方法 {
            "turn/started" => self.绑定通知轮次(轮次, 事件),
            "item/started" => {
                self.绑定通知轮次(轮次, 事件);
                self.配对追踪.记录通知(通知);
            }
            "item/completed" => {
                self.绑定通知轮次(轮次, 事件);
                self.配对追踪.记录通知(通知);
                self.记录条目(&参数["item"], 轮次, true, 事件)?;
                if 参数["item"]["type"] == "agentMessage"
                    && 参数["item"]["phase"] == "final_answer"
                    && self.回退期限.is_some()
                {
                    self.最终消息序号 = 序号;
                }
            }
            "turn/completed" if 参数["turn"].is_object() => {
                if !matches!(
                    参数["turn"]["status"].as_str(),
                    Some("completed" | "failed" | "interrupted")
                ) {
                    return Err(轮次聚合错误::轮次终态无效);
                }
                self.绑定通知轮次(轮次, 事件);
                self.配对追踪.记录通知(通知);
                if let Some(条目) = 参数["turn"]["items"].as_array() {
                    for 项 in 条目 {
                        self.记录条目(项, 轮次, false, 事件)?;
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
        Ok(())
    }

    fn 记录条目(
        &mut self,
        项: &Value,
        轮次: Option<&str>,
        通知: bool,
        事件: &mut Vec<Value>,
    ) -> Result<(), 轮次聚合错误> {
        let 种类 = 项.get("type").and_then(Value::as_str).unwrap_or("");
        if 种类 == "plan" && 通知 {
            if let (Some(轮次), Some(文本)) = (轮次, 项.get("text").and_then(Value::as_str))
            {
                事件.push(json!({"type":"plan","plan":{"threadId":self.会话,"turnId":轮次,"explanation":文本,"plan":[]}}));
            }
            return Ok(());
        }
        let Some(编号) = 项
            .get("id")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
        else {
            return Ok(());
        };
        if 种类 == "agentMessage" {
            let Some(文本) = 项.get("text").and_then(Value::as_str) else {
                return Ok(());
            };
            let 索引 = self.消息索引.get(编号).copied();
            let 旧字节 = 索引.map_or(0, |i| self.消息[i].1.len());
            let 新字节 = 文本.len().saturating_add(if 索引.is_none() {
                编号.len().saturating_mul(2)
            } else {
                0
            });
            self.预留输出(索引.is_none(), 旧字节, 新字节)?;
            if let Some(索引) = 索引 {
                self.消息[索引].1 = 文本.to_owned();
            } else {
                self.消息索引.insert(编号.to_owned(), self.消息.len());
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
            let 索引 = self.图片索引.get(编号).copied();
            let 旧字节 = 索引.map_or(0, |i| {
                serde_json::to_vec(&self.图片[i].1).map_or(输出字节上限, |v| v.len())
            });
            let 新字节 = serde_json::to_vec(&图片)
                .map_or(输出字节上限 + 1, |v| v.len())
                .saturating_add(if 索引.is_none() {
                    编号.len().saturating_mul(2)
                } else {
                    0
                });
            self.预留输出(索引.is_none(), 旧字节, 新字节)?;
            if let Some(索引) = 索引 {
                self.图片[索引].1 = 图片.clone();
            } else {
                self.图片索引.insert(编号.to_owned(), self.图片.len());
                self.图片.push((编号.to_owned(), 图片.clone()));
            }
            if 通知 {
                事件.push(json!({"type":"imageGeneration","image":图片}));
            }
        }
        Ok(())
    }

    fn 预留输出(
        &mut self,
        新条目: bool,
        旧字节: usize,
        新字节: usize,
    ) -> Result<(), 轮次聚合错误> {
        let 总字节 = self.输出字节.saturating_sub(旧字节).saturating_add(新字节);
        if (新条目 && self.消息.len() + self.图片.len() >= 输出条目上限)
            || 总字节 > 输出字节上限
        {
            self.输出已超限 = true;
            return Err(轮次聚合错误::输出超限);
        }
        self.输出字节 = 总字节;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn 越过水位和取消等待必须封存() {
        use crate::codex::app_server::tests::test_app_server;
        for 越过 in [true, false] {
            let 进程 = test_app_server(
                r#"$a=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":'+$a.id+',"result":{"turn":{"id":"t"}}}'); $null=[Console]::In.ReadLine(); Start-Sleep -Seconds 60"#,
                r#"IFS= read -r a; printf '%s\n' '{"id":1,"result":{"turn":{"id":"t"}}}'; IFS= read -r b; exec sleep 60"#,
            ).await;
            let (连接, _接收) = Codex连接::启动带空位(进程);
            let mut 执行 = 轮次执行::新建(连接.clone(), "a".into(), "op".into(), 1).unwrap();
            let (启动, 屏障) = 执行
                .启动(轮次启动选项 {
                    输入: 轮次输入::文本("hello".into()),
                    工作目录: ".".into(),
                    当前会话名称: None,
                    沙箱策略: None,
                    模型: None,
                    模式: None,
                    推理强度: None,
                })
                .unwrap();
            let 响应 = tokio::time::timeout(Duration::from_secs(10), 启动.等待())
                .await
                .unwrap()
                .unwrap();
            let 水位 = 响应.事件水位();
            if 越过 {
                assert!(matches!(
                    执行.应用响应(响应, 水位 + 1),
                    Err(轮次执行错误::水位不匹配)
                ));
            } else {
                执行.应用响应(响应, 水位).unwrap();
                let (mut 引导, _) = 执行.引导(轮次输入::文本("continue".into())).unwrap();
                引导.取消等待();
                assert!(matches!(执行.中断(), Err(轮次执行错误::状态无效)));
            }
            assert!(matches!(执行.中断(), Err(轮次执行错误::状态无效)));
            assert_eq!(执行.封存()["type"], "outcomeUnknown");
            屏障.等待().await.unwrap();
            let _ = 连接.关闭().await;
        }
    }

    #[tokio::test]
    async fn 真实连接编排启动引导中断与事件水位() {
        use crate::codex::{
            app_server::{AppServerEvent, tests::test_app_server},
            connection::连接流项,
        };
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine() | ConvertFrom-Json; if ($a.method -ne 'turn/start') { exit 2 }; [Console]::Out.WriteLine('{"method":"item/completed","params":{"threadId":"a","turnId":"t","item":{"type":"agentMessage","id":"old","text":"first","phase":"final_answer"}}}'); [Console]::Out.WriteLine('{"id":'+$a.id+',"result":{"turn":{"id":"t"}}}'); $b=[Console]::In.ReadLine() | ConvertFrom-Json; if ($b.method -ne 'turn/steer' -or $b.params.expectedTurnId -ne 't') { exit 3 }; [Console]::Out.WriteLine('{"id":'+$b.id+',"result":{"turnId":"t"}}'); [Console]::Out.WriteLine('{"method":"item/completed","params":{"threadId":"a","turnId":"t","item":{"type":"agentMessage","id":"new","text":"second","phase":"final_answer"}}}'); $c=[Console]::In.ReadLine() | ConvertFrom-Json; if ($c.method -ne 'turn/interrupt' -or $c.params.turnId -ne 't') { exit 4 }; [Console]::Out.WriteLine('{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"t","status":"interrupted"}}}'); [Console]::Out.WriteLine('{"id":'+$c.id+',"result":{}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"method":"item/completed","params":{"threadId":"a","turnId":"t","item":{"type":"agentMessage","id":"old","text":"first","phase":"final_answer"}}}' '{"id":1,"result":{"turn":{"id":"t"}}}'; IFS= read -r b; printf '%s\n' '{"id":2,"result":{"turnId":"t"}}' '{"method":"item/completed","params":{"threadId":"a","turnId":"t","item":{"type":"agentMessage","id":"new","text":"second","phase":"final_answer"}}}'; IFS= read -r c; printf '%s\n' '{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"t","status":"interrupted"}}}' '{"id":3,"result":{}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 接收) = Codex连接::启动带空位(进程);
        let mut 执行 = 轮次执行::新建(连接.clone(), "a".into(), "op".into(), u64::MAX).unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            let (启动, 屏障) = 执行
                .启动(轮次启动选项 {
                    输入: 轮次输入::文本("hello".into()),
                    工作目录: ".".into(),
                    当前会话名称: None,
                    沙箱策略: None,
                    模型: None,
                    模式: None,
                    推理强度: None,
                })
                .unwrap();
            let (序号, 连接流项::事件(AppServerEvent::Notification(通知))) =
                接收.recv有序项().await.unwrap()
            else {
                panic!("missing notification")
            };
            assert!(执行.记录通知(序号, 通知).unwrap().is_empty());
            let 响应 = 启动.等待().await.unwrap();
            let 事件 = 执行.应用响应(响应, 序号).unwrap();
            assert_eq!(事件.len(), 2);
            assert_eq!(事件[0]["generation"], u64::MAX.to_string());
            assert_eq!(事件[1]["message"]["text"], "first");
            屏障.等待().await.unwrap();
            let (引导, 屏障) = 执行.引导(轮次输入::文本("continue".into())).unwrap();
            let 响应 = 引导.等待().await.unwrap();
            let 水位 = 响应.事件水位();
            执行.应用响应(响应, 水位).unwrap();
            let (序号, 连接流项::事件(AppServerEvent::Notification(通知))) =
                接收.recv有序项().await.unwrap()
            else {
                panic!("missing final notification")
            };
            执行.记录通知(序号, 通知).unwrap();
            assert!(执行.回退期限().is_some());
            屏障.等待().await.unwrap();
            let (中断, 屏障) = 执行.中断().unwrap();
            let (序号, 连接流项::事件(AppServerEvent::Notification(通知))) =
                接收.recv有序项().await.unwrap()
            else {
                panic!("missing completion")
            };
            assert_eq!(执行.记录通知(序号, 通知).unwrap()[0]["type"], "completed");
            let 响应 = 中断.等待().await.unwrap();
            执行.应用响应(响应, 序号).unwrap();
            assert_eq!(执行.结果().unwrap()["status"], "interrupted");
            屏障.等待().await.unwrap();
        })
        .await
        .unwrap();
        let _ = 连接.关闭().await;
    }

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
            assert_eq!(聚合.等待, vec![(0, 旧通知.clone())]);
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
    fn 启动前无轮次归属的通知不占用缓冲() {
        let mut 聚合 = 轮次聚合::新建("a".into()).unwrap();
        for _ in 0..=待确认事件上限 {
            assert!(
                聚合
                    .记录通知(
                        json!({"method":"thread/tokenUsage/updated","params":{"threadId":"a"}})
                    )
                    .unwrap()
                    .is_empty()
            );
            assert!(
                聚合
                    .记录通知(
                        json!({"method":"unknown/event","params":{"threadId":"a","turnId":"t"}})
                    )
                    .unwrap()
                    .is_empty()
            );
        }
        assert_eq!(聚合.等待字节, 0);
        assert!(聚合.等待.is_empty());
        聚合.记录通知(json!({"method":"item/completed","params":{"threadId":"a","turnId":"t","item":{"type":"agentMessage","id":"m","text":"answer"}}})).unwrap();
        let 事件 = 聚合.确认启动(&json!({"turn":{"id":"t"}})).unwrap();
        assert_eq!(事件.len(), 2);
        assert_eq!(事件[1]["message"]["text"], "answer");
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
        assert!(聚合.结果().is_none());
        assert_eq!(聚合.最终文本.as_deref(), Some("second"));
    }

    #[test]
    fn 最终消息之后真实终态优先于超时() {
        for 状态 in ["failed", "interrupted"] {
            let mut 聚合 = 轮次聚合::新建("a".into()).unwrap();
            聚合.确认启动(&json!({"turn":{"id":"t"}})).unwrap();
            聚合.记录通知(json!({"method":"item/completed","params":{"threadId":"a","turnId":"t","item":{"type":"agentMessage","id":"m","text":"answer","phase":"final_answer"}}})).unwrap();
            let 期限 = 聚合.回退期限().unwrap();
            聚合.记录通知(json!({"method":"turn/completed","params":{"threadId":"a","turn":{"id":"t","status":状态}}})).unwrap();
            assert!(!聚合.检查回退(期限));
            let 结果 = 聚合.结果().unwrap();
            assert_eq!(结果["status"], 状态);
            assert_eq!(结果["text"], "answer");
        }
    }

    #[test]
    fn 未知或缺失轮次终态不伪造成功() {
        for 状态 in [Value::Null, json!("inProgress"), json!("unknown")] {
            let mut 聚合 = 轮次聚合::新建("a".into()).unwrap();
            聚合.确认启动(&json!({"turn":{"id":"t"}})).unwrap();
            assert!(matches!(聚合.记录通知(json!({"method":"turn/completed","params":{"threadId":"a","turn":{"id":"t","status":状态}}})), Err(轮次聚合错误::轮次终态无效)));
            assert!(聚合.结果().is_none());
        }
    }

    #[test]
    fn 迟到引导响应不能取消更晚最终消息的回退() {
        let mut 聚合 = 轮次聚合::新建("a".into()).unwrap();
        聚合.确认启动(&json!({"turn":{"id":"t"}})).unwrap();
        聚合.记录带序号通知(12, json!({"method":"item/completed","params":{"threadId":"a","turnId":"t","item":{"type":"agentMessage","id":"m","text":"new","phase":"final_answer"}}})).unwrap();
        let 期限 = 聚合.回退期限().unwrap();
        聚合.引导成功截至("t", 11);
        assert_eq!(聚合.回退期限(), Some(期限));
        聚合.引导成功截至("t", 12);
        assert_eq!(聚合.回退期限(), None);
    }

    #[test]
    fn 输出预算限制条目和字节并隔离超限结果() {
        let 通知 = |编号: &str, 文本: &str| json!({"method":"item/completed","params":{"threadId":"a","turnId":"t","item":{"type":"agentMessage","id":编号,"text":文本}}});
        let mut 聚合 = 轮次聚合::新建("a".into()).unwrap();
        聚合.确认启动(&json!({"turn":{"id":"t"}})).unwrap();
        聚合.记录通知(通知("m", "long text")).unwrap();
        聚合.记录通知(通知("m", "x")).unwrap();
        assert_eq!(聚合.消息.len(), 1);
        assert_eq!(聚合.输出字节, 3);
        assert!(matches!(
            聚合.记录通知(通知("m", &"x".repeat(输出字节上限))),
            Err(轮次聚合错误::输出超限)
        ));
        assert!(matches!(聚合.记录通知(json!({"method":"turn/completed","params":{"threadId":"a","turn":{"id":"t","status":"completed"}}})), Err(轮次聚合错误::输出超限)));
        assert!(聚合.结果().is_none());

        let mut 聚合 = 轮次聚合::新建("a".into()).unwrap();
        聚合.确认启动(&json!({"turn":{"id":"t"}})).unwrap();
        for 编号 in 0..输出条目上限 {
            聚合.记录通知(通知(&编号.to_string(), "x")).unwrap();
        }
        assert!(matches!(
            聚合.记录通知(通知("extra", "x")),
            Err(轮次聚合错误::输出超限)
        ));

        let mut 聚合 = 轮次聚合::新建("a".into()).unwrap();
        聚合.确认启动(&json!({"turn":{"id":"t"}})).unwrap();
        let 图片 = |结果: &str| json!({"method":"item/completed","params":{"threadId":"a","turnId":"t","item":{"type":"imageGeneration","id":"i","result":结果}}});
        聚合.记录通知(图片("first")).unwrap();
        聚合.记录通知(图片("replacement")).unwrap();
        assert_eq!(聚合.图片.len(), 1);
        assert_eq!(聚合.图片[0].1["result"], "replacement");
        assert!(matches!(
            聚合.记录通知(图片(&"x".repeat(输出字节上限))),
            Err(轮次聚合错误::输出超限)
        ));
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
    fn 缺少轮次标识不能归属到当前轮次() {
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
        assert!(事件.is_empty());
        assert!(聚合.记录通知(json!({"method":"turn/completed","params":{"threadId":"b","turn":{"status":"completed"}}})).unwrap().is_empty());
        聚合.记录通知(json!({"method":"turn/completed","params":{"threadId":"a","turn":{"status":"completed"}}})).unwrap();
        assert!(聚合.结果().is_none());
        for 方法 in [
            "thread/tokenUsage/updated",
            "thread/goal/updated",
            "thread/goal/cleared",
        ] {
            assert!(
                聚合
                    .记录通知(json!({"method":方法,"params":{"threadId":"a"}}))
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[test]
    fn 轮次聚合同步追踪工具配对并在缺失输出时隔离诊断() {
        let mut 正常 = 轮次聚合::新建("a".into()).unwrap();
        正常.记录通知(json!({
            "method": "item/started",
            "params": { "threadId": "a", "turnId": "t", "item": { "type": "commandExecution", "id": "call_ok", "callId": "call_ok" } }
        })).unwrap();
        正常.确认启动(&json!({"turn":{"id":"t"}})).unwrap();
        正常.记录通知(json!({
            "method": "item/completed",
            "params": { "threadId": "a", "turnId": "t", "item": { "type": "commandExecution", "id": "call_ok", "callId": "call_ok", "status": "completed" } }
        })).unwrap();
        正常.记录通知(json!({"method":"turn/completed","params":{"threadId":"a","turn":{"id":"t","status":"completed"}}})).unwrap();
        assert!(!正常.工具配对已隔离());
        assert!(正常.工具配对诊断().is_none());

        let mut 异常 = 轮次聚合::新建("a".into()).unwrap();
        异常.确认启动(&json!({"turn":{"id":"t"}})).unwrap();
        异常.记录通知(json!({
            "method": "item/started",
            "params": { "threadId": "a", "turnId": "t", "item": { "type": "mcpToolCall", "id": "call_lost", "callId": "call_lost" } }
        })).unwrap();
        异常.记录工具服务端请求(&json!({
            "id": 9,
            "method": "item/tool/call",
            "params": { "threadId": "a", "turnId": "t", "callId": "call_lost" }
        }));
        assert!(异常.完成工具服务端请求(&json!(9)));
        异常
            .记录通知(json!({"method":"thread/compacted","params":{"threadId":"a"}}))
            .unwrap();
        异常.记录通知(json!({
            "method": "error",
            "params": { "threadId": "a", "turnId": "t", "willRetry": false, "error": { "message": "private-payload: No tool output found for tool call call_lost." } }
        })).unwrap();
        assert!(异常.工具配对已隔离());
        let 诊断 = 异常.工具配对诊断().unwrap();
        assert_eq!(诊断["isolated"], true);
        assert_eq!(诊断["anomalies"].as_array().unwrap().len(), 2);
        assert_eq!(
            诊断["anomalies"][0]["anomalyKind"],
            "compaction_with_unpaired_calls"
        );
        assert_eq!(
            诊断["anomalies"][1]["anomalyKind"],
            "upstream_missing_tool_output"
        );
        assert_eq!(诊断["anomalies"][1]["callId"], "call_lost");
        assert!(!诊断.to_string().contains("private-payload"));
        异常.记录工具传输中断();
    }

    #[tokio::test]
    async fn 启动前压缩缓冲与跨轮完成串用均隔离且阻止成功结果与后续派发() {
        use crate::codex::app_server::tests::test_app_server;
        let mut 压缩缓冲 = 轮次聚合::新建("a".into()).unwrap();
        压缩缓冲
            .记录通知(json!({
                "method": "item/started",
                "params": { "threadId": "a", "turnId": "t", "item": { "type": "commandExecution", "id": "call_pre", "callId": "call_pre" } }
            }))
            .unwrap();
        压缩缓冲
            .记录通知(json!({"method":"thread/compacted","params":{"threadId":"a"}}))
            .unwrap();
        压缩缓冲.确认启动(&json!({"turn":{"id":"t"}})).unwrap();
        压缩缓冲
            .记录通知(json!({
                "method": "item/completed",
                "params": { "threadId": "a", "turnId": "t", "item": { "type": "commandExecution", "id": "call_pre", "callId": "call_pre", "status": "completed" } }
            }))
            .unwrap();
        assert!(压缩缓冲.工具配对已隔离());
        assert_eq!(
            压缩缓冲.工具配对诊断().unwrap()["anomalies"][0]["anomalyKind"],
            "compaction_with_unpaired_calls"
        );

        let mut 跨轮 = 轮次聚合::新建("a".into()).unwrap();
        跨轮.确认启动(&json!({"turn":{"id":"t1"}})).unwrap();
        跨轮
            .记录通知(json!({
                "method": "item/started",
                "params": { "threadId": "a", "turnId": "t1", "item": { "type": "mcpToolCall", "id": "call_cross", "callId": "call_cross" } }
            }))
            .unwrap();
        跨轮
            .记录通知(json!({
                "method": "item/completed",
                "params": { "threadId": "a", "turnId": "t2", "item": { "type": "mcpToolCall", "id": "call_cross", "callId": "call_cross", "status": "completed" } }
            }))
            .unwrap();
        跨轮
            .记录通知(json!({"method":"turn/completed","params":{"threadId":"a","turn":{"id":"t1","status":"completed"}}}))
            .unwrap();
        assert!(跨轮.工具配对已隔离());
        let 结果 = 跨轮.结果().unwrap();
        assert_eq!(结果["status"], "failed");
        assert!(结果["toolCallIntegrity"]["isolated"].as_bool() == Some(true));

        let 进程 = test_app_server(r#"Start-Sleep -Seconds 5"#, r#"exec sleep 5"#).await;
        let (连接, _) = Codex连接::启动带空位(进程);
        let mut 执行 = 轮次执行::新建(连接, "a".into(), "op".into(), 1).unwrap();
        执行.记录工具服务端请求(&json!({
            "id": 42,
            "method": "item/commandExecution/requestApproval",
            "params": { "threadId": "a", "turnId": "t", "callId": "call_x" }
        }));
        执行.记录工具传输中断();
        assert!(执行.工具配对已隔离());
        assert!(matches!(
            执行.引导(轮次输入::文本("hi".into())),
            Err(轮次执行错误::工具配对已隔离)
        ));
    }
}
