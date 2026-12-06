//! 短轮次的被动证据归集；不发起探测、重试或续跑。

use serde_json::{Value, json};
use std::{collections::VecDeque, io};

const 证据上限: usize = 10;
const 名称字节上限: usize = 96;

/// 限制配置标识符，避免把 URL、路径、错误正文或任意控制字符带入报告。
fn 标识(值: &str) -> Option<String> {
    if 值.is_empty()
        || 值.len() > 名称字节上限
        || !值
            .bytes()
            .all(|字节| 字节.is_ascii_alphanumeric() || b"-_.".contains(&字节))
    {
        return None;
    }
    Some(值.to_owned())
}

/// 调用方只能在实际发生对应传输结果时记录；不推断整体网络健康。
#[derive(Clone, Copy, Debug)]
pub enum 网络证据 {
    收到上游响应,
    响应流中断,
    传输失败(io::ErrorKind),
    请求超时,
}

/// 必须由实际派发、事件或进程生命周期提供，不根据短轮次猜测原因。
#[derive(Clone, Copy, Debug)]
pub enum Harness证据 {
    已派发,
    轮次开始,
    轮次完成,
    轮次中断,
    轮次失败,
    上游进程退出,
    输出限制,
    上下文限制,
}

#[derive(Default)]
pub struct 短轮次诊断 {
    请求模型: Option<String>,
    请求供应商: Option<String>,
    确认模型: Option<String>,
    确认供应商: Option<String>,
    最近: VecDeque<Value>,
    已丢弃: u64,
    轮次: Vec<Value>,
    当前轮次: Option<String>,
    已结束轮次: VecDeque<String>,
}

impl 短轮次诊断 {
    /// 输入应来自实际派发的配置；无效名称不进入报告。
    pub fn 记录请求配置(&mut self, 模型: &str, 供应商: &str) {
        self.请求模型 = 标识(模型);
        self.请求供应商 = 标识(供应商);
        self.确认模型 = None;
        self.确认供应商 = None;
        self.最近.clear();
        self.已丢弃 = 0;
        self.轮次.clear();
        self.当前轮次 = None;
        self.已结束轮次.clear();
    }

    /// 仅接受已关联到目标线程的成功 thread/resume 结果，不记录原始响应。
    pub fn 记录恢复响应(&mut self, 线程: &str, 结果: &Value) -> bool {
        if 线程.is_empty() || 结果.pointer("/thread/id").and_then(Value::as_str) != Some(线程)
        {
            return false;
        }
        let 模型 = 结果.get("model").and_then(Value::as_str).and_then(标识);
        let 供应商 = 结果
            .get("modelProvider")
            .and_then(Value::as_str)
            .and_then(标识);
        self.确认模型 = 模型;
        self.确认供应商 = 供应商;
        self.追加(json!({"source":"thread/resume","kind":"response"}));
        true
    }

    pub fn 记录网络(&mut self, 证据: 网络证据) {
        let 类别 = match 证据 {
            网络证据::收到上游响应 => "response_received",
            网络证据::响应流中断 => "response_stream_disconnected",
            网络证据::请求超时 => "request_timeout",
            网络证据::传输失败(错误) => match 错误 {
                io::ErrorKind::ConnectionRefused => "connection_refused",
                io::ErrorKind::ConnectionReset => "connection_reset",
                io::ErrorKind::ConnectionAborted => "connection_aborted",
                io::ErrorKind::NotConnected => "not_connected",
                io::ErrorKind::TimedOut => "transport_timeout",
                io::ErrorKind::UnexpectedEof => "unexpected_eof",
                _ => "transport_error",
            },
        };
        self.追加(json!({"source":"transport","kind":类别}));
    }

    pub fn 记录_harness(&mut self, 证据: Harness证据) {
        let 类别 = match 证据 {
            Harness证据::已派发 => "turn_dispatched",
            Harness证据::轮次开始 => "turn_started",
            Harness证据::轮次完成 => "turn_completed",
            Harness证据::轮次中断 => "turn_interrupted",
            Harness证据::轮次失败 => "turn_failed",
            Harness证据::上游进程退出 => "process_exited",
            Harness证据::输出限制 => "output_limit",
            Harness证据::上下文限制 => "context_limit",
        };
        self.追加(json!({"source":"harness","kind":类别}));
    }

    /// 仅记录已由控制器关联到当前 Goal 的轮次。
    pub fn 开始轮次(&mut self, 轮次: &str) {
        if 轮次.is_empty()
            || 轮次.len() > 1024
            || self.当前轮次.as_deref() == Some(轮次)
            || self.已结束轮次.iter().any(|编号| 编号 == 轮次)
        {
            return;
        }
        if let Some(旧轮次) = self.当前轮次.take() {
            self.记住结束轮次(旧轮次);
        }
        self.当前轮次 = Some(轮次.to_owned());
        self.记录_harness(Harness证据::轮次开始);
    }

