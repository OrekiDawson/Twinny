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
        | (_, Some(500 | 502..=504)) => {
            "temporarilyUnavailable"
        }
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

#[cfg(test)]
mod tests {
    use super::*;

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
