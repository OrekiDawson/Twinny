//! 从官方引擎通知提取脱敏状态，供各入口展示。

use serde_json::{Value, json};

/// 引擎是否仍会重试由现有通知分流决定。错误原因不授权重放轮次或工具。
pub fn 上游重试状态(参数: &Value, 引擎将重试: bool) -> Value {
    let 类别 = 参数
        .pointer("/error/codexErrorInfo")
        .unwrap_or(&Value::Null);
    let 带状态类别 = 类别
        .as_object()
        .filter(|对象| 对象.len() == 1)
        .and_then(|对象| 对象.iter().next())
        .filter(|(名称, 内容)| {
            内容.is_object()
                && matches!(
                    名称.as_str(),
                    "httpConnectionFailed"
                        | "responseStreamConnectionFailed"
                        | "responseStreamDisconnected"
                        | "responseTooManyFailedAttempts"
                )
        });
    let 名称 = 类别
        .as_str()
        .or_else(|| 带状态类别.map(|(名称, _)| 名称.as_str()));
    let 状态码 = 带状态类别
        .and_then(|(_, 内容)| 内容.get("httpStatusCode"))
        .and_then(Value::as_u64)
        .filter(|值| (100..=599).contains(值));
    let 耗尽 = 名称 == Some("responseTooManyFailedAttempts");
    let 原因 = match (名称, 状态码) {
        (
            Some(
                "usageLimitExceeded"
                | "apiKeySpendLimitExceeded"
                | "projectSpendLimitExceeded"
                | "organizationSpendLimitExceeded",
            ),
            _,
        ) => "quotaExhausted",
        (Some("unauthorized"), _) | (_, Some(401 | 403)) => "authenticationOrAccessDenied",
        (_, Some(402)) => "quotaExhausted",
        (Some("modelNotFound"), _) | (_, Some(404)) => "modelUnavailable",
        (
            Some(
                "cyberPolicy"
                | "bioPolicy"
                | "misalignmentPolicyViolation"
                | "policyCapacityUnavailable"
                | "inferenceHookDenied"
                | "tooManyDenials",
            ),
            _,
        ) => "policyDenied",
        (Some("rateLimitExceeded"), _) | (_, Some(429)) => "rateLimited",
        (Some("serverOverloaded" | "flexUnavailable" | "internalServerError"), _)
        | (_, Some(500 | 502..=504)) => "temporarilyUnavailable",
        (Some("httpConnectionFailed" | "responseStreamConnectionFailed"), None) => {
            "connectionFailed"
        }
        (Some("responseStreamDisconnected"), None) => "streamDisconnected",
        (Some("contextWindowExceeded" | "sessionBudgetExceeded"), _) => "sessionLimit",
        (_, _) => "unknown",
    };

    json!({
        "reason": 原因,
        "httpStatusCode": 状态码,
        "engineWillRetry": 引擎将重试,
        "responseRetryLimitReached": 耗尽,
    })
}

/// Use only persisted acknowledgements to infer whether the chat can continue.
/// A new successful response does not change the earlier turn's outcome.
pub fn 已完成模型响应(轮次: &Value) -> bool {
    轮次["status"] == "completed"
        && 有完成时间(轮次)
        && 轮次["items"].as_array().is_some_and(|条目| {
            条目.iter().any(|项| {
                项["type"] == "agentMessage"
                    && 项["text"]
                        .as_str()
                        .is_some_and(|内容| !内容.trim().is_empty())
            })
        })
}

