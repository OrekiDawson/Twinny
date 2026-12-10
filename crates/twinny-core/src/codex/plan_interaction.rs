use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum PlanStepStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PlanStep {
    step: String,
    status: PlanStepStatus,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PlanProgress {
    explanation: Option<String>,
    plan: Vec<PlanStep>,
}

pub fn 匹配计划进度(event: &Value, thread: &str, turn: &str) -> Option<PlanProgress> {
    let params = event.get("params")?;
    if event["method"] != "turn/plan/updated"
        || params["threadId"].as_str() != Some(thread)
        || params["turnId"].as_str() != Some(turn)
    {
        return None;
    }
    let report: PlanProgress = serde_json::from_value(params.clone()).ok()?;
    if report.plan.len() > 100
        || report
            .plan
            .iter()
            .any(|step| step.step.is_empty() || step.step.len() > 4096)
        || report
            .explanation
            .as_ref()
            .is_some_and(|text| text.len() > 8192)
    {
        return None;
    }
    Some(report)
}

pub fn 最新可执行计划(turns: &[Value]) -> Option<&str> {
    let turn = turns.last()?;
    if turn["status"] != "completed" || !turn["completedAt"].as_i64().is_some_and(|time| time > 0) {
        return None;
    }
    turn["items"].as_array()?.iter().rev().find(|item| {
        item["type"] == "plan"
            && item["text"]
                .as_str()
                .is_some_and(|text| !text.trim().is_empty())
    })?["id"]
        .as_str()
        .filter(|id| !id.is_empty())
}

pub fn 官方协作模式(plan: bool, model: &str, effort: Option<&str>) -> Value {
    json!({"mode": if plan { "plan" } else { "default" }, "settings": {
        "model": model, "reasoning_effort": effort, "developer_instructions": null
    }})
}

pub fn 支持计划(response: &Value) -> bool {
    response
        .pointer("/result/data")
        .and_then(Value::as_array)
        .is_some_and(|modes| modes.iter().any(|mode| mode["mode"] == "plan"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 计划关联轮次且仅在真实完成后允许执行() {
        let event = json!({"method":"turn/plan/updated","params":{"threadId":"t","turnId":"r","explanation":null,"plan":[{"step":"检查输入","status":"pending"}]}});
        assert!(匹配计划进度(&event, "t", "r").is_some());
        assert!(匹配计划进度(&event, "t", "another").is_none());
        let mut turn = json!({"status":"completed","items":[{"type":"plan","id":"proposal","text":"检查输入"}]});
        assert_eq!(最新可执行计划(std::slice::from_ref(&turn)), None);
        turn["completedAt"] = json!(41);
        assert_eq!(
            最新可执行计划(std::slice::from_ref(&turn)),
            Some("proposal")
        );
        assert_eq!(
            最新可执行计划(&[turn, json!({"status":"failed","completedAt":42,"items":[]})]),
            None
        );
    }
}
