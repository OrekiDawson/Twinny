use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
enum 计划步骤状态 {
    #[serde(rename = "pending")]
    待处理,
    #[serde(rename = "inProgress")]
    进行中,
    #[serde(rename = "completed")]
    已完成,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PlanStep {
    step: String,
    status: 计划步骤状态,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PlanProgress {
    explanation: Option<String>,
    plan: Vec<PlanStep>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct 计划执行目标 {
    pub thread_id: String,
    pub turn_id: String,
    pub item_id: String,
}

pub fn 匹配计划进度(event: &Value, thread: &str, turn: &str) -> Option<PlanProgress> {
    let params = event.get("params")?;
    if event["method"] != "turn/plan/updated"
        || params["threadId"].as_str() != Some(thread)
        || params["turnId"].as_str() != Some(turn)
    {
        return None;
    }
    let steps = params["plan"].as_array()?;
    if steps.len() > 100 {
        return None;
    }
    let explanation = match params.get("explanation") {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_str().filter(|text| text.len() <= 8192)?.to_owned()),
    };
    let plan = steps
        .iter()
        .map(|step| {
            let text = step["step"]
                .as_str()
                .filter(|text| !text.is_empty() && text.len() <= 4096)?;
            let status = match step["status"].as_str()? {
                "pending" => 计划步骤状态::待处理,
                "inProgress" => 计划步骤状态::进行中,
                "completed" => 计划步骤状态::已完成,
                _ => return None,
            };
            Some(PlanStep {
                step: text.to_owned(),
                status,
            })
        })
        .collect::<Option<_>>()?;
    Some(PlanProgress { explanation, plan })
}

pub fn 最新可执行计划(thread: &Value, expected_thread: &str) -> Option<计划执行目标> {
    if expected_thread.is_empty() || thread["id"].as_str() != Some(expected_thread) {
        return None;
    }
    let turn = thread["turns"].as_array()?.last()?;
    if turn["status"] != "completed" || !turn["completedAt"].as_i64().is_some_and(|time| time > 0) {
        return None;
    }
    let item = turn["items"]
        .as_array()?
        .iter()
        .rev()
        .find(|item| item["type"] == "plan")?;
    item["text"]
        .as_str()
        .filter(|text| !text.trim().is_empty())?;
    Some(计划执行目标 {
        thread_id: expected_thread.to_owned(),
        turn_id: turn["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 256)?
            .to_owned(),
        item_id: item["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 256)?
            .to_owned(),
    })
}

pub fn 计划确认仍有效(
    thread: &Value, expected_thread: &str, target: &计划执行目标
) -> bool {
    最新可执行计划(thread, expected_thread).as_ref() == Some(target)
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
        let mut thread = json!({"id":"t","turns":[{"id":"r","status":"completed","items":[{"type":"plan","id":"proposal","text":"检查输入"}]}]});
        assert_eq!(最新可执行计划(&thread, "t"), None);
        thread["turns"][0]["completedAt"] = json!(41);
        let target = 最新可执行计划(&thread, "t").unwrap();
        assert_eq!(
            target,
            计划执行目标 {
                thread_id: "t".into(),
                turn_id: "r".into(),
                item_id: "proposal".into()
            }
        );
        assert!(计划确认仍有效(&thread, "t", &target));
        assert!(!计划确认仍有效(&thread, "other-thread", &target));
        thread["id"] = json!("other-thread");
        assert!(!计划确认仍有效(&thread, "other-thread", &target));
        thread["id"] = json!("t");
        thread["turns"][0]["id"] = json!("another-turn");
        assert!(!计划确认仍有效(&thread, "t", &target));
        thread["turns"][0]["items"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"plan","id":"new","text":" "}));
        assert_eq!(最新可执行计划(&thread, "t"), None);
        thread["turns"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"failed","status":"failed","completedAt":42,"items":[]}));
        assert_eq!(最新可执行计划(&thread, "t"), None);
    }
}
