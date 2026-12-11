use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::{agent_lan_turn::合法轮次, agent_link::规范会话标识};

const MAX_EVENTS: usize = 384;
const MAX_TEXT_CHARS: usize = 320;
const 本机活动保留数: usize = 96;
const 本机活动字节上限: u64 = 256 * 1024;

fn 活动路径(配置域: &Path, 会话: &str) -> (PathBuf, PathBuf) {
    let 前缀 = 配置域.join(format!(
        "twinny-agent-live-{:x}",
        Sha256::digest(会话.as_bytes())
    ));
    (前缀.with_extension("json"), 前缀.with_extension("lock"))
}

fn 发布锁路径(数据: &Path, 轮次: &str) -> PathBuf {
    数据.with_extension(format!("{:x}.active", Sha256::digest(轮次.as_bytes())))
}

struct 活动文件 {
    数据: PathBuf,
    标记: PathBuf,
    发布锁: Option<File>,
    _写入权: File,
}

impl 活动文件 {
    fn 打开(配置域: &Path, 会话: &str, 轮次: &str) -> io::Result<Self> {
        let (数据, 锁) = 活动路径(配置域, 会话);
        let 写入权 = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(锁)?;
        写入权.try_lock().map_err(io::Error::from)?;
        match fs::remove_file(&数据) {
            Ok(()) => {}
            Err(错误) if 错误.kind() == io::ErrorKind::NotFound => {}
            Err(错误) => return Err(错误),
        }
        let 标记 = 发布锁路径(&数据, 轮次);
        let 文件 = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&标记)?;
        文件.try_lock().map_err(io::Error::from)?;
        Ok(Self {
            数据,
            标记,
            发布锁: Some(文件),
            _写入权: 写入权,
        })
    }

    fn 发布(&self, 内容: &Value) -> io::Result<()> {
        let 字节 = serde_json::to_vec(内容)?;
        if 字节.len() as u64 > 本机活动字节上限 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let 临时 = self
            .数据
            .with_extension(format!("{}.tmp", std::process::id()));
        let 保存 = (|| {
            let mut 文件 = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&临时)?;
            let 写入 = 文件.write_all(&字节);
            drop(文件);
            写入?;
            fs::rename(&临时, &self.数据)
        })();
        if 保存.is_err() {
            let _ = fs::remove_file(&临时);
        }
        保存
    }
}

impl Drop for 活动文件 {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.数据);
        if let Some(文件) = self.发布锁.take() {
            let _ = 文件.unlock();
            drop(文件);
        }
        let _ = fs::remove_file(&self.标记);
        let _ = self._写入权.unlock();
    }
}

pub(crate) async fn 推送本机活动(
    配置域: PathBuf,
    会话: String,
    轮次: String,
    mut 待保存: watch::Receiver<Option<Value>>,
) -> io::Result<()> {
    let mut 文件 = tokio::task::spawn_blocking(move || 活动文件::打开(&配置域, &会话, &轮次))
        .await
        .map_err(io::Error::other)??;
    while 待保存.changed().await.is_ok() {
        let 内容 = 待保存.borrow_and_update().clone();
        if let Some(内容) = 内容 {
            文件 = tokio::task::spawn_blocking(move || 文件.发布(&内容).map(|()| 文件))
                .await
                .map_err(io::Error::other)??;
        }
    }
    tokio::task::spawn_blocking(move || drop(文件))
        .await
        .map_err(io::Error::other)
}

