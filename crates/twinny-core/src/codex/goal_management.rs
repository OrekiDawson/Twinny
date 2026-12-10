use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::{Instant, timeout_at};

use super::app_server::{AppServerError, AppServerProcess};

const 目标操作时限: Duration = Duration::from_secs(12);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GoalSnapshot {
    pub objective: String,
    pub status: String,
    pub time_used_seconds: Option<u64>,
    pub tokens_used: Option<u64>,
    pub created_at: Option<i64>,
}

impl GoalSnapshot {
    pub fn from_response(response: &Value, thread: &str) -> Result<Option<Self>, GoalError> {
        let goal = response
            .pointer("/result/goal")
            .ok_or(GoalError::InvalidResponse)?;
        if goal.is_null() {
            return Ok(None);
        }
        if goal["threadId"].as_str() != Some(thread) {
            return Err(GoalError::InvalidResponse);
        }
        let field = |name: &str| {
            goal[name]
                .as_str()
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .ok_or(GoalError::InvalidResponse)
        };
        Ok(Some(Self {
            objective: field("objective")?,
            status: field("status")?,
            time_used_seconds: goal["timeUsedSeconds"].as_u64(),
            tokens_used: goal["tokensUsed"].as_u64(),
            created_at: goal["createdAt"].as_i64(),
        }))
    }

    fn same_revision(&self, expected: &GoalVersion) -> bool {
        self.created_at.is_some()
            && self.created_at == expected.created_at
            && self.objective == expected.objective
            && self.status == expected.status
    }

    fn 身份不变且用量未减少(&self, 旧快照: &Self) -> bool {
        self.created_at == 旧快照.created_at
            && self
                .time_used_seconds
                .zip(旧快照.time_used_seconds)
                .is_some_and(|(new, old)| new >= old)
            && self
                .tokens_used
                .zip(旧快照.tokens_used)
                .is_some_and(|(new, old)| new >= old)
    }

    fn 核验计量基线(&self) -> Result<(), GoalError> {
        if self.time_used_seconds.is_some() && self.tokens_used.is_some() {
            Ok(())
        } else {
            Err(GoalError::InvalidResponse)
        }
    }
}

