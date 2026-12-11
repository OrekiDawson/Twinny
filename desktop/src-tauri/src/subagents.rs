use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Serialize)]
pub(crate) struct SubagentEvent {
    id: String,
    spawn: bool,
    name: Option<String>,
    task: Option<String>,
    status: Option<String>,
    progress: Option<String>,
}

pub(crate) fn events(item: &Value, parent: &str) -> Vec<SubagentEvent> {
    if item["type"] == "subAgentActivity" {
        let Some(id) = 代理标识(&item["agentThreadId"], parent) else {
            return Vec::new();
        };
        let (spawn, status) = match item["kind"].as_str() {
            Some("started") => (true, Some("running")),
            Some("interacted") => (false, None),
            Some("interrupted") => (false, Some("interrupted")),
            Some("completed") => (false, Some("completed")),
            _ => return Vec::new(),
        };
        return vec![SubagentEvent {
            id: id.to_owned(),
            spawn,
            name: item["agentPath"]
                .as_str()
                .map(|name| name.chars().take(80).collect()),
            task: None,
            status: status.map(str::to_owned),
            progress: None,
        }];
    }
    if item["type"] != "collabAgentToolCall" || item["senderThreadId"] != parent {
        return Vec::new();
    }
    let spawn = item["tool"] == "spawnAgent";
    let Some(ids) = item["receiverThreadIds"].as_array() else {
        return Vec::new();
    };
    ids.iter()
        .take(32)
        .filter_map(|id| {
            let id = 代理标识(id, parent)?;
            let state = &item["agentsStates"][id];
            let status = state["status"].as_str().filter(|status| {
                matches!(
                    *status,
                    "pendingInit"
                        | "running"
                        | "interrupted"
                        | "completed"
                        | "errored"
                        | "shutdown"
                        | "notFound"
                )
            });
            if !spawn && status.is_none() {
                return None;
            }
            Some(SubagentEvent {
                id: id.to_owned(),
                spawn,
                name: None,
                task: spawn
                    .then(|| item["prompt"].as_str())
                    .flatten()
                    .map(|task| task.chars().take(800).collect()),
                status: status.map(str::to_owned),
                progress: state["message"]
                    .as_str()
                    .map(|detail| detail.chars().take(800).collect()),
            })
        })
        .collect()
}

fn 代理标识<'a>(value: &'a Value, parent: &str) -> Option<&'a str> {
    value
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 128 && *id != parent)
}
