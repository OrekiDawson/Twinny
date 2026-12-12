use std::{
    collections::VecDeque,
    fs::{File, TryLockError},
    io::{self, BufRead, BufReader, Read},
    path::{Path, PathBuf},
    time::Duration,
};

use cap_std::fs::{Dir, OpenOptions};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::{
    agent_lan_turn::合法轮次,
    agent_link::规范会话标识,
    codex::执行摘要::{命令分类, 命令摘要},
};

#[cfg(any(unix, test))]
use std::io::Write;

const MAX_EVENTS: usize = 384;
const MAX_TEXT_CHARS: usize = 320;
const 本机活动保留数: usize = 96;
const 本机活动字节上限: u64 = 256 * 1024;

const 本机活动目录: &str = "twinny-local-activity";
const 投影头上限: u64 = 160;

fn 核验本机活动目录(配置域: &Path, 可创建: bool) -> io::Result<Dir> {
    #[cfg(windows)]
    {
        let 目录 = 配置域.join(本机活动目录);
        if 可创建 {
            match twinny_win_process::创建设备目录(&目录) {
                Ok(()) => {}
                Err(错误) if 错误.kind() == io::ErrorKind::AlreadyExists => {}
                Err(错误) => return Err(错误),
            }
        }
        twinny_win_process::打开设备目录(&目录).map(Dir::from_std_file)
    }
    #[cfg(unix)]
    {
        use cap_std::fs::{DirBuilderExt, MetadataExt};
        let 根 = Dir::open_ambient_dir(配置域, cap_std::ambient_authority())?;
        if 可创建 {
            let mut 建目录 = cap_std::fs::DirBuilder::new();
            建目录.mode(0o700);
            match 根.create_dir_with(本机活动目录, &建目录) {
                Ok(()) => {}
                Err(错误) if 错误.kind() == io::ErrorKind::AlreadyExists => {}
                Err(错误) => return Err(错误),
            }
        }
        let 目录 = Dir::from_std_file(cap_primitives::fs::open_dir_nofollow(
            &根.into_std_file(),
            Path::new(本机活动目录),
        )?);
        let 属性 = 目录.dir_metadata()?;
        if !属性.is_dir()
            || 属性.uid() != nix::unistd::geteuid().as_raw()
            || 属性.mode() & 0o077 != 0
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(目录)
    }
}

fn 活动路径(会话: &str) -> (PathBuf, PathBuf) {
    let 前缀 = PathBuf::from(format!(
        "twinny-agent-live-{:x}",
        Sha256::digest(会话.as_bytes())
    ));
    (前缀.with_extension("json"), 前缀.with_extension("lock"))
}

fn 活动文件选项() -> OpenOptions {
    let mut 选项 = OpenOptions::new();
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        选项
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use cap_std::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        选项.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    选项
}

fn 发布锁路径(数据: &Path, 轮次: &str) -> PathBuf {
    数据.with_extension(format!("{:x}.active", Sha256::digest(轮次.as_bytes())))
}

fn 删除活动文件(目录: &Dir, 路径: &Path) -> io::Result<()> {
    #[cfg(windows)]
    return twinny_win_process::删除目录内文件(目录, 路径);
    #[cfg(unix)]
    目录.remove_file(路径)
}

struct 活动文件 {
    数据: PathBuf,
    标记: PathBuf,
    发布锁: Option<File>,
    _写入权: File,
    私有目录: Dir,
    轮次: String,
}

impl 活动文件 {
    fn 打开(配置域: &Path, 会话: &str, 轮次: &str) -> io::Result<Self> {
        let 目录 = 核验本机活动目录(配置域, true)?;
        let (数据, 锁) = 活动路径(会话);
        let 锁选项 = 活动文件选项()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .clone();
        let 写入权 = 目录.open_with(锁, &锁选项)?.into_std();
        写入权.try_lock().map_err(io::Error::from)?;
        match 删除活动文件(&目录, &数据) {
            Ok(()) => {}
            Err(错误) if 错误.kind() == io::ErrorKind::NotFound => {}
            Err(错误) => return Err(错误),
        }
        let 标记 = 发布锁路径(&数据, 轮次);
        let 文件 = 目录.open_with(&标记, &锁选项)?.into_std();
        文件.try_lock().map_err(io::Error::from)?;
        Ok(Self {
            数据,
            标记,
            发布锁: Some(文件),
            _写入权: 写入权,
            私有目录: 目录,
            轮次: 轮次.to_owned(),
        })
    }