/// 本机工作台只读取当前受管配置域的限长投影。没有活动发布者时忽略残留文件。
pub fn 读取本机活动(配置域: &Path, 会话: &str) -> io::Result<Option<Value>> {
    let 会话 = 规范会话标识(会话).map_err(|_| io::ErrorKind::InvalidInput)?;
    let (数据, _) = 活动路径(配置域, &会话);
    let 文件 = match File::open(&数据) {
        Ok(文件) => 文件,
        Err(错误) if 错误.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(错误) => return Err(错误),
    };
    let mut 字节 = Vec::new();
    文件.take(本机活动字节上限 + 1).read_to_end(&mut 字节)?;
    if 字节.len() as u64 > 本机活动字节上限 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let 快照: Value = serde_json::from_slice(&字节)?;
    let 首游标 = 快照
        .pointer("/page/events/0/cursor")
        .and_then(Value::as_u64)
        .or_else(|| {
            快照
                .pointer("/page/nextCursor")
                .and_then(Value::as_u64)
                .map(|值| 值.saturating_add(1))
        });
    if 快照["sessionId"] != 会话
        || !快照["turnId"].as_str().is_some_and(合法轮次)
        || !首游标.is_some_and(|游标| {
            校验事件页(&快照["page"], 游标.saturating_sub(1), 本机活动保留数)
        })
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let 标记 = 发布锁路径(
        &数据,
        快照["turnId"].as_str().ok_or(io::ErrorKind::InvalidData)?,
    );
    let 文件 = match OpenOptions::new().read(true).write(true).open(标记) {
        Ok(文件) => 文件,
        Err(错误) if 错误.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(错误) => return Err(错误),
    };
    match 文件.try_lock() {
        Ok(()) => Ok(None),
        Err(TryLockError::WouldBlock) => Ok(Some(快照)),
        Err(错误) => Err(错误.into()),
    }
}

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

    pub(crate) fn 本机快照(
        &self, 会话: &str, 轮次: &str, 已发送: &mut u64
    ) -> Option<Value> {
        if *已发送 == self.cursor {
            return None;
        }
        *已发送 = self.cursor;
        let 跳过 = self.events.len().saturating_sub(本机活动保留数);
        let 事件: Vec<_> = self.events.iter().skip(跳过).collect();
        Some(serde_json::json!({
            "sessionId": 会话,
            "turnId": 轮次,
            "page": {
                "events": 事件, "nextCursor": self.cursor, "hasMore": false, "lost": false,
            }
        }))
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
    校验事件页(value, after, 24)
}

fn 校验事件页(value: &Value, after: u64, 上限: usize) -> bool {
    let (Some(events), Some(next), Some(lost), Some(more)) = (
        value["events"].as_array(),
        value["nextCursor"].as_u64(),
        value["lost"].as_bool(),
        value["hasMore"].as_bool(),
    ) else {
        return false;
    };
    if events.len() > 上限 || (events.is_empty() && (lost || more)) {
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
    fn 本机投影只在当前会话发布者存活时可读() {
        let mut 随机 = [0; 16];
        getrandom::fill(&mut 随机).unwrap();
        let 根 = std::env::temp_dir().join(format!(
            "twinny-local-activity-{}",
            uuid::Uuid::from_bytes(随机)
        ));
        fs::create_dir(&根).unwrap();
        let 会话 = "019c0000-0000-7000-8000-000000000011";
        let 其他 = "019c0000-0000-7000-8000-000000000012";
        let 轮次 = "local-turn";
        let mut 活动 = Activity::default();
        for _ in 0..100 {
            活动.record(
                &serde_json::json!({
                    "method":"item/agentMessage/delta",
                    "params":{"threadId":会话,"turnId":轮次,"itemId":"message","delta":"本机"},
                }),
                会话,
                轮次,
            );
        }
        let mut 已发送 = 0;
        let 快照 = 活动.本机快照(会话, 轮次, &mut 已发送).unwrap();
        assert!(活动.本机快照(会话, 轮次, &mut 已发送).is_none());
        let 文件 = 活动文件::打开(&根, 会话, 轮次).unwrap();
        文件.发布(&快照).unwrap();
        let 读回 = 读取本机活动(&根, 会话).unwrap().unwrap();
        assert_eq!(读回["turnId"], 轮次);
        assert_eq!(
            读回["page"]["events"].as_array().unwrap().len(),
            本机活动保留数
        );
        assert_eq!(读回["page"]["events"][0]["cursor"], 5);
        assert_eq!(读回["page"]["nextCursor"], 100);
        assert!(读取本机活动(&根, 其他).unwrap().is_none());

        let (路径, _) = 活动路径(&根, 会话);
        drop(文件);
        assert!(!路径.exists());
        fs::write(&路径, serde_json::to_vec(&快照).unwrap()).unwrap();
        assert!(读取本机活动(&根, 会话).unwrap().is_none());
        fs::remove_dir_all(根).unwrap();
    }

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
