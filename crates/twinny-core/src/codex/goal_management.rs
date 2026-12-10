use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::app_server::{AppServerError, AppServerProcess};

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

    fn keeps_usage(&self, previous: &Self) -> bool {
        self.created_at == previous.created_at
            && self
                .time_used_seconds
                .zip(previous.time_used_seconds)
                .is_some_and(|(new, old)| new >= old)
            && self
                .tokens_used
                .zip(previous.tokens_used)
                .is_some_and(|(new, old)| new >= old)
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
    #[error("the goal operation could not be confirmed")]
    Unconfirmed,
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
                params["objective"] = json!(checked_objective(objective)?);
            }
            Self::Pause { .. } if current.status == "active" => {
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
    let response = process
        .request(request_id, "thread/goal/get", json!({"threadId": thread}))
        .await?;
    GoalSnapshot::from_response(&response, thread)
}

/// Validates the last displayed goal before writing and checks the returned
/// state. Readback after an uncertain response is a separate, read-only action.
pub async fn change(
    process: &mut AppServerProcess,
    request_id: u64,
    thread: &str,
    change: &GoalChange,
) -> Result<Option<GoalSnapshot>, GoalError> {
    let readback = request_id
        .checked_add(2)
        .ok_or(GoalError::InvalidResponse)?;
    let current = read(process, request_id, thread).await?;
    let (method, params) = change.build(thread, current.as_ref())?;
    let result = process.request(request_id + 1, method, params).await?;
    if matches!(change, GoalChange::Clear { .. }) {
        if result.pointer("/result/cleared").and_then(Value::as_bool) != Some(true)
            || read(process, readback, thread).await?.is_some()
        {
            return Err(GoalError::Unconfirmed);
        }
        return Ok(None);
    }
    let updated = GoalSnapshot::from_response(&result, thread)?.ok_or(GoalError::Unconfirmed)?;
    let valid = match change {
        GoalChange::Create { objective } => {
            updated.objective == objective.trim() && updated.status == "paused"
        }
        GoalChange::Edit { objective, .. } => current.as_ref().is_some_and(|old| {
            updated.objective == objective.trim()
                && updated.status == old.status
                && updated.keeps_usage(old)
        }),
        GoalChange::Pause { .. } => current.as_ref().is_some_and(|old| {
            updated.objective == old.objective
                && updated.status == "paused"
                && updated.keeps_usage(old)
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
        assert!(updated.keeps_usage(&snapshot));
        updated.time_used_seconds = Some(0);
        assert!(!updated.keeps_usage(&snapshot));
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
}
