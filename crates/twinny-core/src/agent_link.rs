//! Local discovery through an explicitly selected Codex configuration domain.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Serialize;
use serde_json::{Value, json};

use crate::{codex::app_server::AppServerProcess, personal_workspace::核验工作目录};

const 查询时限: Duration = Duration::from_secs(12);
const 页大小: usize = 20;

#[derive(Debug, thiserror::Error)]
pub enum 联络错误 {
    #[error("the local project or Codex profile is unavailable")]
    ScopeUnavailable,
    #[error("the official runtime has not confirmed the requested profile")]
    DomainMismatch,
    #[error("the local session is unavailable in the authorized project")]
    SessionUnavailable,
    #[error("the official runtime did not return usable metadata")]
    RuntimeUnavailable,
    #[error("the local runtime query timed out")]
    TimedOut,
    #[error("the local runtime could not be shut down safely")]
    CleanupUnconfirmed,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct 会话摘要 {
    id: String,
    provider: Option<String>,
    model: Option<String>,
    observation: 会话观测,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
enum 会话观测 {
    Stored,
    Idle,
    Active,
    Faulted,
    Unknown,
}

pub enum 本机查询<'a> {
    Device,
    Sessions {
        cursor: Option<&'a str>,
        archived: bool,
    },
    Session {
        id: &'a str,
    },
    Goal {
        id: &'a str,
    },
}

pub struct 项目范围 {
    工作目录: PathBuf,
    配置域: PathBuf,
}

impl 项目范围 {
    pub fn 打开(项目: &Path, 配置域: &Path) -> Result<Self, 联络错误> {
        Ok(Self {
            工作目录: 核验工作目录(项目).map_err(|_| 联络错误::ScopeUnavailable)?,
            配置域: 核验工作目录(配置域).map_err(|_| 联络错误::ScopeUnavailable)?,
        })
    }

    pub async fn 查询(
        &self, 程序: &Path, 查询: 本机查询<'_>
    ) -> Result<Value, 联络错误> {
        let mut 引擎 = AppServerProcess::spawn(程序, &self.工作目录, Some(&self.配置域))
            .await
            .map_err(|_| 联络错误::RuntimeUnavailable)?;
        let 结果 = tokio::time::timeout(查询时限, self.从引擎查询(&mut 引擎, 查询)).await;
        引擎
            .terminate_and_wait()
            .await
            .map_err(|_| 联络错误::CleanupUnconfirmed)?;
        结果.map_err(|_| 联络错误::TimedOut)?
    }

