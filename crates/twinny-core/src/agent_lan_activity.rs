use std::collections::VecDeque;

use serde::Serialize;
use serde_json::Value;

const MAX_EVENTS: usize = 384;
const MAX_TEXT_CHARS: usize = 320;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    cursor: u64,
    kind: &'static str,
    item_id: Option<String>,
    text: String,
    truncated: bool,
    #[serde(rename = "exitCode", skip_serializing_if = "Option::is_none")]
    退出码: Option<i32>,
}

#[derive(Default)]
pub(crate) struct Activity {
    events: VecDeque<Event>,
    cursor: u64,
}

impl Activity {
    pub(crate) fn record(&mut self, notification: &Value, session: &str, turn: &str) {
        let params = &notification["params"];
        if params["threadId"] != session || params["turnId"] != turn {
            return;
        }
        match notification["method"].as_str() {
            Some("item/agentMessage/delta") => {
                if let (Some(id), Some(delta)) =
                    (item_id(&params["itemId"]), params["delta"].as_str())
                {
                    let mut chunk = String::new();
                    let mut count = 0;
                    for character in delta
                        .chars()
                        .filter(|value| !value.is_control() || matches!(value, '\n' | '\t'))
                    {
                        chunk.push(character);
                        count += 1;
                        if count == MAX_TEXT_CHARS {
                            self.add(
                                "messageDelta",
                                Some(id),
                                std::mem::take(&mut chunk),
                                false,
                                None,
                            );
                            count = 0;
                        }
                    }
                    if !chunk.is_empty() {
                        self.add("messageDelta", Some(id), chunk, false, None);
                    }
                }
            }
            Some("item/started" | "item/completed") => {
                let item = &params["item"];
                let Some(id) = item_id(&item["id"]) else {
                    return;
                };
                let Some(kind) = item["type"].as_str() else {
                    return;
                };
                let started = notification["method"] == "item/started";
                let (kind, label) = match kind {
                    "agentMessage" if !started => {
                        ("messageFinal", item["text"].as_str().unwrap_or(""))
                    }
                    "commandExecution" => (
                        if started {
                            "commandStarted"
                        } else {
                            "commandFinished"
                        },
                        "",
                    ),
                    "fileChange" => (
                        if started {
                            "fileChangeStarted"
                        } else {
                            "fileChangeFinished"
                        },
                        "",
                    ),
                    "mcpToolCall" | "dynamicToolCall" => (
                        if started {
                            "toolStarted"
                        } else {
                            "toolFinished"
                        },
                        item["tool"].as_str().unwrap_or(""),
                    ),
                    _ => return,
                };
                let (text, truncated) = preview(label);
                let 退出码 = if kind == "commandFinished" {
                    item["exitCode"]
                        .as_i64()
                        .and_then(|值| i32::try_from(值).ok())
                } else {
                    None
                };
                self.add(kind, Some(id), text, truncated, 退出码);
            }
            Some("turn/diff/updated") => {
                if let Some(diff) = params["diff"].as_str() {
                    let (text, truncated) = preview(diff);
                    self.add("diff", None, text, truncated, None);
                }
            }
            _ => {}
        }
    }

    fn add(
        &mut self,
        kind: &'static str,
        id: Option<&str>,
        text: String,
        truncated: bool,
        退出码: Option<i32>,
    ) {
        self.cursor += 1;
        if self.events.len() == MAX_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(Event {
            cursor: self.cursor,
            kind,
            item_id: id.map(str::to_owned),
            text,
            truncated,
            退出码,
        });
    }

    pub(crate) fn read(&self, after: u64) -> Value {
        let minimum = self.events.front().map_or(1, |first| first.cursor);
        let mut events = Vec::new();
        let mut bytes = 0;
        for event in self
            .events
            .iter()
            .filter(|event| event.cursor > after)
            .take(24)
        {
            let size = serde_json::to_vec(event).map_or(3200, |body| body.len() + 1);
            if bytes + size > 3200 {
                break;
            }
            bytes += size;
            events.push(event);
        }
        let next_cursor = events.last().map_or(after, |event| event.cursor);
        serde_json::json!({
            "lost": after.saturating_add(1) < minimum,
            "nextCursor": next_cursor,
            "events": events,
            "hasMore": next_cursor < self.cursor,
        })
    }
}