#[derive(Deserialize)]
pub struct GoalVersion {
    pub objective: String,
    pub status: String,
    pub created_at: Option<i64>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum GoalChange {
    Create {
        objective: String,
    },
    Edit {
        expected: GoalVersion,
        objective: String,
    },
    Pause {
        expected: GoalVersion,
    },
    Clear {
        expected: GoalVersion,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum GoalError {
    #[error("the displayed goal has changed")]
    Stale,
    #[error("the goal objective is invalid")]
    InvalidObjective,
    #[error("the runtime returned invalid goal data")]
    InvalidResponse,
    #[error("the goal read timed out before any mutation was attempted")]
    ReadTimedOut,
    #[error("goal changes require an idle persistent thread owned by this App Server")]
    WriterUnavailable,
    #[error("the goal operation could not be confirmed from the runtime's response")]
    Unconfirmed,
    #[error(
        "the goal result is unknown after a connection failure; close this connection and verify through a fresh read-only connection"
    )]
    WriteDisconnected,
    #[error("the runtime did not complete the goal request")]
    Request(#[from] AppServerError),
}

impl GoalChange {
    fn build(
        &self,
        id: &str,
        current: Option<&GoalSnapshot>,
    ) -> Result<(&'static str, Value), GoalError> {
        let mut params = json!({"threadId":id,"origin":"user"});
        let expected = match self {
            Self::Create { objective } => {
                if current.is_some() {
                    return Err(GoalError::Stale);
                }
                params["objective"] = json!(checked_objective(objective)?);
                params["status"] = json!("paused");
                return Ok(("thread/goal/set", params));
            }
            Self::Edit { expected, .. } | Self::Pause { expected } | Self::Clear { expected } => {
                expected
            }
        };
        let current = current
            .filter(|current| current.same_revision(expected))
            .ok_or(GoalError::Stale)?;
        match self {
            Self::Edit { objective, .. } if current.status == "paused" => {
                current.核验计量基线()?;
                params["objective"] = json!(checked_objective(objective)?);
            }
            Self::Pause { .. } if current.status == "active" => {
                current.核验计量基线()?;
                params["status"] = json!("paused");
            }
            Self::Clear { .. } if current.status != "active" => {
                return Ok(("thread/goal/clear", params));
            }
            _ => return Err(GoalError::Stale),
        }
        Ok(("thread/goal/set", params))
    }
}

fn checked_objective(objective: &str) -> Result<&str, GoalError> {
    let text = objective.trim();
    if text.is_empty() || text.chars().count() > 4000 {
        return Err(GoalError::InvalidObjective);
    }
    Ok(text)
}

pub async fn read(
    process: &mut AppServerProcess,
    request_id: u64,
    thread: &str,
) -> Result<Option<GoalSnapshot>, GoalError> {
    读取截止前(process, request_id, thread, Instant::now() + 目标操作时限).await
}

async fn 读取截止前(
    process: &mut AppServerProcess,
    request_id: u64,
    thread: &str,
    截止: Instant,
) -> Result<Option<GoalSnapshot>, GoalError> {
    let response = timeout_at(
        截止,
        process.request(request_id, "thread/goal/get", json!({"threadId": thread})),
    )
    .await
    .map_err(|_| GoalError::ReadTimedOut)??;
    GoalSnapshot::from_response(&response, thread)
}

/// Requires the dedicated App Server that owns the loaded thread. Official
/// user-origin writers on other processes must acquire the thread writer lock.
/// The caller must keep the process exclusive and prevent local Turn dispatch
/// for the entire operation. Unproven writers can only read the goal.
///
/// Uses at most four consecutive request IDs. After `ReadTimedOut` or
/// `WriteDisconnected`, discard the original transport. An `Unconfirmed`
/// response leaves it available for queued notifications and read-only checks.
/// Never replay a write with an unknown outcome.
pub async fn change(
    process: &mut AppServerProcess,
    request_id: u64,
    thread: &str,
    change: &GoalChange,
) -> Result<Option<GoalSnapshot>, GoalError> {
    限时修改(
        process,
        request_id,
        thread,
        change,
        Instant::now() + 目标操作时限,
    )
    .await
}

async fn 限时修改(
    process: &mut AppServerProcess,
    request_id: u64,
    thread: &str,
    change: &GoalChange,
    截止: Instant,
) -> Result<Option<GoalSnapshot>, GoalError> {
    let readback = request_id
        .checked_add(3)
        .ok_or(GoalError::InvalidResponse)?;
    let 线程 = timeout_at(
        截止,
        process.request(
            request_id,
            "thread/read",
            json!({"threadId":thread,"includeTurns":false}),
        ),
    )
    .await
    .map_err(|_| GoalError::ReadTimedOut)??;
    if !线程.pointer("/result/thread").is_some_and(|状态| {
        状态["id"].as_str() == Some(thread)
            && 状态["ephemeral"].as_bool() == Some(false)
            && 状态.pointer("/status/type").and_then(Value::as_str) == Some("idle")
    }) {
        return Err(GoalError::WriterUnavailable);
    }
    let current = 读取截止前(process, request_id + 1, thread, 截止).await?;
    let (method, params) = change.build(thread, current.as_ref())?;
    if Instant::now() >= 截止 {
        return Err(GoalError::ReadTimedOut);
    }
    let result = match timeout_at(截止, process.request(request_id + 2, method, params)).await {
        Ok(Ok(response)) => response,
        Ok(Err(error @ AppServerError::Remote { .. })) => return Err(GoalError::Request(error)),
        Ok(Err(_)) | Err(_) => return Err(GoalError::WriteDisconnected),
    };
    if matches!(change, GoalChange::Clear { .. }) {
        if result.pointer("/result/cleared").and_then(Value::as_bool) != Some(true) {
            return Err(GoalError::Unconfirmed);
        }
        return match 读取截止前(process, readback, thread, 截止).await {
            Ok(None) => Ok(None),
            Err(GoalError::ReadTimedOut) => Err(GoalError::WriteDisconnected),
            Err(GoalError::Request(error)) if !matches!(error, AppServerError::Remote { .. }) => {
                Err(GoalError::WriteDisconnected)
            }
            _ => Err(GoalError::Unconfirmed),
        };
    }
    let updated = GoalSnapshot::from_response(&result, thread)
        .map_err(|_| GoalError::Unconfirmed)?
        .ok_or(GoalError::Unconfirmed)?;
    let valid = match change {
        GoalChange::Create { objective } => {
            updated.objective == objective.trim() && updated.status == "paused"
        }
        GoalChange::Edit { objective, .. } => current.as_ref().is_some_and(|old| {
            updated.objective == objective.trim()
                && updated.status == old.status
                && updated.身份不变且用量未减少(old)
        }),
        GoalChange::Pause { .. } => current.as_ref().is_some_and(|old| {
            updated.objective == old.objective
                && updated.status == "paused"
                && updated.身份不变且用量未减少(old)
        }),
        GoalChange::Clear { .. } => unreachable!(),
    };
    if valid {
        Ok(Some(updated))
    } else {
        Err(GoalError::Unconfirmed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 修改保留目标身份和计量边界() {
        let snapshot = GoalSnapshot {
            objective: "原目标".to_owned(),
            status: "paused".to_owned(),
            time_used_seconds: Some(42),
            tokens_used: Some(19),
            created_at: Some(20),
        };
        let edit = GoalChange::Edit {
            expected: GoalVersion {
                objective: snapshot.objective.clone(),
                status: snapshot.status.clone(),
                created_at: snapshot.created_at,
            },
            objective: "  新表述  ".to_owned(),
        };
        let (method, params) = edit.build("聊天", Some(&snapshot)).unwrap();
        assert_eq!(method, "thread/goal/set");
        assert_eq!(
            params,
            json!({"threadId":"聊天","origin":"user","objective":"新表述"})
        );
        let mut updated = snapshot.clone();
        updated.objective = "新表述".to_owned();
        assert!(updated.身份不变且用量未减少(&snapshot));
        updated.time_used_seconds = Some(0);
        assert!(!updated.身份不变且用量未减少(&snapshot));
        let mut 缺计量 = snapshot.clone();
        缺计量.tokens_used = None;
        assert!(matches!(
            edit.build("聊天", Some(&缺计量)),
            Err(GoalError::InvalidResponse)
        ));
        updated.status = "active".into();
        assert!(matches!(
            edit.build("聊天", Some(&updated)),
            Err(GoalError::Stale)
        ));
        let create = GoalChange::Create {
            objective: "独立目标".to_owned(),
        };
        assert!(matches!(
            create.build("聊天", Some(&snapshot)),
            Err(GoalError::Stale)
        ));
    }

    #[tokio::test]
    async fn 冷线程只读并区分写入前后超时() {
        let 唯一时间 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-goal-deadline-{}-{唯一时间}",
            std::process::id()
        ));
        std::fs::create_dir(&目录).unwrap();
        let 夹具 = 目录.join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
        let 源码 = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/goal_mutation_deadline.rs");
        assert!(
            std::process::Command::new("rustc")
                .arg(源码)
                .arg("-o")
                .arg(&夹具)
                .status()
                .unwrap()
                .success()
        );
        let 清除 = GoalChange::Clear {
            expected: GoalVersion {
                objective: "old".into(),
                status: "paused".into(),
                created_at: Some(4),
            },
        };
        for 模式 in ["cold", "read", "write", "valid"] {
            let 工作目录 = 目录.join(模式);
            std::fs::create_dir(&工作目录).unwrap();
            let mut 服务 = AppServerProcess::spawn(&夹具, &工作目录, Some(&工作目录))
                .await
                .unwrap();
            服务
                .initialize(
                    1,
                    json!({"clientInfo":{"name":"twinny-qa","version":"1.0.0"}}),
                )
                .await
                .unwrap();
            let 记录 = 工作目录.join(模式);
            let 截止 = Instant::now() + Duration::from_secs(30);
            let 结果 = {
                let 修改 = 限时修改(&mut 服务, 2, "t", &清除, 截止);
                if matches!(模式, "cold" | "valid") {
                    修改.await
                } else {
                    tokio::pin!(修改);
                    tokio::select! {
                        结果 = &mut 修改 => panic!("{模式} finished before synchronization: {结果:?}"),
                        () = async {
                            while !记录.exists() {
                                tokio::time::sleep(Duration::from_millis(10)).await;
                            }
                        } => {}
                    }
                    tokio::time::pause();
                    tokio::time::advance(Duration::from_secs(30)).await;
                    let 结果 = 修改.await;
                    tokio::time::resume();
                    结果
                }
            };
            if matches!(模式, "read" | "write") {
                assert!(matches!(
                    服务
                        .request(9, "thread/goal/get", json!({"threadId":"t"}))
                        .await,
                    Err(AppServerError::SessionUnusable)
                ));
            }
            if 模式 == "valid" {
                assert!(
                    matches!(tokio::time::timeout(Duration::from_secs(5), 服务.next_event()).await.expect("夹具没有返回待消费的通知").unwrap(), super::super::app_server::AppServerEvent::Notification(值) if 值["method"] == "fixture/observed")
                );
                assert!(read(&mut 服务, 9, "t").await.unwrap().is_some());
            }
            服务.terminate_and_wait().await.unwrap();
            match 模式 {
                "cold" => assert!(matches!(结果, Err(GoalError::WriterUnavailable))),
                "read" => assert!(matches!(结果, Err(GoalError::ReadTimedOut))),
                "write" => assert!(matches!(结果, Err(GoalError::WriteDisconnected))),
                "valid" => assert!(matches!(结果, Err(GoalError::Unconfirmed))),
                _ => unreachable!(),
            }
            assert_eq!(工作目录.join("write").exists(), 模式 == "write");
            if matches!(模式, "read" | "write") {
                std::fs::remove_file(记录).unwrap();
            }
            std::fs::remove_dir(工作目录).unwrap();
        }
        std::fs::remove_file(夹具).unwrap();
        #[cfg(windows)]
        if let Err(error) = std::fs::remove_file(目录.join("fixture.pdb")) {
            assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        }
        std::fs::remove_dir(目录).unwrap();
    }
}
