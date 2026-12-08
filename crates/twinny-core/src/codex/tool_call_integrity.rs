use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

const 在途调用上限: usize = 4096;
const 已终态记录上限: usize = 4096;
const 服务端请求上限: usize = 4096;
const 全局归属上限: usize = 8192;
const 会话追踪上限: usize = 512;
const 诊断记录上限: usize = 256;
const 标识长度上限: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum 调用阶段 {
    已启动,
    已完成,
    已失败,
    已取消,
    缺失输出,
}

impl 调用阶段 {
    pub fn 协议名称(self) -> &'static str {
        match self {
            Self::已启动 => "started",
            Self::已完成 => "completed",
            Self::已失败 => "failed",
            Self::已取消 => "cancelled",
            Self::缺失输出 => "missing_output",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum 配对异常类型 {
    跨会话串用,
    重复启动,
    重复输出,
    孤立或迟到输出,
    轮次结束未配对,
    压缩期存在未配对调用,
    上游报告缺失工具输出,
    状态超限保守隔离,
    传输中断存在未配对调用,
}

impl 配对异常类型 {
    pub fn 协议名称(self) -> &'static str {
        match self {
            Self::跨会话串用 => "cross_session_mismatch",
            Self::重复启动 => "duplicate_start",
            Self::重复输出 => "duplicate_output",
            Self::孤立或迟到输出 => "orphan_or_late_output",
            Self::轮次结束未配对 => "turn_ended_unpaired",
            Self::压缩期存在未配对调用 => "compaction_with_unpaired_calls",
            Self::上游报告缺失工具输出 => "upstream_missing_tool_output",
            Self::状态超限保守隔离 => "capacity_limit_isolated",
            Self::传输中断存在未配对调用 => "transport_interrupted_unpaired",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct 工具配对诊断 {
    pub 会话标识: String,
    pub 轮次标识: Option<String>,
    pub 调用标识: Option<String>,
    pub 请求标识: Option<String>,
    pub 异常类型: 配对异常类型,
    pub 观测阶段: Option<调用阶段>,
    pub 已隔离: bool,
    pub 可安全重放: bool,
}

impl 工具配对诊断 {
    pub fn 协议值(&self) -> Value {
        json!({
            "threadId": self.会话标识,
            "turnId": self.轮次标识,
            "callId": self.调用标识,
            "rpcRequestId": self.请求标识,
            "anomalyKind": self.异常类型.协议名称(),
            "observedStage": self.观测阶段.map(调用阶段::协议名称),
            "isolated": self.已隔离,
            "safeToReplay": self.可安全重放,
        })
    }
}

#[derive(Debug, Clone)]
struct 在途调用 {
    轮次标识: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum 请求标识键 {
    字符串(String),
    数字(String),
}

impl 请求标识键 {
    fn 协议展示(&self) -> String {
        match self {
            Self::字符串(文本) => format!("str:{文本}"),
            Self::数字(数字) => format!("num:{数字}"),
        }
    }
}

#[derive(Debug, Clone)]
struct 服务端请求关联 {
    轮次标识: Option<String>,
    调用标识: Option<String>,
}

/// 单会话工具调用与输出配对完整性追踪器，检测到配对异常时保守隔离当前会话。
#[derive(Debug, Clone)]
pub struct 工具配对追踪器 {
    会话: String,
    在途: HashMap<String, 在途调用>,
    已终态: HashMap<String, 调用阶段>,
    终态顺序: VecDeque<String>,
    服务端请求: HashMap<请求标识键, 服务端请求关联>,
    诊断: VecDeque<工具配对诊断>,
    已隔离: bool,
}

impl 工具配对追踪器 {
    pub fn 新建(会话: String) -> Self {
        Self {
            会话,
            在途: HashMap::new(),
            已终态: HashMap::new(),
            终态顺序: VecDeque::new(),
            服务端请求: HashMap::new(),
            诊断: VecDeque::new(),
            已隔离: false,
        }
    }

    pub fn 会话标识(&self) -> &str {
        &self.会话
    }

    pub fn 是否已隔离(&self) -> bool {
        self.已隔离
    }

    pub fn 在途调用数(&self) -> usize {
        self.在途.len()
    }

    pub fn 诊断条数(&self) -> usize {
        self.诊断.len()
    }

    pub fn 确认核对解除隔离(&mut self) {
        self.已隔离 = false;
    }

    pub fn 关注通知(&self, 通知: &Value) -> bool {
        let 参数 = &通知["params"];
        let Some((调用标识, _)) = 提取工具调用条目(&参数["item"]) else {
            return false;
        };
        self.在途.contains_key(&调用标识) || self.已终态.contains_key(&调用标识)
    }

    pub(crate) fn 包含在途(&self, 调用标识: &str) -> bool {
        self.在途.contains_key(调用标识)
    }

    pub(crate) fn 已终态包含(&self, 调用标识: &str) -> bool {
        self.已终态.contains_key(调用标识)
    }

    pub(crate) fn 可回收空闲(&self) -> bool {
        self.在途.is_empty() && self.服务端请求.is_empty() && !self.已隔离
    }

    pub(crate) fn 存在未结调用(&self) -> bool {
        !self.在途.is_empty() || !self.服务端请求.is_empty()
    }

    pub fn 脱敏诊断报告(&self) -> Value {
        let 记录: Vec<Value> = self.诊断.iter().map(工具配对诊断::协议值).collect();
        let 在途列表: Vec<&str> = self.在途.keys().map(String::as_str).collect();
        json!({
            "threadId": self.会话,
            "isolated": self.已隔离,
            "inFlightCount": self.在途.len(),
            "inFlightCallIds": 在途列表,
            "anomalies": 记录,
        })
    }

    pub fn 记录通知(&mut self, 通知: &Value) {
        let _ = self.记录通知并返回移出的在途调用标识(通知);
    }

    pub(crate) fn 记录通知并返回移出的在途调用标识(
        &mut self,
        通知: &Value,
    ) -> Vec<String> {
        let mut 移出的在途调用标识 = Vec::new();
        let 方法 = 通知.get("method").and_then(Value::as_str).unwrap_or("");
        let 参数 = &通知["params"];
        if let Some(线程) = 提取非空字段(参数, &["threadId", "thread_id"])
            && 线程 != self.会话
        {
            return 移出的在途调用标识;
        }
        match 方法 {
            "item/started" => self.处理调用启动(参数),
            "item/completed" => {
                if let Some(标识) = self.处理调用完成(参数) {
                    移出的在途调用标识.push(标识);
                }
            }
            "turn/completed" => 移出的在途调用标识.extend(self.处理轮次完成(参数)),
            "thread/compacted" | "context/compacted" => self.处理上下文压缩(参数),
            "error" => {
                if let Some(标识) = self.处理错误通知(参数) {
                    移出的在途调用标识.push(标识);
                }
            }
            "serverRequest/resolved" => {
                if let Some(请求标识) = 参数.get("requestId").or_else(|| 参数.get("id")) {
                    self.完成服务端请求(请求标识);
                }
            }
            _ => {}
        }
        移出的在途调用标识
    }

    pub fn 记录服务端请求(&mut self, 请求: &Value) {
        let 参数 = &请求["params"];
        let 请求标识 = 提取请求标识(请求.get("id"));
        if let Some(线程) = 提取非空字段(参数, &["threadId", "thread_id"])
            && 线程 != self.会话
        {
            self.隔离并记录(
                None,
                提取工具标识(参数),
                请求标识.as_ref().map(请求标识键::协议展示),
                配对异常类型::跨会话串用,
                None,
            );
            return;
        }
        let Some(请求键) = 请求标识 else {
            return;
        };
        if self.服务端请求.len() >= 服务端请求上限 && !self.服务端请求.contains_key(&请求键)
        {
            self.隔离并记录(
                提取轮次标识(参数),
                提取工具标识(参数),
                Some(请求键.协议展示()),
                配对异常类型::状态超限保守隔离,
                None,
            );
            return;
        }
        self.服务端请求.insert(
            请求键,
            服务端请求关联 {
                轮次标识: 提取轮次标识(参数),
                调用标识: 提取工具标识(参数),
            },
        );
    }

    pub fn 完成服务端请求(&mut self, 请求标识: &Value) -> bool {
        let Some(请求键) = 提取请求标识(Some(请求标识)) else {
            return false;
        };
        self.服务端请求.remove(&请求键).is_some()
    }

    pub fn 记录传输中断(&mut self) {
        if self.在途.is_empty() && self.服务端请求.is_empty() {
            return;
        }
        let 待记录: Vec<(String, Option<String>)> = self
            .在途
            .iter()
            .map(|(调用标识, 项)| (调用标识.clone(), 项.轮次标识.clone()))
            .collect();
        for (调用标识, 轮次标识) in 待记录 {
            self.隔离并记录(
                轮次标识,
                Some(调用标识),
                None,
                配对异常类型::传输中断存在未配对调用,
                Some(调用阶段::已启动),
            );
        }
        let 未结请求: Vec<(String, Option<String>, Option<String>)> = self
            .服务端请求
            .iter()
            .map(|(请求键, 关联)| {
                (
                    请求键.协议展示(),
                    关联.轮次标识.clone(),
                    关联.调用标识.clone(),
                )
            })
            .collect();
        for (请求键, 轮次标识, 调用标识) in 未结请求 {
            self.隔离并记录(
                轮次标识,
                调用标识,
                Some(请求键),
                配对异常类型::传输中断存在未配对调用,
                None,
            );
        }
    }

    fn 处理调用启动(&mut self, 参数: &Value) {
        let Some((调用标识, _)) = 提取工具调用条目(&参数["item"]) else {
            return;
        };
        let 轮次标识 = 提取轮次标识(参数);
        if let Some(旧记录) = self.在途.get(&调用标识) {
            let 异常 = if 旧记录.轮次标识 != 轮次标识 {
                配对异常类型::跨会话串用
            } else {
                配对异常类型::重复启动
            };
            self.隔离并记录(轮次标识, Some(调用标识), None, 异常, Some(调用阶段::已启动));
            return;
        }
        if let Some(&旧阶段) = self.已终态.get(&调用标识) {
            self.隔离并记录(
                轮次标识,
                Some(调用标识),
                None,
                配对异常类型::重复启动,
                Some(旧阶段),
            );
            return;
        }
        if self.在途.len() >= 在途调用上限 {
            self.隔离并记录(
                轮次标识,
                Some(调用标识),
                None,
                配对异常类型::状态超限保守隔离,
                None,
            );
            return;
        }
        self.在途.insert(调用标识, 在途调用 { 轮次标识 });
    }

    fn 处理调用完成(&mut self, 参数: &Value) -> Option<String> {
        let (调用标识, 终态) = 提取工具调用条目(&参数["item"])?;
        let 轮次标识 = 提取轮次标识(参数);
        if let Some(在途项) = self.在途.remove(&调用标识) {
            if 在途项.轮次标识.is_some() && 轮次标识.is_some() && 在途项.轮次标识 != 轮次标识
            {
                self.记录终态(&调用标识, 调用阶段::缺失输出);
                self.隔离并记录(
                    轮次标识,
                    Some(调用标识.clone()),
                    None,
                    配对异常类型::跨会话串用,
                    Some(调用阶段::已启动),
                );
                return Some(调用标识);
            }
            self.记录终态(&调用标识, 终态);
            return Some(调用标识);
        }
        if let Some(&既有阶段) = self.已终态.get(&调用标识) {
            self.隔离并记录(
                轮次标识,
                Some(调用标识),
                None,
                配对异常类型::重复输出,
                Some(既有阶段),
            );
            return None;
        }
        self.记录终态(&调用标识, 终态);
        self.隔离并记录(
            轮次标识,
            Some(调用标识),
            None,
            配对异常类型::孤立或迟到输出,
            None,
        );
        None
    }

    fn 处理轮次完成(&mut self, 参数: &Value) -> Vec<String> {
        let 轮次标识 = 参数
            .pointer("/turn/id")
            .and_then(Value::as_str)
            .filter(|值| !值.is_empty() && 值.len() <= 标识长度上限)
            .map(str::to_owned)
            .or_else(|| 提取轮次标识(参数));
        let Some(轮次) = 轮次标识 else {
            return Vec::new();
        };
        let 未配对: Vec<String> = self
            .在途
            .iter()
            .filter(|(_, 项)| 项.轮次标识.as_deref() == Some(轮次.as_str()))
            .map(|(调用标识, _)| 调用标识.clone())
            .collect();
        for 调用标识 in &未配对 {
            self.在途.remove(调用标识);
            self.记录终态(调用标识, 调用阶段::缺失输出);
            self.隔离并记录(
                Some(轮次.clone()),
                Some(调用标识.clone()),
                None,
                配对异常类型::轮次结束未配对,
                Some(调用阶段::已启动),
            );
        }
        let 未结请求: Vec<请求标识键> = self
            .服务端请求
            .iter()
            .filter(|(_, 关联)| 关联.轮次标识.as_deref() == Some(轮次.as_str()))
            .map(|(请求键, _)| 请求键.clone())
            .collect();
        for 请求键 in 未结请求 {
            if let Some(关联) = self.服务端请求.remove(&请求键) {
                self.隔离并记录(
                    关联.轮次标识,
                    关联.调用标识,
                    Some(请求键.协议展示()),
                    配对异常类型::轮次结束未配对,
                    None,
                );
            }
        }
        未配对
    }

    fn 处理上下文压缩(&mut self, 参数: &Value) {
        if self.在途.is_empty() {
            return;
        }
        let 轮次标识 = 提取轮次标识(参数);
        let 待记录: Vec<(String, Option<String>)> = self
            .在途
            .iter()
            .map(|(调用标识, 项)| {
                (
                    调用标识.clone(),
                    项.轮次标识.clone().or_else(|| 轮次标识.clone()),
                )
            })
            .collect();
        for (调用标识, 轮次) in 待记录 {
            self.隔离并记录(
                轮次,
                Some(调用标识),
                None,
                配对异常类型::压缩期存在未配对调用,
                Some(调用阶段::已启动),
            );
        }
    }

    fn 处理错误通知(&mut self, 参数: &Value) -> Option<String> {
        let 文本 = 参数
            .pointer("/error/message")
            .and_then(Value::as_str)
            .or_else(|| 参数.get("message").and_then(Value::as_str))
            .unwrap_or("");
        let 原始标识 = 提取缺失输出调用标识(文本)?;
        let 轮次标识 = 提取轮次标识(参数);
        let mut 已离途 = None;
        let (可信标识, 观测阶段) = if self.在途.remove(&原始标识).is_some() {
            self.记录终态(&原始标识, 调用阶段::缺失输出);
            已离途 = Some(原始标识.clone());
            (Some(原始标识), Some(调用阶段::已启动))
        } else if let Some(&阶段) = self.已终态.get(&原始标识) {
            (Some(原始标识), Some(阶段))
        } else {
            (None, None)
        };
        self.隔离并记录(
            轮次标识,
            可信标识,
            None,
            配对异常类型::上游报告缺失工具输出,
            观测阶段,
        );
        已离途
    }

    fn 记录终态(&mut self, 调用标识: &str, 阶段: 调用阶段) {
        if !self.已终态.contains_key(调用标识) {
            if self.已终态.len() >= 已终态记录上限
                && let Some(最旧) = self.终态顺序.pop_front()
            {
                self.已终态.remove(&最旧);
            }
            self.终态顺序.push_back(调用标识.to_owned());
        }
        self.已终态.insert(调用标识.to_owned(), 阶段);
    }

    fn 隔离并记录(
        &mut self,
        轮次标识: Option<String>,
        调用标识: Option<String>,
        请求标识: Option<String>,
        异常类型: 配对异常类型,
        观测阶段: Option<调用阶段>,
    ) {
        self.已隔离 = true;
        if self.诊断.len() >= 诊断记录上限 {
            self.诊断.pop_front();
        }
        self.诊断.push_back(工具配对诊断 {
            会话标识: self.会话.clone(),
            轮次标识,
            调用标识,
            请求标识,
            异常类型,
            观测阶段,
            已隔离: true,
            可安全重放: false,
        });
    }
}

/// 多会话工具调用配对协调器，确保单会话隔离与跨 Thread `call_id` 串用检测。
#[derive(Debug, Default)]
pub struct 多会话配对协调器 {
    追踪器: HashMap<String, 工具配对追踪器>,
    会话顺序: VecDeque<String>,
    隔离持久化目录: Option<PathBuf>,
    持久隔离缓存: HashSet<String>,
    持久隔离顺序: VecDeque<String>,
    全局保守隔离: bool,
    后台待写入: Option<Vec<String>>,
    全局调用归属: HashMap<String, String>,
    可回收归属: VecDeque<String>,
}

impl 多会话配对协调器 {
    pub fn 新建() -> Self {
        Self::default()
    }

    pub fn 新建带持久化目录(根目录: PathBuf) -> Self {
        Self {
            隔离持久化目录: Some(根目录.join("twinny-tool-call-isolated-v1")),
            ..Self::default()
        }
    }

    /// 调用方须在每次处理事件后取走待写入会话。
    pub fn 新建后台持久化() -> Self {
        Self {
            后台待写入: Some(Vec::new()),
            ..Self::default()
        }
    }

    pub fn 取出待写入隔离(&mut self) -> Vec<String> {
        self.后台待写入
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// 后台持久化确认后，允许已落盘的缓存项在容量受限时被淘汰。
    pub fn 确认隔离标记已写入(&mut self, 会话标识: &str) {
        if self.持久隔离缓存.contains(会话标识)
            && !self.持久隔离顺序.iter().any(|标识| 标识 == 会话标识)
        {
            self.持久隔离顺序.push_back(会话标识.to_owned());
        }
    }

    pub fn 写入持久隔离标记(根目录: &Path, 会话标识: &str) -> std::io::Result<()> {
        写入隔离标记(&根目录.join("twinny-tool-call-isolated-v1"), 会话标识)
    }

    pub fn 会话(&self, 会话标识: &str) -> Option<&工具配对追踪器> {
        self.追踪器.get(会话标识)
    }

    pub fn 内存是否已隔离(&self, 会话标识: &str) -> bool {
        self.全局保守隔离 || self.单会话内存已隔离(会话标识)
    }

    fn 单会话内存已隔离(&self, 会话标识: &str) -> bool {
        self.持久隔离缓存.contains(会话标识)
            || self
                .追踪器
                .get(会话标识)
                .is_some_and(工具配对追踪器::是否已隔离)
    }

    pub fn 检查持久化隔离(根目录: &Path, 会话标识: &str) -> bool {
        // 持久化存储读取异常时保守保持隔离。
        Self::读取持久化隔离(根目录, 会话标识).unwrap_or(true)
    }

    pub fn 读取持久化隔离(根目录: &Path, 会话标识: &str) -> std::io::Result<bool> {
        let 目录 = 根目录.join("twinny-tool-call-isolated-v1");
        let 路径 = 隔离标记路径(&目录, 会话标识);
        路径.try_exists()
    }

    pub fn 是否已隔离(&self, 会话标识: &str) -> bool {
        if self.内存是否已隔离(会话标识) {
            return true;
        }
        self.隔离持久化目录.as_deref().is_some_and(|目录| {
            let 路径 = 隔离标记路径(目录, 会话标识);
            // 持久化存储读取异常时保守保持隔离。
            路径.try_exists().unwrap_or(true)
        })
    }

    pub fn 确认核对解除隔离(&mut self, 会话标识: &str) {
        self.持久隔离缓存.remove(会话标识);
        self.持久隔离顺序.retain(|标识| 标识 != 会话标识);
        // 缓存中缺少持久化顺序记录并不代表磁盘上不存在旧标记；目录可用时始终尝试删除对应会话的隔离标记。
        if let Some(目录) = &self.隔离持久化目录
            && 目录.is_dir()
        {
            let 路径 = 隔离标记路径(目录, 会话标识);
            if let Err(错误) = fs::remove_file(&路径)
                && 错误.kind() != std::io::ErrorKind::NotFound
            {
                // 删除持久化隔离标记失败时仅保留单会话内存隔离，避免误伤其他健康会话；仅当缓存无处淘汰时再升级为全局保守隔离。
                self.保留单会话缓存隔离(会话标识);
                return;
            }
        }
        if let Some(追踪) = self.追踪器.get_mut(会话标识) {
            追踪.确认核对解除隔离();
        }
    }

    pub fn 确认核对解除全局隔离(&mut self) {
        self.全局保守隔离 = false;
    }

    pub fn 脱敏诊断报告内存(&self, 会话标识: &str) -> Option<Value> {
        self.组织脱敏诊断报告(会话标识, self.内存是否已隔离(会话标识))
    }

    pub fn 脱敏诊断报告(&self, 会话标识: &str) -> Option<Value> {
        self.组织脱敏诊断报告(会话标识, self.是否已隔离(会话标识))
    }

    fn 组织脱敏诊断报告(&self, 会话标识: &str, 已隔离: bool) -> Option<Value> {
        if let Some(追踪) = self.追踪器.get(会话标识) {
            if !已隔离 && 追踪.诊断条数() == 0 {
                return None;
            }
            let mut 报告 = 追踪.脱敏诊断报告();
            if 已隔离 {
                报告["isolated"] = json!(true);
                if 报告["anomalies"].as_array().is_some_and(Vec::is_empty) {
                    报告["anomalies"] = json!([{
                        "threadId": 会话标识,
                        "turnId": null,
                        "callId": null,
                        "rpcRequestId": null,
                        "anomalyKind": 配对异常类型::状态超限保守隔离.协议名称(),
                        "observedStage": null,
                        "isolated": true,
                        "safeToReplay": false,
                    }]);
                }
            }
            return Some(报告);
        }
        已隔离.then(|| {
            json!({
                "threadId": 会话标识,
                "isolated": true,
                "inFlightCount": 0,
                "inFlightCallIds": [],
                "anomalies": [{
                    "threadId": 会话标识,
                    "turnId": null,
                    "callId": null,
                    "rpcRequestId": null,
                    "anomalyKind": 配对异常类型::状态超限保守隔离.协议名称(),
                    "observedStage": null,
                    "isolated": true,
                    "safeToReplay": false,
                }],
            })
        })
    }

    pub fn 记录通知(&mut self, 通知: &Value) {
        let 会话 = 提取非空字段(&通知["params"], &["threadId", "thread_id"]);
        let 已隔离 = 会话
            .as_deref()
            .is_some_and(|标识| self.单会话内存已隔离(标识));
        self.处理通知(通知);
        if let Some(标识) = 会话
            && !已隔离
            && self.单会话内存已隔离(&标识)
        {
            self.记录持久隔离(&标识);
        }
    }

    fn 处理通知(&mut self, 通知: &Value) {
        let 方法 = 通知.get("method").and_then(Value::as_str).unwrap_or("");
        let 参数 = &通知["params"];
        let Some(会话标识) = 提取非空字段(参数, &["threadId", "thread_id"]) else {
            return;
        };
        match 方法 {
            "item/started" | "item/completed" => {
                let Some((调用标识, _)) = 提取工具调用条目(&参数["item"]) else {
                    return;
                };
                if let Some(原会话) = self.全局调用归属.get(&调用标识).cloned()
                    && 原会话 != 会话标识
                {
                    if let Some(追踪) = self.获取或创建(&会话标识) {
                        追踪.隔离并记录(
                            提取轮次标识(参数),
                            Some(调用标识),
                            None,
                            配对异常类型::跨会话串用,
                            None,
                        );
                    }
                    return;
                }
                if self.获取或创建(&会话标识).is_none() {
                    return;
                }
                let 新归属 = !self.全局调用归属.contains_key(&调用标识);
                if !self.登记全局归属(&调用标识, &会话标识, 提取轮次标识(参数))
                {
                    return;
                }
                let 追踪 = self
                    .追踪器
                    .get_mut(&会话标识)
                    .expect("session tracker inserted");
                let 原先在途 = 追踪.包含在途(&调用标识);
                let mut 待标记为可回收的调用标识 =
                    追踪.记录通知并返回移出的在途调用标识(通知);
                if 追踪.包含在途(&调用标识) {
                    if !新归属 && !原先在途 {
                        self.可回收归属.retain(|标识| 标识 != &调用标识);
                    }
                } else if 新归属 && 待标记为可回收的调用标识.is_empty() {
                    if 追踪.已终态包含(&调用标识) {
                        待标记为可回收的调用标识.push(调用标识);
                    } else {
                        self.全局调用归属.remove(&调用标识);
                    }
                }
                self.标记可回收归属(待标记为可回收的调用标识);
            }
            "turn/completed" | "thread/compacted" | "context/compacted" => {
                if let Some(追踪) = self.追踪器.get_mut(&会话标识) {
                    let 移出的在途调用标识 =
                        追踪.记录通知并返回移出的在途调用标识(通知);
                    self.标记可回收归属(移出的在途调用标识);
                }
            }
            "error" => {
                let 文本 = 参数
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .or_else(|| 参数.get("message").and_then(Value::as_str))
                    .unwrap_or("");
                if 提取缺失输出调用标识(文本).is_none() {
                    return;
                }
                if let Some(追踪) = self.获取或创建(&会话标识) {
                    let 移出的在途调用标识 =
                        追踪.记录通知并返回移出的在途调用标识(通知);
                    self.标记可回收归属(移出的在途调用标识);
                }
            }
            "serverRequest/resolved" => {
                if let Some(请求标识) = 参数.get("requestId").or_else(|| 参数.get("id"))
                    && let Some(追踪) = self.追踪器.get_mut(&会话标识)
                {
                    追踪.完成服务端请求(请求标识);
                }
            }
            _ => {}
        }
    }

    pub fn 记录服务端请求(&mut self, 请求: &Value) {
        if 提取请求标识(请求.get("id")).is_none() {
            return;
        }
        let 参数 = &请求["params"];
        let Some(会话标识) = 提取非空字段(参数, &["threadId", "thread_id"]) else {
            return;
        };
        let 已隔离 = self.单会话内存已隔离(&会话标识);
        if let Some(追踪) = self.获取或创建(&会话标识) {
            追踪.记录服务端请求(请求);
        }
        if !已隔离 && self.单会话内存已隔离(&会话标识) {
            self.记录持久隔离(&会话标识);
        }
    }

    pub fn 完成服务端请求(&mut self, 会话标识: &str, 请求标识: &Value) -> bool {
        self.追踪器
            .get_mut(会话标识)
            .is_some_and(|追踪| 追踪.完成服务端请求(请求标识))
    }

    pub fn 记录传输中断(&mut self) {
        let mut 新隔离 = Vec::new();
        for (标识, 追踪) in &mut self.追踪器 {
            let 已隔离 = 追踪.是否已隔离();
            if 追踪.存在未结调用() {
                追踪.记录传输中断();
            }
            if !已隔离 && 追踪.是否已隔离() {
                新隔离.push(标识.clone());
            }
        }
        for 标识 in 新隔离 {
            self.记录持久隔离(&标识);
        }
    }

    fn 获取或创建(&mut self, 会话标识: &str) -> Option<&mut 工具配对追踪器> {
        if !self.追踪器.contains_key(会话标识) {
            if self.追踪器.len() >= 会话追踪上限 {
                let 轮数 = self.会话顺序.len();
                let mut 已回收 = false;
                for _ in 0..轮数 {
                    let Some(候选) = self.会话顺序.pop_front() else {
                        break;
                    };
                    if self
                        .追踪器
                        .get(&候选)
                        .is_some_and(工具配对追踪器::可回收空闲)
                    {
                        self.追踪器.remove(&候选);
                        已回收 = true;
                        break;
                    }
                    self.会话顺序.push_back(候选);
                }
                if !已回收 {
                    self.记录持久隔离(会话标识);
                    return None;
                }
            }
            self.会话顺序.push_back(会话标识.to_owned());
            self.追踪器.insert(
                会话标识.to_owned(),
                工具配对追踪器::新建(会话标识.to_owned()),
            );
        }
        self.追踪器.get_mut(会话标识)
    }

    fn 保留单会话缓存隔离(&mut self, 会话标识: &str) {
        let 缓存 = &self.持久隔离缓存;
        self.持久隔离顺序.retain(|标识| 缓存.contains(标识));
        if self.持久隔离缓存.contains(会话标识) {
            return;
        }
        if self.持久隔离缓存.len() >= 会话追踪上限 {
            let Some(最旧) = self.持久隔离顺序.pop_front() else {
                self.全局保守隔离 = true;
                return;
            };
            self.持久隔离缓存.remove(&最旧);
        }
        self.持久隔离缓存.insert(会话标识.to_owned());
    }

    fn 记录持久隔离(&mut self, 会话标识: &str) {
        if let Some(待写入) = &mut self.后台待写入 {
            待写入.push(会话标识.to_owned());
        }
        let 已持久化 = if let Some(目录) = &self.隔离持久化目录 {
            写入隔离标记(目录, 会话标识).is_ok()
        } else {
            false
        };
        if !已持久化 {
            self.保留单会话缓存隔离(会话标识);
            return;
        }
        let 缓存 = &self.持久隔离缓存;
        self.持久隔离顺序.retain(|标识| 缓存.contains(标识));
        if self.持久隔离缓存.contains(会话标识) {
            if !self.持久隔离顺序.iter().any(|标识| 标识 == 会话标识) {
                self.持久隔离顺序.push_back(会话标识.to_owned());
            }
            return;
        }
        if self.持久隔离缓存.len() >= 会话追踪上限 {
            let Some(最旧) = self.持久隔离顺序.pop_front() else {
                // 缓存已被未落盘条目占满；当前会话的隔离标记已安全落盘。
                return;
            };
            self.持久隔离缓存.remove(&最旧);
        }
        self.持久隔离顺序.push_back(会话标识.to_owned());
        self.持久隔离缓存.insert(会话标识.to_owned());
    }

    fn 标记可回收归属(&mut self, 移出的在途调用标识: Vec<String>) {
        for 调用标识 in 移出的在途调用标识 {
            if self.全局调用归属.contains_key(&调用标识) {
                if self.可回收归属.len() >= 全局归属上限
                    && let Some(旧) = self.可回收归属.pop_front()
                {
                    self.全局调用归属.remove(&旧);
                }
                self.可回收归属.push_back(调用标识);
            }
        }
    }

    fn 登记全局归属(
        &mut self,
        调用标识: &str,
        会话标识: &str,
        轮次标识: Option<String>,
    ) -> bool {
        if self.全局调用归属.contains_key(调用标识) {
            return true;
        }
        while self.全局调用归属.len() >= 全局归属上限 {
            let Some(候选) = self.可回收归属.pop_front() else {
                if let Some(追踪) = self.追踪器.get_mut(会话标识) {
                    追踪.隔离并记录(
                        轮次标识,
                        Some(调用标识.to_owned()),
                        None,
                        配对异常类型::状态超限保守隔离,
                        None,
                    );
                }
                return false;
            };
            let 仍在途 = self
                .全局调用归属
                .get(&候选)
                .and_then(|原会话| self.追踪器.get(原会话))
                .is_some_and(|追踪| 追踪.包含在途(&候选));
            if !仍在途 {
                self.全局调用归属.remove(&候选);
            }
        }
        self.全局调用归属
            .insert(调用标识.to_owned(), 会话标识.to_owned());
        true
    }
}

fn 隔离标记路径(目录: &Path, 会话标识: &str) -> PathBuf {
    let mut 摘要 = Sha256::new();
    摘要.update(会话标识.as_bytes());
    let 结果 = 摘要.finalize();
    let mut 编码 = String::with_capacity(64);
    for 字节 in 结果 {
        use std::fmt::Write;
        let _ = write!(&mut 编码, "{字节:02x}");
    }
    目录.join(format!("{编码}.marker"))
}

fn 写入隔离标记(目录: &Path, 会话标识: &str) -> std::io::Result<()> {
    fs::create_dir_all(目录)?;
    let 路径 = 隔离标记路径(目录, 会话标识);
    if !路径.exists() {
        fs::write(路径, b"isolated\n")?;
    }
    Ok(())
}

pub fn 提取缺失输出调用标识(消息: &str) -> Option<String> {
    const 前缀: &str = "No tool output found for tool call ";
    let (_, 余下) = 消息.split_once(前缀)?;
    let 原始 = 余下
        .split(|字符: char| {
            字符.is_whitespace() || matches!(字符, '.' | ',' | ';' | ':' | ')' | ']' | '"' | '\'')
        })
        .next()
        .unwrap_or("");
    if 原始.is_empty() || 原始.len() > 标识长度上限 {
        return None;
    }
    Some(原始.to_owned())
}

fn 提取非空字段(对象: &Value, 候选键: &[&str]) -> Option<String> {
    候选键.iter().find_map(|键| {
        对象
            .get(*键)
            .and_then(Value::as_str)
            .filter(|值| !值.is_empty() && 值.len() <= 标识长度上限)
            .map(str::to_owned)
    })
}

fn 提取轮次标识(参数: &Value) -> Option<String> {
    提取非空字段(参数, &["turnId", "turn_id"])
}

fn 提取工具标识(参数: &Value) -> Option<String> {
    提取非空字段(参数, &["callId", "call_id", "itemId", "item_id"])
}

fn 提取请求标识(标识: Option<&Value>) -> Option<请求标识键> {
    let 值 = 标识?;
    match 值 {
        Value::String(文本) if !文本.is_empty() && 文本.len() <= 标识长度上限 => {
            Some(请求标识键::字符串(文本.clone()))
        }
        Value::Number(数字) => Some(请求标识键::数字(数字.to_string())),
        _ => None,
    }
}

fn 是工具调用类型(类型: &str) -> bool {
    matches!(
        类型,
        "commandExecution"
            | "fileChange"
            | "mcpToolCall"
            | "dynamicToolCall"
            | "webSearch"
            | "customToolCall"
            | "toolCall"
            | "functionCall"
            | "function_call"
    )
}

fn 提取工具调用条目(条目: &Value) -> Option<(String, 调用阶段)> {
    if !条目.is_object() {
        return None;
    }
    let 类型 = 提取非空字段(条目, &["type", "kind"]).unwrap_or_default();
    let 显式调用标识 = 提取非空字段(条目, &["callId", "call_id"]);
    if !是工具调用类型(&类型) && 显式调用标识.is_none() {
        return None;
    }
    let 调用标识 = 显式调用标识.or_else(|| 提取非空字段(条目, &["id"]))?;
    let 阶段 = match 条目.get("status").and_then(Value::as_str) {
        Some("failed" | "error") => 调用阶段::已失败,
        Some("cancelled" | "canceled" | "declined" | "interrupted") => 调用阶段::已取消,
        _ => 调用阶段::已完成,
    };
    Some((调用标识, 阶段))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn 工具启动通知(线程: &str, 轮次: &str, 调用: &str, 类型: &str) -> Value {
        json!({
            "method": "item/started",
            "params": {
                "threadId": 线程,
                "turnId": 轮次,
                "item": { "type": 类型, "id": 调用, "callId": 调用 }
            }
        })
    }

    fn 工具完成通知(线程: &str, 轮次: &str, 调用: &str, 状态: &str) -> Value {
        json!({
            "method": "item/completed",
            "params": {
                "threadId": 线程,
                "turnId": 轮次,
                "item": { "type": "commandExecution", "id": 调用, "callId": 调用, "status": 状态 }
            }
        })
    }

    #[test]
    fn 并行乱序工具调用正常配对时不误报隔离() {
        let mut 追踪 = 工具配对追踪器::新建("t1".into());
        追踪.记录通知(&工具启动通知(
            "t1",
            "turn1",
            "call_1",
            "commandExecution",
        ));
        追踪.记录通知(&工具启动通知("t1", "turn1", "call_2", "mcpToolCall"));
        assert_eq!(追踪.在途调用数(), 2);
        追踪.记录通知(&工具完成通知("t1", "turn1", "call_2", "completed"));
        追踪.记录通知(&工具完成通知("t1", "turn1", "call_1", "completed"));
        追踪.记录通知(&json!({
            "method": "turn/completed",
            "params": { "threadId": "t1", "turn": { "id": "turn1", "status": "completed" } }
        }));
        assert!(!追踪.是否已隔离());
        assert_eq!(追踪.在途调用数(), 0);
        assert_eq!(追踪.诊断条数(), 0);
    }

    #[test]
    fn 轮次结束仍有未配对工具调用时隔离会话并输出脱敏诊断() {
        let mut 追踪 = 工具配对追踪器::新建("t1".into());
        追踪.记录通知(&工具启动通知(
            "t1",
            "turn1",
            "call_a",
            "commandExecution",
        ));
        追踪.记录通知(&工具启动通知("t1", "turn1", "call_b", "fileChange"));
        追踪.记录通知(&工具完成通知("t1", "turn1", "call_a", "completed"));
        追踪.记录通知(&json!({
            "method": "turn/completed",
            "params": { "threadId": "t1", "turn": { "id": "turn1", "status": "completed" } }
        }));
        assert!(追踪.是否已隔离());
        assert_eq!(追踪.在途调用数(), 0);
        let 报告 = 追踪.脱敏诊断报告();
        assert_eq!(报告["isolated"], true);
        assert_eq!(报告["anomalies"].as_array().unwrap().len(), 1);
        assert_eq!(报告["anomalies"][0]["callId"], "call_b");
        assert_eq!(报告["anomalies"][0]["anomalyKind"], "turn_ended_unpaired");
        assert_eq!(报告["anomalies"][0]["observedStage"], "started");
        assert_eq!(报告["anomalies"][0]["safeToReplay"], false);
    }

    #[test]
    fn 重复启动重复输出和孤立输出均触发隔离() {
        let mut 重复启动 = 工具配对追踪器::新建("t1".into());
        重复启动.记录通知(&工具启动通知(
            "t1",
            "turn1",
            "call_dup",
            "commandExecution",
        ));
        重复启动.记录通知(&工具启动通知(
            "t1",
            "turn1",
            "call_dup",
            "commandExecution",
        ));
        assert!(重复启动.是否已隔离());
        assert_eq!(
            重复启动.脱敏诊断报告()["anomalies"][0]["anomalyKind"],
            "duplicate_start"
        );

        let mut 重复输出 = 工具配对追踪器::新建("t1".into());
        重复输出.记录通知(&工具启动通知(
            "t1",
            "turn1",
            "call_x",
            "commandExecution",
        ));
        重复输出.记录通知(&工具完成通知("t1", "turn1", "call_x", "completed"));
        重复输出.记录通知(&工具完成通知("t1", "turn1", "call_x", "completed"));
        assert!(重复输出.是否已隔离());
        assert_eq!(
            重复输出.脱敏诊断报告()["anomalies"][0]["anomalyKind"],
            "duplicate_output"
        );

        let mut 孤立输出 = 工具配对追踪器::新建("t1".into());
        孤立输出.记录通知(&工具完成通知(
            "t1",
            "turn1",
            "call_orphan",
            "completed",
        ));
        assert!(孤立输出.是否已隔离());
        assert_eq!(
            孤立输出.脱敏诊断报告()["anomalies"][0]["anomalyKind"],
            "orphan_or_late_output"
        );
    }

    #[test]
    fn 提取并脱敏记录上游缺失工具输出错误() {
        assert_eq!(
            提取缺失输出调用标识(
                "Invalid request: No tool output found for tool call call_abc_123."
            )
            .as_deref(),
            Some("call_abc_123")
        );
        assert_eq!(提取缺失输出调用标识("unrelated error"), None);

        let mut 追踪 = 工具配对追踪器::新建("t1".into());
        追踪.记录通知(&工具启动通知(
            "t1",
            "turn1",
            "call_secret_1",
            "dynamicToolCall",
        ));
        追踪.记录通知(&json!({
            "method": "error",
            "params": {
                "threadId": "t1",
                "turnId": "turn1",
                "error": { "message": "secret-token-xyz: No tool output found for tool call call_secret_1." }
            }
        }));
        assert!(追踪.是否已隔离());
        let 报告 = 追踪.脱敏诊断报告();
        assert_eq!(
            报告["anomalies"][0]["anomalyKind"],
            "upstream_missing_tool_output"
        );
        assert_eq!(报告["anomalies"][0]["callId"], "call_secret_1");
        assert_eq!(报告["anomalies"][0]["observedStage"], "started");
        assert!(!报告.to_string().contains("secret-token-xyz"));
    }

    #[test]
    fn 多会话协调器隔离跨线程串用且保留独立健康会话() {
        let mut 协调 = 多会话配对协调器::新建();
        协调.记录通知(&工具启动通知(
            "thread-a",
            "turn1",
            "call_shared",
            "commandExecution",
        ));
        协调.记录通知(&工具启动通知(
            "thread-b",
            "turn1",
            "call_b_ok",
            "webSearch",
        ));
        协调.记录通知(&工具完成通知(
            "thread-a",
            "turn1",
            "call_shared",
            "completed",
        ));
        // thread-c 异常收到曾属于 thread-a 的 call_id
        协调.记录通知(&工具完成通知(
            "thread-c",
            "turn9",
            "call_shared",
            "completed",
        ));
        assert!(!协调.是否已隔离("thread-a"));
        assert!(!协调.是否已隔离("thread-b"));
        assert!(协调.是否已隔离("thread-c"));
        assert_eq!(
            协调.会话("thread-c").unwrap().脱敏诊断报告()["anomalies"][0]["anomalyKind"],
            "cross_session_mismatch"
        );
    }

    #[test]
    fn 压缩与传输中断及服务端请求关联按在途状态精确隔离() {
        let mut 协调 = 多会话配对协调器::新建();
        协调.记录通知(&工具启动通知(
            "active",
            "turn1",
            "call_in_flight",
            "mcpToolCall",
        ));
        协调.记录服务端请求(&json!({
            "id": 77,
            "method": "item/commandExecution/requestApproval",
            "params": { "threadId": "active", "turnId": "turn1", "callId": "call_in_flight" }
        }));
        协调.记录通知(&工具启动通知(
            "idle",
            "turn1",
            "call_done",
            "commandExecution",
        ));
        协调.记录通知(&工具完成通知(
            "idle",
            "turn1",
            "call_done",
            "completed",
        ));
        协调.记录通知(&json!({
            "method": "thread/compacted",
            "params": { "threadId": "active" }
        }));
        assert!(协调.是否已隔离("active"));
        assert!(!协调.是否已隔离("idle"));
        协调.记录传输中断();
        assert!(!协调.是否已隔离("idle"));
        assert!(协调.完成服务端请求("active", &json!(77)));
        assert!(!协调.完成服务端请求("active", &json!(77)));
    }

    #[test]
    fn 状态超过上限时保守隔离不无限增长() {
        let mut 追踪 = 工具配对追踪器::新建("t-cap".into());
        for 序号 in 0..=在途调用上限 {
            追踪.记录通知(&工具启动通知(
                "t-cap",
                "turn1",
                &format!("call_{序号}"),
                "commandExecution",
            ));
        }
        assert!(追踪.是否已隔离());
        assert_eq!(追踪.在途调用数(), 在途调用上限);
        assert_eq!(
            追踪.脱敏诊断报告()["anomalies"][0]["anomalyKind"],
            "capacity_limit_isolated"
        );
    }

    #[test]
    fn 脱敏报告省略未登记上游错误文本标记且区分数字与字符串请求标识() {
        let mut 追踪 = 工具配对追踪器::新建("t-sec".into());
        追踪.记录通知(&json!({
            "method": "error",
            "params": {
                "threadId": "t-sec",
                "turnId": "turn-sec",
                "error": { "message": "No tool output found for tool call secret_unregistered_token." }
            }
        }));
        assert!(追踪.是否已隔离());
        let 报告 = 追踪.脱敏诊断报告();
        assert_eq!(
            报告["anomalies"][0]["anomalyKind"],
            "upstream_missing_tool_output"
        );
        assert!(报告["anomalies"][0]["callId"].is_null());
        assert!(!报告.to_string().contains("secret_unregistered_token"));

        let mut 协调 = 多会话配对协调器::新建();
        协调.记录服务端请求(&json!({
            "id": 1,
            "method": "item/commandExecution/requestApproval",
            "params": { "threadId": "t-id", "turnId": "turn1", "callId": "c1" }
        }));
        协调.记录服务端请求(&json!({
            "id": "1",
            "method": "item/commandExecution/requestApproval",
            "params": { "threadId": "t-id", "turnId": "turn1", "callId": "c2" }
        }));
        assert!(协调.完成服务端请求("t-id", &json!(1)));
        assert!(!协调.完成服务端请求("t-id", &json!(1)));
        assert!(协调.完成服务端请求("t-id", &json!("1")));
    }

    #[test]
    fn 全局归属表满时保留在途调用并仅回收闲置会话与忽略无关事件() {
        let mut 协调 = 多会话配对协调器::新建();
        协调.记录通知(&json!({
            "method": "item/agentMessage/delta",
            "params": { "threadId": "ignored-thread", "turnId": "t0" }
        }));
        assert!(协调.会话("ignored-thread").is_none());

        for 序号 in 0..=会话追踪上限 {
            let 会话 = format!("idle-{序号}");
            协调.记录通知(&工具启动通知(
                &会话,
                "turn1",
                &format!("idle_c_{序号}"),
                "commandExecution",
            ));
            协调.记录通知(&工具完成通知(
                &会话,
                "turn1",
                &format!("idle_c_{序号}"),
                "completed",
            ));
        }
        assert!(协调.追踪器.len() <= 会话追踪上限);

        let mut 满载 = 多会话配对协调器::新建();
        for 序号 in 0..全局归属上限 {
            let 会话 = format!("owner-{}", 序号 % 8);
            满载.记录通知(&工具启动通知(
                &会话,
                "turn1",
                &format!("live_call_{序号}"),
                "mcpToolCall",
            ));
        }
        满载.记录通知(&工具启动通知(
            "owner-overflow",
            "turn1",
            "new_call",
            "mcpToolCall",
        ));
        assert!(满载.是否已隔离("owner-overflow"));
        assert_eq!(
            满载.脱敏诊断报告("owner-overflow").unwrap()["anomalies"][0]["anomalyKind"],
            "capacity_limit_isolated"
        );
        // 原先的在途调用归属未被淘汰，另一会话复用仍会触发跨会话串用隔离。
        满载.记录通知(&工具启动通知(
            "other",
            "turn1",
            "live_call_0",
            "mcpToolCall",
        ));
        assert!(满载.是否已隔离("other"));

        // 结束一条在途调用后，通过可回收归属队列可在 O(1) 腾出全局归属名额。
        满载.记录通知(&工具完成通知(
            "owner-0",
            "turn1",
            "live_call_0",
            "completed",
        ));
        满载.记录通知(&工具启动通知(
            "owner-new",
            "turn1",
            "reclaimed_slot_call",
            "mcpToolCall",
        ));
        assert!(!满载.是否已隔离("owner-new"));

        // 会话追踪表被在途会话占满时，不淘汰原有在途会话，新会话进入持久隔离且须核对才解除。
        let mut 会话满 = 多会话配对协调器::新建();
        for 序号 in 0..会话追踪上限 {
            let 会话 = format!("busy-{序号}");
            会话满.记录通知(&工具启动通知(
                &会话,
                "turn1",
                &format!("busy_c_{序号}"),
                "mcpToolCall",
            ));
        }
        会话满.记录通知(&工具启动通知(
            "overflow-session",
            "turn1",
            "ov_c",
            "mcpToolCall",
        ));
        assert!(会话满.是否已隔离("overflow-session"));
        assert!(会话满.会话("busy-0").is_some());
        会话满.记录通知(&json!({
            "method": "turn/completed",
            "params": { "threadId": "busy-0", "turn": { "id": "turn1", "status": "completed" } }
        }));
        assert!(会话满.是否已隔离("busy-0"));
        assert!(会话满.是否已隔离("overflow-session"));
        会话满.确认核对解除隔离("overflow-session");
        assert!(!会话满.是否已隔离("overflow-session"));

        // 孤立完成直接进入终态与拒收通知不会残留不可回收的全局归属名额；持久隔离目录保持有界缓存并合并在途诊断。
        let 临时根 = std::env::temp_dir().join(format!("twinny-iso-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&临时根);
        let mut 持久化协调 = 多会话配对协调器::新建带持久化目录(临时根.clone());
        持久化协调.记录通知(&工具完成通知(
            "orphan-thread",
            "t1",
            "orphan_direct",
            "completed",
        ));
        assert!(持久化协调.全局调用归属.contains_key("orphan_direct"));
        assert!(持久化协调.可回收归属.contains(&"orphan_direct".to_owned()));
        for 序号 in 0..会话追踪上限 {
            let 会话 = format!("busy-p-{序号}");
            持久化协调.记录通知(&工具启动通知(
                &会话,
                "t1",
                &format!("bp_{序号}"),
                "mcpToolCall",
            ));
        }
        for 序号 in 0..(会话追踪上限 + 10) {
            let 会话 = format!("ov-p-{序号}");
            持久化协调.记录通知(&工具启动通知(
                &会话,
                "t1",
                &format!("ovp_{序号}"),
                "mcpToolCall",
            ));
            assert!(!持久化协调.全局调用归属.contains_key(&format!("ovp_{序号}")));
        }
        assert!(持久化协调.持久隔离缓存.len() <= 会话追踪上限);
        assert!(持久化协调.是否已隔离("ov-p-0"));
        持久化协调.记录通知(&工具完成通知("busy-p-0", "t1", "bp_0", "completed"));
        assert!(!持久化协调.是否已隔离("busy-p-0"));
        持久化协调.记录通知(&工具启动通知(
            "ov-p-0",
            "t1",
            "ov_followup",
            "mcpToolCall",
        ));
        let 合并报告 = 持久化协调.脱敏诊断报告("ov-p-0").unwrap();
        assert_eq!(合并报告["isolated"], true);
        assert_eq!(合并报告["inFlightCount"], 1);
        assert_eq!(合并报告["inFlightCallIds"][0], "ov_followup");
        持久化协调.确认核对解除隔离("ov-p-0");
        assert!(!持久化协调.是否已隔离("ov-p-0"));
        let _ = fs::remove_dir_all(&临时根);

        // 反复隔离与解除后，持久隔离顺序不无界累积；单个标记写盘失败时优先留存缓存而不误触发全局隔离。
        let 阻断路径 = std::env::temp_dir().join(format!("twinny-iso-file-{}", std::process::id()));
        fs::write(&阻断路径, b"not-a-dir").unwrap();
        let mut 写盘失败协调 = 多会话配对协调器::新建带持久化目录(阻断路径.clone());
        for 序号 in 0..会话追踪上限 {
            let 会话 = format!("busy-w-{序号}");
            写盘失败协调.记录通知(&工具启动通知(
                &会话,
                "t1",
                &format!("bw_{序号}"),
                "mcpToolCall",
            ));
        }
        for _ in 0..5 {
            写盘失败协调.记录通知(&工具启动通知(
                "repeat-thread",
                "t1",
                "rep_c",
                "mcpToolCall",
            ));
            assert!(写盘失败协调.内存是否已隔离("repeat-thread"));
            assert!(!写盘失败协调.内存是否已隔离("busy-w-0"));
            写盘失败协调.确认核对解除隔离("repeat-thread");
            assert_eq!(写盘失败协调.持久隔离顺序.len(), 0);
        }
        let _ = fs::remove_file(&阻断路径);

        // 旧标记曾落盘并被逐出缓存，之后若目录短暂不可用导致重写失败、目录恢复后再解除隔离，仍必须删掉旧磁盘标记。
        let 恢复根 =
            std::env::temp_dir().join(format!("twinny-iso-recover-{}", std::process::id()));
        let 恢复备份 = std::env::temp_dir().join(format!("twinny-iso-bak-{}", std::process::id()));
        let _ = fs::remove_dir_all(&恢复根);
        let _ = fs::remove_dir_all(&恢复备份);
        let mut 恢复协调 = 多会话配对协调器::新建带持久化目录(恢复根.clone());
        for 序号 in 0..会话追踪上限 {
            let 会话 = format!("busy-r-{序号}");
            恢复协调.记录通知(&工具启动通知(
                &会话,
                "t1",
                &format!("br_{序号}"),
                "mcpToolCall",
            ));
        }
        恢复协调.记录通知(&工具启动通知(
            "stale-disk",
            "t1",
            "sd_0",
            "mcpToolCall",
        ));
        for 序号 in 0..会话追踪上限 {
            恢复协调.记录通知(&工具启动通知(
                &format!("evict-{序号}"),
                "t1",
                &format!("ev_{序号}"),
                "mcpToolCall",
            ));
        }
        assert!(!恢复协调.持久隔离缓存.contains("stale-disk"));
        assert!(恢复协调.是否已隔离("stale-disk"));
        let 实际隔离目录 = 恢复协调.隔离持久化目录.as_ref().unwrap().clone();
        fs::rename(&实际隔离目录, &恢复备份).unwrap();
        fs::write(&实际隔离目录, b"temp-blocked").unwrap();
        恢复协调.记录通知(&工具启动通知(
            "stale-disk",
            "t1",
            "sd_1",
            "mcpToolCall",
        ));
        assert!(恢复协调.持久隔离缓存.contains("stale-disk"));
        assert!(!恢复协调.持久隔离顺序.iter().any(|x| x == "stale-disk"));
        fs::remove_file(&实际隔离目录).unwrap();
        fs::rename(&恢复备份, &实际隔离目录).unwrap();
        恢复协调.确认核对解除隔离("stale-disk");
        assert!(!恢复协调.是否已隔离("stale-disk"));
        let _ = fs::remove_dir_all(&恢复根);
    }

    #[test]
    fn 常见配对异常在重启后仍保持会话隔离() {
        let 根目录 = std::env::temp_dir().join(format!(
            "twinny-配对隔离重启-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&根目录).unwrap();
        let mut 协调 = 多会话配对协调器::新建带持久化目录(根目录.clone());
        协调.记录通知(&工具完成通知("孤立", "轮次", "调用", "completed"));
        协调.记录通知(&工具启动通知(
            "中断",
            "轮次",
            "调用2",
            "commandExecution",
        ));
        协调.记录传输中断();
        assert!(协调.内存是否已隔离("孤立"));
        assert!(协调.内存是否已隔离("中断"));
        drop(协调);
        let 重启 = 多会话配对协调器::新建带持久化目录(根目录.clone());
        assert!(重启.是否已隔离("孤立"));
        assert!(重启.是否已隔离("中断"));
        assert!(!重启.是否已隔离("健康"));
        fs::remove_dir_all(根目录).unwrap();
    }

    #[test]
    fn 全局保守隔离后仍提交新会话的持久标记() {
        let mut 协调 = 多会话配对协调器::新建后台持久化();
        for 序号 in 0..会话追踪上限 {
            协调.保留单会话缓存隔离(&format!("未落盘-{序号}"));
        }
        协调.保留单会话缓存隔离("溢出");
        assert!(协调.全局保守隔离);
        协调.记录通知(&工具完成通知("新增", "轮次", "调用", "completed"));
        assert!(协调.取出待写入隔离().contains(&"新增".to_owned()));
    }

    #[test]
    fn 首次隔离写盘失败时保留受影响会话内存隔离() {
        let 根目录 = std::env::temp_dir().join(format!(
            "twinny-隔离写盘失败-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(&根目录, "阻断目录创建").unwrap();
        let mut 协调 = 多会话配对协调器::新建带持久化目录(根目录.clone());
        协调.记录通知(&工具完成通知("受影响", "轮次", "调用", "completed"));
        assert!(协调.内存是否已隔离("受影响"));
        assert!(!协调.内存是否已隔离("健康"));
        assert!(协调.持久隔离缓存.contains("受影响"));
        assert!(!协调.持久隔离顺序.iter().any(|标识| 标识 == "受影响"));
        fs::remove_file(根目录).unwrap();
    }

    #[test]
    fn 解除隔离删除标记失败时仅保留单会话隔离不触发全局降级() {
        let 唯一后缀 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let 根目录 = std::env::temp_dir().join(format!(
            "twinny-unquarantine-fail-{}-{}",
            std::process::id(),
            唯一后缀
        ));
        let _ = fs::remove_dir_all(&根目录);
        fs::create_dir_all(&根目录).expect("create root dir");

        let 隔离目录 = 根目录.join("twinny-tool-call-isolated-v1");
        let 阻塞路径 = 隔离标记路径(&隔离目录, "delete-fail");
        fs::create_dir_all(&阻塞路径).expect("create blocking dir");
        fs::write(阻塞路径.join("nested"), b"locked").expect("write child file");

        let mut 协调 = 多会话配对协调器::新建带持久化目录(根目录.clone());
        assert!(协调.是否已隔离("delete-fail"));

        协调.确认核对解除隔离("delete-fail");
        assert!(协调.内存是否已隔离("delete-fail"));
        assert!(协调.是否已隔离("delete-fail"));
        assert!(!协调.内存是否已隔离("healthy-other"));
        assert!(!协调.是否已隔离("healthy-other"));

        fs::remove_dir_all(&阻塞路径).expect("remove blocking dir");
        协调.确认核对解除隔离("delete-fail");
        assert!(!协调.内存是否已隔离("delete-fail"));
        assert!(!协调.是否已隔离("delete-fail"));

        let _ = fs::remove_dir_all(&根目录);
    }
}