    /// 只结算已确认开始的同一轮次，不将迟到或重复通知归因于当前运行。
    pub fn 结束轮次(&mut self, 轮次: &str, 状态: &str) {
        if self.当前轮次.as_deref() != Some(轮次) {
            return;
        }
        let 证据 = match 状态 {
            "completed" => Harness证据::轮次完成,
            "interrupted" => Harness证据::轮次中断,
            "failed" => Harness证据::轮次失败,
            _ => return,
        };
        self.当前轮次 = None;
        self.记住结束轮次(轮次.to_owned());
        self.记录_harness(证据);
    }

    fn 记住结束轮次(&mut self, 轮次: String) {
        if self.已结束轮次.len() == 证据上限 {
            self.已结束轮次.pop_front();
        }
        self.已结束轮次.push_back(轮次);
    }

    /// 只归集官方结构化错误类别，不读取错误正文或推断网络健康。
    pub fn 记录上游可重试错误(&mut self, 参数: &Value) {
        let 类别 = 参数.pointer("/error/codexErrorInfo");
        if 类别.and_then(Value::as_str) == Some("responseStreamDisconnected")
            || 类别
                .and_then(Value::as_object)
                .is_some_and(|值| 值.contains_key("responseStreamDisconnected"))
        {
            self.记录网络(网络证据::响应流中断);
        }
    }

    /// 从已关联的轮次监测快照提取最近十轮，不输出未识别的状态原文。
    pub fn 记录轮次(&mut self, 轮次: &[super::goal_short_turn::轮次证据]) {
        self.轮次 = 轮次.iter().skip(轮次.len().saturating_sub(证据上限)).map(|项| {
            let 状态 = match 项.状态.as_str() {
                "completed" => "completed",
                "interrupted" => "interrupted",
                "failed" => "failed",
                _ => "unknown",
            };
            json!({"durationMs": u64::try_from(项.时长.as_millis()).unwrap_or(u64::MAX), "status": 状态})
        }).collect();
    }

    fn 追加(&mut self, 项: Value) {
        if self.最近.len() == 证据上限 {
            self.最近.pop_front();
            self.已丢弃 = self.已丢弃.saturating_add(1);
        }
        self.最近.push_back(项);
    }