    fn 发布(&self, 内容: &Value) -> io::Result<()> {
        let 字节 = serde_json::to_vec(内容)?;
        let 游标 = 内容
            .pointer("/page/nextCursor")
            .and_then(Value::as_u64)
            .ok_or(io::ErrorKind::InvalidData)?;
        let 头 = if 内容["runtimeSelection"].is_object() {
            // A leading plus is accepted by older u64 cursor readers.
            format!("{} +{游标}\n", self.轮次)
        } else {
            format!("{} {游标}\n", self.轮次)
        };
        if 头.len() as u64 > 投影头上限 || (头.len() + 字节.len()) as u64 > 本机活动字节上限
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut 随机 = [0; 16];
        getrandom::fill(&mut 随机)
            .map_err(|错误| io::Error::other(format!("无法生成活动暂存文件名：{错误}")))?;
        let 临时 = self
            .数据
            .with_extension(format!("{}.tmp", uuid::Uuid::from_bytes(随机)));
        #[cfg(windows)]
        return twinny_win_process::发布目录内文件(
            &self.私有目录,
            &临时,
            &self.数据,
            &[头.as_bytes(), &字节],
        );
        #[cfg(unix)]
        {
            let 保存 = (|| {
                let mut 文件 = self
                    .私有目录
                    .open_with(&临时, 活动文件选项().write(true).create_new(true))?
                    .into_std();
                文件.write_all(头.as_bytes())?;
                文件.write_all(&字节)?;
                drop(文件);
                self.私有目录.rename(&临时, &self.私有目录, &self.数据)
            })();
            if 保存.is_err() {
                let _ = self.私有目录.remove_file(&临时);
            }
            保存
        }
    }
}

impl Drop for 活动文件 {
    fn drop(&mut self) {
        let _ = 删除活动文件(&self.私有目录, &self.数据);
        if let Some(文件) = self.发布锁.take() {
            let _ = 文件.unlock();
            drop(文件);
        }
        let _ = 删除活动文件(&self.私有目录, &self.标记);
        let _ = self._写入权.unlock();
    }
}