pub fn 会话供应商故障(轮次: &Value, 会话已继续: bool) -> Value {
    let mut 故障 = 上游重试状态(轮次, false);
    let 已执行工具 = 轮次["items"].as_array().is_some_and(|条目| {
        条目.iter().any(|项| {
            matches!(
                项["type"].as_str(),
                Some(
                    "commandExecution"
                        | "fileChange"
                        | "mcpToolCall"
                        | "dynamicToolCall"
                        | "collabAgentToolCall"
                )
            )
        })
    });
    let 单一输入 = 轮次["items"]
        .as_array()
        .is_some_and(|条目| 条目.len() == 1 && 条目[0]["type"] == "userMessage");
    let 可恢复原因 = matches!(
        故障["reason"].as_str(),
        Some("rateLimited" | "temporarilyUnavailable" | "connectionFailed" | "streamDisconnected")
    );
    let 可保留草稿 = 单一输入
        && 轮次["status"] == "failed"
        && 有完成时间(轮次)
        && (可恢复原因
            || matches!(故障["httpStatusCode"].as_u64(), Some(401..=404))
            || 故障["reason"] == "modelUnavailable");
    故障["impact"] = json!(if 已执行工具 {
        "toolsMayHaveRun"
    } else {
        "unfinished"
    });
    故障["canRetryDraft"] = json!(可保留草稿 && 可恢复原因 && !会话已继续);
    故障["preserveDraft"] = json!(可保留草稿);
    故障["recovered"] = json!(会话已继续 && 可恢复原因);
    故障
}

fn 有完成时间(轮次: &Value) -> bool {
    轮次["completedAt"].as_i64().is_some_and(|时间| 时间 > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 故障恢复保留原始影响且禁止重放工具() {
        let mut 失败 = json!({"status":"failed","completedAt":15,
            "items":[{"type":"userMessage"}], "error":{"codexErrorInfo":{"responseTooManyFailedAttempts":{"httpStatusCode":503}}}});
        let 未派发工具 = 会话供应商故障(&失败, false);
        assert_eq!(未派发工具["canRetryDraft"], true);
        assert_eq!(未派发工具["recovered"], false);
        失败["items"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"commandExecution","status":"completed"}));
        let 已恢复 = 会话供应商故障(&失败, true);
        assert_eq!(已恢复["impact"], "toolsMayHaveRun");
        assert_eq!(已恢复["canRetryDraft"], false);
        assert_eq!(已恢复["recovered"], true);
        assert_eq!(已恢复["httpStatusCode"], 503);
        let mut 运行中 =
            json!({"status":"completed","items":[{"type":"agentMessage","text":"响应"}]});
        assert!(!已完成模型响应(&运行中));
        运行中["completedAt"] = json!(42);
        assert!(已完成模型响应(&运行中));
    }

    #[test]
    fn 重试原因只从官方错误字段提取() {
        for (类别, 原因, 状态码, 耗尽) in [
            (json!("rateLimitExceeded"), "rateLimited", None, false),
            (json!("usageLimitExceeded"), "quotaExhausted", None, false),
            (json!("inferenceHookDenied"), "policyDenied", None, false),
            (
                json!({"responseStreamConnectionFailed":{"httpStatusCode":403}}),
                "authenticationOrAccessDenied",
                Some(403),
                false,
            ),
            (
                json!({"responseStreamDisconnected":{"httpStatusCode":503}}),
                "temporarilyUnavailable",
                Some(503),
                false,
            ),
            (
                json!({"responseStreamDisconnected":{"httpStatusCode":null}}),
                "streamDisconnected",
                None,
                false,
            ),
            (
                json!({"responseTooManyFailedAttempts":{"httpStatusCode":429}}),
                "rateLimited",
                Some(429),
                true,
            ),
            (
                json!({"unsupported":{"httpStatusCode":503}}),
                "unknown",
                None,
                false,
            ),
            (Value::Null, "unknown", None, false),
        ] {
            let 参数 =
                json!({"error":{"codexErrorInfo":类别,"message":"private body"},"willRetry":true});
            let 状态 = 上游重试状态(&参数, false);
            assert_eq!(
                状态,
                json!({
                    "reason":原因,
                    "httpStatusCode":状态码,
                    "engineWillRetry":false,
                    "responseRetryLimitReached":耗尽,
                })
            );
        }
    }
}