pub(crate) fn valid_page(value: &Value, after: u64) -> bool {
    let (Some(events), Some(next), Some(lost), Some(more)) = (
        value["events"].as_array(),
        value["nextCursor"].as_u64(),
        value["lost"].as_bool(),
        value["hasMore"].as_bool(),
    ) else {
        return false;
    };
    if events.len() > 24 || (events.is_empty() && (lost || more)) {
        return false;
    }
    let mut cursor = after;
    for (index, event) in events.iter().enumerate() {
        let Some(number) = event["cursor"].as_u64() else {
            return false;
        };
        if number <= cursor
            || (!(index == 0 && lost) && number != cursor + 1)
            || !matches!(
                event["kind"].as_str(),
                Some(
                    "messageDelta"
                        | "messageFinal"
                        | "commandStarted"
                        | "commandFinished"
                        | "fileChangeStarted"
                        | "fileChangeFinished"
                        | "toolStarted"
                        | "toolFinished"
                        | "diff"
                )
            )
            || !event["text"]
                .as_str()
                .is_some_and(|text| text.chars().count() <= MAX_TEXT_CHARS)
            || !event["truncated"].is_boolean()
            || !(event["itemId"].is_null() || item_id(&event["itemId"]).is_some())
            || event.get("exitCode").is_some_and(|值| {
                event["kind"] != "commandFinished"
                    || !值.as_i64().is_some_and(|码| i32::try_from(码).is_ok())
            })
        {
            return false;
        }
        cursor = number;
    }
    cursor == next
}

fn item_id(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 128 && !id.chars().any(char::is_control))
}

fn preview(text: &str) -> (String, bool) {
    let mut characters = text
        .chars()
        .filter(|value| !value.is_control() || matches!(value, '\n' | '\t'));
    let preview = characters.by_ref().take(MAX_TEXT_CHARS).collect();
    (preview, characters.next().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 命令完成事件提供退出码但不转发命令正文() {
        let mut 状态 = Activity::default();
        let mut 事件 = serde_json::json!({
            "method": "item/started",
            "params": {
                "threadId": "session", "turnId": "turn",
                "item": {
                    "type": "commandExecution", "id": "command",
                    "command": "sensitive fixture", "exitCode": null,
                },
            },
        });
        状态.record(&事件, "session", "turn");
        事件["method"] = serde_json::json!("item/completed");
        事件["params"]["item"]["exitCode"] = serde_json::json!(7);
        状态.record(&事件, "session", "turn");
        let mut 页 = 状态.read(0);
        assert!(valid_page(&页, 0));
        assert!(页["events"][0].get("exitCode").is_none());
        assert_eq!(页["events"][1]["exitCode"], 7);
        assert!(!页.to_string().contains("sensitive fixture"));
        页["events"][0]["exitCode"] = serde_json::json!(0);
        assert!(!valid_page(&页, 0));
    }

    #[test]
    fn activity_replays_after_cursor_and_filters_unrelated_turns() {
        let mut activity = Activity::default();
        let mut delta = serde_json::json!({
            "method":"item/agentMessage/delta",
            "params":{"threadId":"session","turnId":"turn","itemId":"message","delta":"界".repeat(370)},
        });
        activity.record(&delta, "another session", "turn");
        activity.record(&delta, "session", "another turn");
        assert!(
            activity.read(0)["events"]
                .as_array()
                .is_some_and(Vec::is_empty)
        );
        activity.record(&delta, "session", "turn");
        let first = activity.read(0);
        assert_eq!(first["events"][0]["text"], "界".repeat(MAX_TEXT_CHARS));
        assert_eq!(first["nextCursor"], 2);
        assert_eq!(first["hasMore"], false);
        assert!(valid_page(&first, 0));
        assert_eq!(activity.read(1)["events"][0]["text"], "界".repeat(50));
        assert!(
            activity.read(2)["events"]
                .as_array()
                .is_some_and(Vec::is_empty)
        );
        delta["params"]["delta"] = serde_json::json!("new");
        for _ in 0..MAX_EVENTS {
            activity.record(&delta, "session", "turn");
        }
        assert_eq!(activity.read(0)["lost"], true);
        assert_eq!(activity.read(0)["events"][0]["cursor"], 3);
        assert!(valid_page(&activity.read(0), 0));
    }
}