pub(crate) async fn 推送本机活动(
    配置域: PathBuf,
    会话: String,
    轮次: String,
    mut 待保存: watch::Receiver<Option<Value>>,
) -> io::Result<()> {
    let 截止 = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut 文件 = loop {
        if 待保存.has_changed().is_err() {
            return Ok(());
        }
        let (配置域, 会话, 轮次) = (配置域.clone(), 会话.clone(), 轮次.clone());
        match tokio::task::spawn_blocking(move || 活动文件::打开(&配置域, &会话, &轮次))
            .await
            .map_err(io::Error::other)?
        {
            Ok(文件) => break 文件,
            Err(错误)
                if 错误.kind() == io::ErrorKind::WouldBlock
                    && tokio::time::Instant::now() < 截止 =>
            {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            Err(错误) => return Err(错误),
        }
    };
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

#[derive(Debug, Serialize)]
#[serde(tag = "state", content = "snapshot", rename_all = "camelCase")]
pub enum 本机活动读取 {
    #[serde(rename = "absent")]
    无活动,
    #[serde(rename = "unchanged")]
    无变化,
    #[serde(rename = "updated")]
    有更新(Value),
}

/// 按客户端已读的轮次及游标核对文件头。未改动时只读取头并确认发布者仍在。
pub fn 读取本机活动(
    配置域: &Path,
    会话: &str,
    已见轮次: Option<&str>,
    已见游标: u64,
    已见核实组合: bool,
) -> io::Result<本机活动读取> {
    let 会话 = 规范会话标识(会话).map_err(|_| io::ErrorKind::InvalidInput)?;
    let 目录 = match 核验本机活动目录(配置域, false) {
        Ok(结果) => 结果,
        Err(错误) if 错误.kind() == io::ErrorKind::NotFound => return Ok(本机活动读取::无活动),
        Err(错误) => return Err(错误),
    };
    let (数据, _) = 活动路径(&会话);
    let 文件 = match 目录.open_with(&数据, 活动文件选项().read(true)) {
        Ok(文件) => 文件.into_std(),
        Err(错误) if 错误.kind() == io::ErrorKind::NotFound => return Ok(本机活动读取::无活动),
        Err(错误) => return Err(错误),
    };
    let 属性 = 文件.metadata()?;
    if !属性.is_file() || 属性.len() > 本机活动字节上限 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if 属性.uid() != nix::unistd::geteuid().as_raw() || 属性.mode() & 0o077 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    #[cfg(windows)]
    twinny_win_process::核验设备存储权限(&文件)?;
    let mut 输入 = BufReader::with_capacity(投影头上限 as usize, 文件);
    let mut 头 = String::new();
    let 已读 = (&mut 输入).take(投影头上限).read_line(&mut 头)?;
    let (轮次, 游标, 核实组合) = 头
        .strip_suffix('\n')
        .and_then(|值| 值.split_once(' '))
        .and_then(|(轮次, 游标)| {
            游标
                .parse::<u64>()
                .ok()
                .map(|数值| (轮次, 数值, 游标.starts_with('+')))
        })
        .filter(|(轮次, _, _)| 合法轮次(轮次))
        .ok_or(io::ErrorKind::InvalidData)?;
    let 标记 = 发布锁路径(&数据, 轮次);
    let 文件 = match 目录.open_with(标记, 活动文件选项().read(true).write(true)) {
        Ok(文件) => 文件.into_std(),
        Err(错误) if 错误.kind() == io::ErrorKind::NotFound => return Ok(本机活动读取::无活动),
        Err(错误) => return Err(错误),
    };
    match 文件.try_lock() {
        Ok(()) => return Ok(本机活动读取::无活动),
        Err(TryLockError::WouldBlock) => {}
        Err(错误) => return Err(错误.into()),
    }
    if 已见轮次 == Some(轮次) && 已见游标 == 游标 && 已见核实组合 == 核实组合
    {
        return Ok(本机活动读取::无变化);
    }
    let mut 字节 = Vec::new();
    let 剩余上限 = 本机活动字节上限 - 已读 as u64;
    输入.take(剩余上限 + 1).read_to_end(&mut 字节)?;
    if 字节.len() as u64 > 剩余上限 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut 快照: Value = serde_json::from_slice(&字节)?;
    let 页 = &快照["page"];
    let 首游标 = 页.pointer("/events/0/cursor").and_then(Value::as_u64);
    if 快照["sessionId"] != 会话
        || 快照["turnId"] != 轮次
        || 页["nextCursor"] != 游标
        || (核实组合 && !快照["runtimeSelection"].is_object())
        || !校验事件页(页, 首游标.unwrap_or(1).saturating_sub(1), 本机活动保留数)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if 已见轮次 == Some(轮次)
        && 已见游标 == 游标
        && 快照["runtimeSelection"].is_object() == 已见核实组合
    {
        return Ok(本机活动读取::无变化);
    }
    let 连续游标 = if 已见轮次 == Some(轮次) {
        已见游标
    } else {
        0
    };
    快照["page"]["lost"] =
        serde_json::json!(首游标.unwrap_or_default() > 连续游标.saturating_add(1));
    if let Some(事件) = 快照["page"]["events"].as_array_mut() {
        事件.retain(|项| 项["cursor"].as_u64().is_some_and(|值| 值 > 连续游标));
    }
    Ok(本机活动读取::有更新(快照))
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
    #[serde(skip_serializing_if = "Option::is_none")]
    operation: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<&'static str>,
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
                let 分类 = if kind.starts_with("command") {
                    命令分类(item, 命令摘要(item).as_deref())
                } else {
                    None
                };
                // A command's local summary can contain filenames or arguments.
                // The LAN projection carries only the fixed operation classification.
                let (text, truncated) = preview(label);
                let 退出码 = if kind == "commandFinished" {
                    item["exitCode"]
                        .as_i64()
                        .and_then(|值| i32::try_from(值).ok())
                } else {
                    None
                };
                let 事件 = self.add(kind, Some(id), text, truncated, 退出码);
                事件.operation = 分类;
                事件.status = match item["status"].as_str() {
                    Some("completed") => Some("completed"),
                    Some("failed") => Some("failed"),
                    Some("declined") => Some("declined"),
                    _ => None,
                };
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
    ) -> &mut Event {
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
            operation: None,
            status: None,
        });
        self.events.back_mut().expect("just appended activity")
    }

    pub(crate) fn 本机快照(
        &self,
        会话: &str,
        轮次: &str,
        已发送: &mut (u64, bool),
        已核实: bool,
    ) -> Option<Value> {
        if *已发送 == (self.cursor, 已核实) {
            return None;
        }
        *已发送 = (self.cursor, 已核实);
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

fn 校验事件页(活动页: &Value, 此前游标: u64, 上限: usize) -> bool {
    let (Some(events), Some(next), Some(lost), Some(more)) = (
        活动页["events"].as_array(),
        活动页["nextCursor"].as_u64(),
        活动页["lost"].as_bool(),
        活动页["hasMore"].as_bool(),
    ) else {
        return false;
    };
    if events.len() > 上限 || (events.is_empty() && (lost || more)) {
        return false;
    }
    let mut cursor = 此前游标;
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
            || event.get("operation").is_some_and(|值| {
                !matches!(
                    值.as_str(),
                    Some("read" | "searchCode" | "listFiles" | "test")
                ) || !matches!(
                    event["kind"].as_str(),
                    Some("commandStarted" | "commandFinished")
                )
            })
            || event
                .get("status")
                .is_some_and(|值| !matches!(值.as_str(), Some("completed" | "failed" | "declined")))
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
    use std::fs;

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
        let mut 已发送 = (0, false);
        let 快照 = 活动.本机快照(会话, 轮次, &mut 已发送, false).unwrap();
        assert!(活动.本机快照(会话, 轮次, &mut 已发送, false).is_none());
        let 文件 = 活动文件::打开(&根, 会话, 轮次).unwrap();
        let 前次暂存 = 根.join(本机活动目录).join(
            文件
                .数据
                .with_extension(format!("{}.tmp", std::process::id())),
        );
        fs::write(&前次暂存, b"incomplete").unwrap();
        文件.发布(&快照).unwrap();
        文件.发布(&快照).unwrap();
        assert_eq!(fs::read(前次暂存).unwrap(), b"incomplete");
        let 本机活动读取::有更新(读回) = 读取本机活动(&根, 会话, None, 0, false).unwrap()
        else {
            panic!("活动发布后应能读取");
        };
        assert_eq!(读回["turnId"], 轮次);
        assert_eq!(
            读回["page"]["events"].as_array().unwrap().len(),
            本机活动保留数
        );
        assert_eq!(读回["page"]["events"][0]["cursor"], 5);
        assert_eq!(读回["page"]["nextCursor"], 100);
        assert_eq!(读回["page"]["lost"], true);
        assert!(matches!(
            读取本机活动(&根, 会话, Some(轮次), 100, false).unwrap(),
            本机活动读取::无变化
        ));
        let 本机活动读取::有更新(增量) = 读取本机活动(&根, 会话, Some(轮次), 99, false).unwrap()
        else {
            panic!("应返回游标之后的事件");
        };
        assert_eq!(增量["page"]["events"].as_array().unwrap().len(), 1);
        assert_eq!(增量["page"]["lost"], false);
        let mut 设置更新 = 活动.本机快照(会话, 轮次, &mut 已发送, true).unwrap();
        设置更新["runtimeSelection"] =
            serde_json::json!({"provider":"custom","model":"model","reasoningEffort":"xhigh"});
        文件.发布(&设置更新).unwrap();
        let 本机活动读取::有更新(设置更新) =
            读取本机活动(&根, 会话, Some(轮次), 100, false).unwrap()
        else {
            panic!("模型设置更新不能等待新活动");
        };
        assert_eq!(设置更新["runtimeSelection"]["reasoningEffort"], "xhigh");
        assert_eq!(设置更新["page"]["events"], serde_json::json!([]));
        assert!(matches!(
            读取本机活动(&根, 会话, Some(轮次), 100, true).unwrap(),
            本机活动读取::无变化
        ));
        文件.发布(&快照).unwrap();
        assert!(matches!(
            读取本机活动(&根, 其他, None, 0, false).unwrap(),
            本机活动读取::无活动
        ));

        let 数据路径 = 根.join(本机活动目录).join(&文件.数据);
        let 残留内容 = fs::read(&数据路径).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            assert_eq!(fs::metadata(&数据路径).unwrap().mode() & 0o777, 0o600);
            let 目录 = 根.join(本机活动目录);
            fs::set_permissions(&目录, fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(
                读取本机活动(&根, 会话, None, 0, false).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
            fs::set_permissions(&目录, fs::Permissions::from_mode(0o700)).unwrap();

            let 原目录 = 根.join("original-activity");
            fs::rename(&目录, &原目录).unwrap();
            核验本机活动目录(&根, true).unwrap();
            文件.发布(&快照).unwrap();
            assert!(原目录.join(&文件.数据).is_file());
            assert!(fs::read_dir(&目录).unwrap().next().is_none());
            fs::remove_dir(&目录).unwrap();
            fs::rename(原目录, 目录).unwrap();
        }
        drop(文件);
        assert!(!数据路径.exists());
        let 目录 = 核验本机活动目录(&根, false).unwrap();
        目录
            .open_with(
                活动路径(会话).0,
                活动文件选项().write(true).create_new(true),
            )
            .unwrap()
            .write_all(&残留内容)
            .unwrap();
        drop(目录);
        assert!(matches!(
            读取本机活动(&根, 会话, Some(轮次), 100, false).unwrap(),
            本机活动读取::无活动
        ));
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
                    "commandActions":[{"type":"read","name":"private.txt","path":"C:/private.txt"}],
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
        assert_eq!(页["events"][1]["operation"], "read");
        assert_eq!(页["events"][1]["text"], "");
        页["events"][0]["exitCode"] = serde_json::json!(0);
        assert!(!valid_page(&页, 0));
    }

    #[tokio::test]
    async fn 后续轮次等待先前发布者释放写锁() {
        let mut 随机 = [0; 16];
        getrandom::fill(&mut 随机).unwrap();
        let 根 = std::env::temp_dir().join(format!(
            "twinny-activity-handoff-{}",
            uuid::Uuid::from_bytes(随机)
        ));
        fs::create_dir(&根).unwrap();
        let 会话 = "019c0000-0000-7000-8000-000000000013";
        let 上一轮 = 活动文件::打开(&根, 会话, "previous").unwrap();
        let (发送, 接收) = watch::channel(None);
        let 任务 = tokio::spawn(推送本机活动(
            根.clone(),
            会话.into(),
            "next".into(),
            接收,
        ));
        发送.send_replace(Some(serde_json::json!({
            "sessionId": 会话, "turnId": "next",
            "page": {"nextCursor": 1, "lost": false, "hasMore": false, "events": [
                {"cursor": 1, "kind": "messageDelta", "itemId": "response", "text": "next", "truncated": false}
            ] }
        })));
        tokio::time::sleep(Duration::from_millis(90)).await;
        assert!(!任务.is_finished());
        drop(上一轮);
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if matches!(
                    读取本机活动(&根, 会话, None, 0, false).unwrap(),
                    本机活动读取::有更新(_)
                ) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap();
        drop(发送);
        tokio::time::timeout(Duration::from_secs(3), 任务)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(
            读取本机活动(&根, 会话, Some("next"), 1, false).unwrap(),
            本机活动读取::无活动
        ));
        fs::remove_dir_all(根).unwrap();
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