    /// 快照立即返回，不等待网络或进程；null 表示没有可用证据。
    pub fn 报告(&self) -> Value {
        json!({
            "requestedModel": self.请求模型,
            "requestedProvider": self.请求供应商,
            "confirmedModel": self.确认模型,
            "confirmedProvider": self.确认供应商,
            "evidence": self.最近,
            "omittedEvidence": self.已丢弃,
            "turns": self.轮次,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harness只记录已关联轮次的实际终态() {
        let mut 诊断 = 短轮次诊断::default();
        诊断.开始轮次("turn-a");
        诊断.开始轮次("turn-a");
        诊断.结束轮次("old", "completed");
        诊断.结束轮次("turn-a", "unexpected");
        诊断.结束轮次("turn-a", "interrupted");
        诊断.结束轮次("turn-a", "completed");
        诊断.开始轮次("turn-b");
        诊断.结束轮次("turn-b", "failed");
        assert_eq!(
            诊断.报告()["evidence"],
            json!([
                {"source":"harness","kind":"turn_started"},
                {"source":"harness","kind":"turn_interrupted"},
                {"source":"harness","kind":"turn_started"},
                {"source":"harness","kind":"turn_failed"}
            ])
        );
        assert!(!诊断.报告().to_string().contains("turn-a"));
    }

    #[test]
    fn 迟到的已结束轮次不能覆盖当前轮次或重复产生证据() {
        let mut 诊断 = 短轮次诊断::default();
        诊断.开始轮次("old");
        诊断.结束轮次("old", "completed");
        诊断.开始轮次("current");
        诊断.开始轮次("old");
        诊断.结束轮次("old", "failed");
        诊断.结束轮次("current", "completed");
        assert_eq!(
            诊断.报告()["evidence"],
            json!([
                {"source":"harness","kind":"turn_started"},
                {"source":"harness","kind":"turn_completed"},
                {"source":"harness","kind":"turn_started"},
                {"source":"harness","kind":"turn_completed"}
            ])
        );
    }

    #[test]
    fn 被后续轮次替换的开始事件不能再次覆盖当前轮次() {
        let mut 诊断 = 短轮次诊断::default();
        诊断.开始轮次("old");
        诊断.开始轮次("current");
        诊断.开始轮次("old");
        诊断.结束轮次("current", "completed");
        assert_eq!(
            诊断.报告()["evidence"],
            json!([
                {"source":"harness","kind":"turn_started"},
                {"source":"harness","kind":"turn_started"},
                {"source":"harness","kind":"turn_completed"}
            ])
        );
    }

    #[test]
    fn 无证据时不声称健康或已确认() {
        let 报告 = 短轮次诊断::default().报告();
        assert!(报告["requestedModel"].is_null());
        assert!(报告["confirmedProvider"].is_null());
        assert_eq!(报告["evidence"], json!([]));
        assert!(报告.get("health").is_none());
    }

    #[test]
    fn 区分请求与关联线程的上游确认() {
        let mut 诊断 = 短轮次诊断::default();
        诊断.记录请求配置("requested-model", "provider-a");
        assert!(!诊断.记录恢复响应("t", &json!({"thread":{"id":"other"},"model":"wrong"})));
        assert!(诊断.报告()["confirmedModel"].is_null());
        assert!(诊断.记录恢复响应("t", &json!({"thread":{"id":"t"},"model":"actual-model","modelProvider":"provider-b","secret":"do-not-record"})));
        let 报告 = 诊断.报告();
        assert_eq!(报告["requestedModel"], "requested-model");
        assert_eq!(报告["confirmedModel"], "actual-model");
        assert_eq!(报告["confirmedProvider"], "provider-b");
        assert!(!报告.to_string().contains("do-not-record"));
        诊断.记录请求配置("new", "provider-c");
        assert!(诊断.报告()["confirmedModel"].is_null());
        assert_eq!(诊断.报告()["evidence"], json!([]));
    }

    #[test]
    fn 限制数量和内容且保留观测顺序() {
        let mut 诊断 = 短轮次诊断::default();
        诊断.记录请求配置(&"a".repeat(97), "https://user:secret@example.com");
        for _ in 0..11 {
            诊断.记录网络(网络证据::请求超时);
        }
        诊断.记录_harness(Harness证据::上下文限制);
        let 报告 = 诊断.报告();
        assert!(报告["requestedModel"].is_null());
        assert!(报告["requestedProvider"].is_null());
        assert_eq!(报告["omittedEvidence"], 2);
        assert_eq!(报告["evidence"].as_array().unwrap().len(), 10);
        assert_eq!(报告["evidence"][0]["kind"], "request_timeout");
        assert_eq!(报告["evidence"][9]["kind"], "context_limit");
        assert!(!报告.to_string().contains("secret"));
    }

    #[test]
    fn 传输与执行事实不互相推断() {
        let mut 诊断 = 短轮次诊断::default();
        诊断.记录网络(网络证据::传输失败(io::ErrorKind::ConnectionReset));
        诊断.记录_harness(Harness证据::轮次完成);
        let 报告 = 诊断.报告();
        assert_eq!(
            报告["evidence"][0],
            json!({"source":"transport","kind":"connection_reset"})
        );
        assert_eq!(
            报告["evidence"][1],
            json!({"source":"harness","kind":"turn_completed"})
        );
        assert!(报告["confirmedModel"].is_null());
    }

    #[test]
    fn 只记录明确的官方流中断类别且不保留错误正文() {
        let mut 诊断 = 短轮次诊断::default();
        诊断.记录上游可重试错误(&json!({"error":{"message":"secret","codexErrorInfo":{"responseStreamDisconnected":{"httpStatusCode":503}}}}));
        诊断.记录上游可重试错误(&json!({"error":{"message":"connection failed"}}));
        诊断.记录_harness(Harness证据::轮次开始);
        let 报告 = 诊断.报告();
        assert_eq!(
            报告["evidence"],
            json!([
                {"source":"transport","kind":"response_stream_disconnected"},
                {"source":"harness","kind":"turn_started"}
            ])
        );
        assert!(!报告.to_string().contains("secret"));
    }

    #[test]
    fn 轮次快照只保留最近十轮并屏蔽未知原文() {
        let mut 诊断 = 短轮次诊断::default();
        let 轮次: Vec<_> = (0..12)
            .map(|序号| super::super::goal_short_turn::轮次证据 {
                时长: std::time::Duration::from_millis(序号),
                状态: if 序号 == 11 {
                    "private text"
                } else {
                    "completed"
                }
                .to_owned(),
            })
            .collect();
        诊断.记录轮次(&轮次);
        let 报告 = 诊断.报告();
        assert_eq!(报告["turns"].as_array().unwrap().len(), 10);
        assert_eq!(报告["turns"][0]["durationMs"], 2);
        assert_eq!(报告["turns"][9]["status"], "unknown");
        assert!(!报告.to_string().contains("private text"));
    }
}