    async fn 从引擎查询(
        &self,
        引擎: &mut AppServerProcess,
        查询: 本机查询<'_>,
    ) -> Result<Value, 联络错误> {
        let 初始化 = 引擎.initialize(1, json!({"clientInfo":{"name":"twinny-agent-link","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}}))
            .await.map_err(|_| 联络错误::RuntimeUnavailable)?;
        let 域 = 初始化
            .pointer("/result/codexHome")
            .ok_or(联络错误::DomainMismatch)?;
        if !匹配目录(域, &self.配置域).await {
            return Err(联络错误::DomainMismatch);
        }

        match 查询 {
            本机查询::Device => Ok(json!({
                "transport": "local",
                "os": std::env::consts::OS,
                "architecture": std::env::consts::ARCH,
                "runtime": "codex",
                "profileVerified": true,
                "protocolVersion": 1,
                "authority": "isolatedRead",
                "capabilities": {
                    "queries": ["device", "sessions", "session", "goal"],
                    "sessionCreate": false,
                    "queue": false,
                    "steer": false,
                    "subscribe": false,
                    "wait": false
                }
            })),
            本机查询::Sessions { cursor, archived } => {
                if cursor.is_some_and(|游标| 游标.is_empty() || 游标.len() > 4096) {
                    return Err(联络错误::RuntimeUnavailable);
                }
                let 响应 = 请求(引擎, 2, "thread/list", json!({"cwd":self.工作目录,"limit":页大小,"cursor":cursor,"archived":archived,
                    "modelProviders":[],"sourceKinds":["cli","vscode","exec","appServer","subAgent","unknown"]})).await?;
                let 列表 = 响应
                    .get("data")
                    .and_then(Value::as_array)
                    .filter(|项| 项.len() <= 页大小)
                    .ok_or(联络错误::RuntimeUnavailable)?;
                let mut 会话 = Vec::with_capacity(列表.len());
                for 元数据 in 列表 {
                    if 匹配目录(&元数据["cwd"], &self.工作目录).await {
                        会话.push(解析会话(元数据).ok_or(联络错误::RuntimeUnavailable)?);
                    }
                }
                let 游标 = match 响应.get("nextCursor") {
                    None | Some(Value::Null) => None,
                    Some(值) => Some(文本(值, 4096).ok_or(联络错误::RuntimeUnavailable)?),
                };
                Ok(json!({"sessions":会话,"nextCursor":游标}))
            }
            本机查询::Session { id } | 本机查询::Goal { id } => {
                if !合法标识(id) {
                    return Err(联络错误::SessionUnavailable);
                }
                let 响应 = 请求(
                    引擎,
                    2,
                    "thread/read",
                    json!({"threadId":id,"includeTurns":false}),
                )
                .await
                .map_err(|_| 联络错误::SessionUnavailable)?;
                let 元数据 = &响应["thread"];
                if 元数据["id"].as_str() != Some(id)
                    || !匹配目录(&元数据["cwd"], &self.工作目录).await
                {
                    return Err(联络错误::SessionUnavailable);
                }
                if matches!(查询, 本机查询::Session { .. }) {
                    return serde_json::to_value(
                        解析会话(元数据).ok_or(联络错误::RuntimeUnavailable)?,
                    )
                    .map_err(|_| 联络错误::RuntimeUnavailable);
                }
                let 响应 = 请求(引擎, 3, "thread/goal/get", json!({"threadId":id})).await?;
                let 目标 = 响应.get("goal").ok_or(联络错误::RuntimeUnavailable)?;
                if 目标.is_null() {
                    return Ok(json!({"sessionId":id,"goal":null}));
                }
                if 目标["threadId"].as_str() != Some(id) {
                    return Err(联络错误::RuntimeUnavailable);
                }
                let 状态 = 目标["status"].as_str().filter(|状态| {
                    matches!(
                        *状态,
                        "active"
                            | "paused"
                            | "blocked"
                            | "complete"
                            | "usageLimited"
                            | "budgetLimited"
                    )
                });
                Ok(
                    json!({"sessionId":id,"goal":{"status":状态,"timeUsedSeconds":目标["timeUsedSeconds"].as_u64(),"tokensUsed":目标["tokensUsed"].as_u64()}}),
                )
            }
        }
    }
}

async fn 请求(
    引擎: &mut AppServerProcess,
    编号: u64,
    方法: &str,
    参数: Value,
) -> Result<Value, 联络错误> {
    引擎
        .request(编号, 方法, 参数)
        .await
        .map_err(|_| 联络错误::RuntimeUnavailable)?
        .get("result")
        .filter(|结果| 结果.is_object())
        .cloned()
        .ok_or(联络错误::RuntimeUnavailable)
}

async fn 匹配目录(值: &Value, 预期: &Path) -> bool {
    let Some(路径) = 值.as_str().map(PathBuf::from) else {
        return false;
    };
    tokio::task::spawn_blocking(move || 核验工作目录(&路径))
        .await
        .is_ok_and(|结果| 结果.is_ok_and(|路径| 路径 == 预期))
}

fn 文本(值: &Value, 上限: usize) -> Option<&str> {
    值.as_str().filter(|内容| {
        !内容.is_empty() && 内容.len() <= 上限 && !内容.chars().any(char::is_control)
    })
}

fn 合法标识(内容: &str) -> bool {
    !内容.is_empty()
        && 内容.len() <= 128
        && 内容
            .bytes()
            .all(|字符| 字符.is_ascii_alphanumeric() || b"-_".contains(&字符))
}

fn 解析会话(元数据: &Value) -> Option<会话摘要> {
    let id = 元数据["id"]
        .as_str()
        .filter(|内容| 合法标识(内容))?
        .to_owned();
    let observation = match 元数据.pointer("/status/type").and_then(Value::as_str) {
        Some("notLoaded") => 会话观测::Stored,
        Some("idle") => 会话观测::Idle,
        Some("active") => 会话观测::Active,
        Some("systemError") => 会话观测::Faulted,
        _ => 会话观测::Unknown,
    };
    Some(会话摘要 {
        id,
        provider: 文本(&元数据["modelProvider"], 256).map(str::to_owned),
        model: 文本(&元数据["model"], 256).map(str::to_owned),
        observation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 会话查询不公开原始路径历史和凭据() {
        let 元数据 = json!({"id":"thread-1","model":"m","modelProvider":"p","status":{"type":"notLoaded"},"cwd":"/private","preview":"secret","auth":"key"});
        let 结果 = serde_json::to_value(解析会话(&元数据).unwrap()).unwrap();
        assert_eq!(
            结果,
            json!({"id":"thread-1","provider":"p","model":"m","observation":"stored"})
        );
        assert!(!合法标识("../other-profile/session"));
    }
}
