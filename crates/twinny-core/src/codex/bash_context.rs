use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::connection::{Codex连接, 连接错误};

#[derive(Debug, thiserror::Error)]
pub enum 钩子配置错误 {
    #[error(transparent)]
    连接(#[from] 连接错误),
    #[error("Cannot trust Twinny hook: {0}")]
    无效(&'static str),
}

/// 与现有 Bash hook 共用键格式，避免将用户输入直接作为路径。
fn 上下文键(组成: &[&str]) -> String {
    let 编码 = serde_json::to_vec(组成).expect("string array must serialize");
    format!("{:x}", Sha256::digest(编码))
}

fn 引号(值: &str, windows: bool) -> String {
    if windows {
        format!("'{}'", 值.replace('\'', "''"))
    } else {
        format!("'{}'", 值.replace('\'', "'\\''"))
    }
}

fn 非空字符串(值: &Value) -> Option<&str> {
    值.as_str().filter(|值| !值.is_empty())
}

/// 构建官方 App Server 的独立配置参数，并返回用于精确验证的命令。
pub fn 钩子启动配置(
    可执行文件: &Path,
    目录: &Path,
    windows: bool,
) -> Result<(String, Vec<std::ffi::OsString>), &'static str> {
    let 可执行文件 = 可执行文件.to_str().ok_or("hook path is not UTF-8")?;
    let 目录 = 目录.to_str().ok_or("context path is not UTF-8")?;
    if 可执行文件.is_empty() || 目录.is_empty() {
        return Err("hook path is empty");
    }
    let 命令 = format!(
        "{}{} {}",
        if windows { "& " } else { "" },
        引号(可执行文件, windows),
        引号(目录, windows)
    );
    let 编码 = serde_json::to_string(&命令).map_err(|_| "invalid hook command")?;
    let 配置 = format!(
        "hooks.PreToolUse=[{{matcher=\"^Bash$\",hooks=[{{type=\"command\",command={编码},timeout=10,onFailure=\"block\"}}]}}]"
    );
    Ok((命令, vec!["features.hooks=true".into(), 配置.into()]))
}

/// 只信任启动参数注入的唯一匹配钩子，不影响用户配置的其他钩子。
pub fn 钩子信任配置(响应: &Value, 命令: &str) -> Result<Value, &'static str> {
    let 数据 = 响应["data"]
        .as_array()
        .ok_or("invalid hooks/list response")?;
    let mut 匹配 = Vec::new();
    for 项 in 数据 {
        let 钩子 = 项["hooks"]
            .as_array()
            .ok_or("invalid hooks/list response")?;
        匹配.extend(钩子.iter().filter(|钩子| {
            钩子["command"] == 命令
                && 钩子["source"] == "sessionFlags"
                && 钩子["matcher"] == "^Bash$"
                && 钩子["enabled"] == true
        }));
    }
    if 匹配.len() != 1 {
        return Err("expected one enabled Twinny hook");
    }
    let 键 = 非空字符串(&匹配[0]["key"]).ok_or("missing hook key")?;
    let 摘要 = 非空字符串(&匹配[0]["currentHash"]).ok_or("missing hook hash")?;
    Ok(json!({"hooks.state": {键: {"trusted_hash": 摘要}}}))
}

/// 使用上游当前工作目录的元数据建立单个钩子的信任配置。
pub async fn 查询钩子信任(
    连接: &Codex连接,
    目录: &Path,
    命令: &str,
) -> Result<Value, 钩子配置错误> {
    let 目录 = 目录
        .to_str()
        .filter(|值| !值.is_empty())
        .ok_or(钩子配置错误::无效("invalid working directory"))?;
    let 有效配置 = 连接.请求("config/read", json!({"cwd": 目录})).await?;
    校验失败策略(&有效配置, 命令).map_err(钩子配置错误::无效)?;
    let 响应 = 连接.请求("hooks/list", json!({"cwds": [目录]})).await?;
    钩子信任配置(&响应, 命令).map_err(钩子配置错误::无效)
}

fn 校验失败策略(配置: &Value, 命令: &str) -> Result<(), &'static str> {
    let 组 = 配置
        .pointer("/config/hooks/PreToolUse")
        .and_then(Value::as_array)
        .ok_or("missing effective PreToolUse configuration")?;
    let 匹配: Vec<_> = 组
        .iter()
        .filter(|组| 组["matcher"] == "^Bash$")
        .filter_map(|组| 组["hooks"].as_array())
        .flatten()
        .filter(|钩子| 钩子["type"] == "command" && 钩子["command"] == 命令)
        .collect();
    if 匹配.len() != 1 || 匹配[0]["onFailure"] != "block" || 匹配[0]["async"] == true {
        return Err("Twinny hook must block on failure and run synchronously");
    }
    Ok(())
}

#[derive(Default)]
struct 上下文状态 {
    活动线程: HashMap<String, usize>,
    已登记轮次: HashSet<(String, String)>,
    清理失败线程: HashSet<String>,
}

struct 上下文内部 {
    目录: tempfile::TempDir,
    状态: Mutex<上下文状态>,
}

/// 每个 App Server 使用独立目录；活动守卫延长目录的生命周期。
#[derive(Clone)]
pub struct Bash上下文(Arc<上下文内部>);

pub struct 轮次上下文守卫 {
    内部: Arc<上下文内部>,
    线程: String,
    用户: String,
    轮次: HashSet<String>,
    已结束: bool,
}

fn 状态错误() -> io::Error {
    io::Error::other("Bash context state is poisoned")
}

impl Bash上下文 {
    pub fn 新建() -> io::Result<Self> {
        Ok(Self(Arc::new(上下文内部 {
            目录: tempfile::Builder::new()
                .prefix("twinny-bash-context-")
                .tempdir()?,
            状态: Mutex::new(上下文状态::default()),
        })))
    }

    pub fn 目录(&self) -> &Path {
        self.0.目录.path()
    }

    /// 必须在发送 turn/start 之前登记，避免 hook 先于 turn/started 执行。
    pub fn 开始(&self, 线程: &str, 用户: &str) -> io::Result<轮次上下文守卫> {
        if 线程.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "empty thread ID",
            ));
        }
        let mut 状态 = self.0.状态.lock().map_err(|_| 状态错误())?;
        if 状态.清理失败线程.contains(线程) {
            return Err(io::Error::other("thread context cleanup failed"));
        }
        let 计数 = 状态.活动线程.entry(线程.to_owned()).or_default();
        if *计数 == 0 {
            let (_, 标记) = 上下文路径(self.目录(), 线程, "");
            if let Err(错误) = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(标记)
            {
                状态.活动线程.remove(线程);
                return Err(错误);
            }
        }
        *计数 += 1;
        Ok(轮次上下文守卫 {
            内部: self.0.clone(),
            线程: 线程.into(),
            用户: 用户.into(),
            轮次: HashSet::new(),
            已结束: false,
        })
    }
}

impl 轮次上下文守卫 {
    /// 仅登记调用方已根据官方响应或权威状态确认归属的轮次。
    pub fn 处理通知(&mut self, 通知: &Value, 预期轮次: &str) -> io::Result<bool> {
        if 预期轮次.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "empty expected turn ID",
            ));
        }
        if 通知["method"] != "turn/started" {
            return Ok(false);
        }
        let 参数 = &通知["params"];
        if 参数["threadId"].as_str() != Some(self.线程.as_str()) {
            return Ok(false);
        }
        let 轮次 = 非空字符串(&参数["turn"]["id"])
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing turn ID"))?;
        if 轮次 != 预期轮次 {
            return Ok(false);
        }
        self.登记轮次(轮次)?;
        Ok(true)
    }

    /// 重复事件对同一守卫幂等；不同守卫不得争用同一个上游轮次。
    pub fn 登记轮次(&mut self, 轮次: &str) -> io::Result<()> {
        if self.已结束 || 轮次.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid turn ID",
            ));
        }
        let mut 状态 = self.内部.状态.lock().map_err(|_| 状态错误())?;
        if self.轮次.contains(轮次) {
            return Ok(());
        }
        let 键 = (self.线程.clone(), 轮次.to_owned());
        if 状态.已登记轮次.contains(&键) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "turn already registered",
            ));
        }
        let (文件, _) = 上下文路径(self.内部.目录.path(), &self.线程, 轮次);
        let mut 临时 = tempfile::NamedTempFile::new_in(self.内部.目录.path())?;
        serde_json::to_writer(&mut 临时, &json!({"triggerOpenId":self.用户}))
            .map_err(io::Error::other)?;
        临时.flush()?;
        临时.persist_noclobber(文件).map_err(|错误| 错误.error)?;
        状态.已登记轮次.insert(键);
        self.轮次.insert(轮次.to_owned());
        Ok(())
    }

    /// 显式结束以便调用方处理清理失败；失败时保留活动标记，避免错误继承身份。
    pub fn 结束(mut self) -> io::Result<()> {
        self.清理()
    }

    fn 清理(&mut self) -> io::Result<()> {
        if self.已结束 {
            return Ok(());
        }
        let mut 状态 = self.内部.状态.lock().map_err(|_| 状态错误())?;
        let mut 失败 = None;
        for 轮次 in &self.轮次 {
            let (文件, _) = 上下文路径(self.内部.目录.path(), &self.线程, 轮次);
            if let Err(错误) = std::fs::remove_file(文件)
                && 错误.kind() != io::ErrorKind::NotFound
            {
                失败 = Some(错误);
            }
            状态.已登记轮次.remove(&(self.线程.clone(), 轮次.clone()));
        }
        if 失败.is_some() {
            状态.清理失败线程.insert(self.线程.clone());
        }
        let 清理失败 = 状态.清理失败线程.contains(&self.线程);
        if let Some(计数) = 状态.活动线程.get_mut(&self.线程) {
            *计数 -= 1;
            if *计数 == 0 {
                状态.活动线程.remove(&self.线程);
                if !清理失败 {
                    let (_, 标记) = 上下文路径(self.内部.目录.path(), &self.线程, "");
                    if let Err(错误) = std::fs::remove_file(标记)
                        && 错误.kind() != io::ErrorKind::NotFound
                    {
                        状态.清理失败线程.insert(self.线程.clone());
                        失败 = Some(错误);
                    }
                }
            }
        }
        self.已结束 = true;
        失败.map_or(Ok(()), Err)
    }
}

impl Drop for 轮次上下文守卫 {
    fn drop(&mut self) {
        let _ = self.清理();
    }
}

/// 读取精确轮次的身份文件；受管轮次等候文件的时间有限，失败时不沿用其他轮次身份。
async fn 读取触发用户(目录: &Path, 线程: &str, 轮次: &str) -> Result<String, ()> {
    if !std::fs::metadata(目录).map_err(|_| ())?.is_dir() {
        return Err(());
    }
    let 文件 = 目录.join(format!("{}.json", 上下文键(&[线程, 轮次])));
    let 标记 = 目录.join(format!("{}.active", 上下文键(&[线程])));
    let 截止 = Instant::now() + Duration::from_secs(5);
    loop {
        match std::fs::read(&文件) {
            Ok(内容) => {
                let 数据: Value = serde_json::from_slice(&内容).map_err(|_| ())?;
                return 数据["triggerOpenId"].as_str().map(str::to_owned).ok_or(());
            }
            Err(错误) if 错误.kind() == std::io::ErrorKind::NotFound => {
                match std::fs::metadata(&标记) {
                    Ok(_) => {}
                    Err(错误) if 错误.kind() == std::io::ErrorKind::NotFound => {
                        return Ok(String::new());
                    }
                    Err(_) => return Err(()),
                }
                if Instant::now() >= 截止 {
                    return Err(());
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Err(_) => return Err(()),
        }
    }
}

/// 返回官方 hook 响应；非 Bash 事件不产生输出，身份无法确认时明确拒绝。
pub async fn 处理钩子(目录: &Path, 事件: &Value, windows: bool) -> Option<Value> {
    match 事件.get("tool_name").and_then(Value::as_str) {
        Some("Bash") => {}
        Some(名称) if !名称.is_empty() => return None,
        _ => {
            return Some(
                json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"Twinny Bash context unavailable"}}),
            );
        }
    }
    // 上游事件没有提供执行 Shell；Windows 不能安全地假定 PowerShell 或 Bash。
    if windows {
        return Some(
            json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"Twinny cannot verify the Windows execution shell"}}),
        );
    }
    let 结果 = async {
        let 线程 = 非空字符串(
            事件
                .get("agent_id")
                .filter(|值| !值.is_null())
                .unwrap_or(&事件["session_id"]),
        )
        .ok_or(())?;
        let 轮次 = 非空字符串(&事件["turn_id"]).ok_or(())?;
        let 命令 = 事件
            .pointer("/tool_input/command")
            .and_then(Value::as_str)
            .ok_or(())?;
        let 用户 = 读取触发用户(目录, 线程, 轮次).await?;
        let 设置 = [
            ("TWINNY_THREAD_ID", 线程),
            ("TWINNY_TURN_ID", 轮次),
            ("TWINNY_TRIGGER_OPEN_ID", 用户.as_str()),
        ];
        let 前缀 = 设置
            .into_iter()
            .map(|(名称, 值)| format!("export {名称}={};", 引号(值, false)))
            .collect::<Vec<_>>()
            .join("\n");
        Ok::<_, ()>(format!("{前缀}\n{命令}"))
    }
    .await;
    Some(match 结果 {
        Ok(命令) => {
            json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow","updatedInput":{"command":命令}}})
        }
        Err(()) => {
            json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"Twinny Bash context unavailable"}})
        }
    })
}

/// 返回受管轮次和活动标记路径，供上下文管理器原子写入。
pub fn 上下文路径(目录: &Path, 线程: &str, 轮次: &str) -> (PathBuf, PathBuf) {
    (
        目录.join(format!("{}.json", 上下文键(&[线程, 轮次]))),
        目录.join(format!("{}.active", 上下文键(&[线程]))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn 活动守卫按线程和轮次隔离并清理() {
        let 上下文 = Bash上下文::新建().unwrap();
        let mut 甲 = 上下文.开始("thread", "user-a").unwrap();
        let mut 乙 = 上下文.开始("thread", "user-b").unwrap();
        甲.登记轮次("one").unwrap();
        甲.登记轮次("one").unwrap();
        assert_eq!(
            乙.登记轮次("one").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        乙.登记轮次("two").unwrap();
        assert_eq!(
            读取触发用户(上下文.目录(), "thread", "one").await.unwrap(),
            "user-a"
        );
        assert_eq!(
            读取触发用户(上下文.目录(), "thread", "two").await.unwrap(),
            "user-b"
        );
        let (甲文件, 标记) = 上下文路径(上下文.目录(), "thread", "one");
        let (乙文件, _) = 上下文路径(上下文.目录(), "thread", "two");
        甲.结束().unwrap();
        assert!(!甲文件.exists());
        assert!(标记.exists());
        乙.结束().unwrap();
        assert!(!乙文件.exists());
        assert!(!标记.exists());
    }

    #[test]
    fn 通知只登记对应线程的官方轮次() {
        let 上下文 = Bash上下文::新建().unwrap();
        let mut 守卫 = 上下文.开始("thread-a", "user-a").unwrap();
        let 事件 = |方法: &str, 线程: &str, 轮次: &str| json!({"method": 方法, "params": {"threadId": 线程, "turn": {"id": 轮次}}});
        assert!(
            !守卫
                .处理通知(&事件("turn/started", "thread-b", "other"), "one")
                .unwrap()
        );
        assert!(
            !守卫
                .处理通知(&事件("turn/completed", "thread-a", "done"), "one")
                .unwrap()
        );
        assert!(
            守卫
                .处理通知(&事件("turn/started", "thread-a", "one"), "one")
                .unwrap()
        );
        assert!(
            守卫
                .处理通知(&事件("turn/started", "thread-a", "one"), "one")
                .unwrap()
        );
        assert!(
            守卫
                .处理通知(&事件("turn/started", "thread-a", ""), "one")
                .is_err()
        );
        let (正确, _) = 上下文路径(上下文.目录(), "thread-a", "one");
        let (其他, _) = 上下文路径(上下文.目录(), "thread-b", "other");
        assert!(正确.exists());
        assert!(!其他.exists());
        守卫.结束().unwrap();
    }

    #[tokio::test]
    async fn 通知必须匹配已确认轮次且不能覆盖其他守卫() {
        let 上下文 = Bash上下文::新建().unwrap();
        let mut 甲 = 上下文.开始("thread", "user-a").unwrap();
        let mut 乙 = 上下文.开始("thread", "user-b").unwrap();
        let 通知 =
            json!({"method":"turn/started","params":{"threadId":"thread","turn":{"id":"turn"}}});
        assert!(!甲.处理通知(&通知, "other").unwrap());
        let (文件, _) = 上下文路径(上下文.目录(), "thread", "turn");
        assert!(!文件.exists());
        assert!(乙.处理通知(&通知, "turn").unwrap());
        assert!(甲.处理通知(&通知, "turn").is_err());
        assert_eq!(
            读取触发用户(上下文.目录(), "thread", "turn").await.unwrap(),
            "user-b"
        );
        乙.结束().unwrap();
        assert!(!甲.处理通知(&通知, "next").unwrap());
        assert!(!文件.exists());
        甲.结束().unwrap();
    }

    #[test]
    fn 清理失败后线程不能重新登记或删除活动标记() {
        let 上下文 = Bash上下文::新建().unwrap();
        let mut 甲 = 上下文.开始("thread", "user-a").unwrap();
        let 乙 = 上下文.开始("thread", "user-b").unwrap();
        甲.登记轮次("one").unwrap();
        let (文件, 标记) = 上下文路径(上下文.目录(), "thread", "one");
        std::fs::remove_file(&文件).unwrap();
        std::fs::create_dir(&文件).unwrap();
        assert!(甲.结束().is_err());
        assert!(上下文.开始("thread", "user-c").is_err());
        乙.结束().unwrap();
        assert!(标记.exists());
        assert!(上下文.开始("thread", "user-c").is_err());
    }

    #[test]
    fn 钩子启动命令安全引用路径() {
        let (命令, 配置) = 钩子启动配置(Path::new("a'b"), Path::new("空 格"), true).unwrap();
        assert_eq!(命令, "& 'a''b' '空 格'");
        assert!(配置[1].to_string_lossy().contains("a''b"));
        assert!(配置[1].to_string_lossy().contains("onFailure=\"block\""));
        let (命令, _) = 钩子启动配置(Path::new("a'b"), Path::new("空 格"), false).unwrap();
        assert_eq!(命令, "'a'\\''b' '空 格'");
        assert!(钩子启动配置(Path::new(""), Path::new("x"), false).is_err());
    }

    #[test]
    fn 只接受唯一同步且失败时阻断的有效配置() {
        let 配置 = json!({"config":{"hooks":{"PreToolUse":[{"matcher":"^Bash$","hooks":[{"type":"command","command":"target","onFailure":"block"}]}]}}});
        assert!(校验失败策略(&配置, "target").is_ok());
        for 失败值 in [json!(null), json!("continue")] {
            let mut 修改 = 配置.clone();
            修改["config"]["hooks"]["PreToolUse"][0]["hooks"][0]["onFailure"] = 失败值;
            assert!(校验失败策略(&修改, "target").is_err());
        }
        let mut 异步 = 配置.clone();
        异步["config"]["hooks"]["PreToolUse"][0]["hooks"][0]["async"] = json!(true);
        assert!(校验失败策略(&异步, "target").is_err());
        let mut 重复 = 配置.clone();
        let 钩子 = 重复["config"]["hooks"]["PreToolUse"][0]["hooks"][0].clone();
        重复["config"]["hooks"]["PreToolUse"][0]["hooks"]
            .as_array_mut()
            .unwrap()
            .push(钩子);
        assert!(校验失败策略(&重复, "target").is_err());
        assert!(校验失败策略(&json!({}), "target").is_err());
    }

    #[test]
    fn 只信任唯一已启用的会话钩子() {
        let 钩子 = json!({"key":"twinny","currentHash":"sha256:abc","command":"target","source":"sessionFlags","matcher":"^Bash$","enabled":true});
        let 响应 = json!({"data":[{"hooks":[钩子.clone(), {"key":"other","command":"other","source":"sessionFlags","matcher":"^Bash$","enabled":true}]}]});
        assert_eq!(
            钩子信任配置(&响应, "target").unwrap(),
            json!({"hooks.state":{"twinny":{"trusted_hash":"sha256:abc"}}})
        );
        assert!(钩子信任配置(&json!({"data":[{"hooks":[钩子.clone(), 钩子]}]}), "target").is_err());
        assert!(钩子信任配置(&json!({"data":[{"hooks":[{"command":"target","source":"sessionFlags","matcher":"^Bash$","enabled":true}]}]}), "target").is_err());
        assert!(钩子信任配置(&json!({"data":[{}]}), "target").is_err());
    }

    #[tokio::test]
    async fn 精确轮次与子代理身份隔离且引用不执行内容() {
        let 目录 = tempfile::tempdir().unwrap();
        let (文件, _) = 上下文路径(目录.path(), "parent", "turn");
        std::fs::write(文件, r#"{"triggerOpenId":"ou_'$(evil)"}"#).unwrap();
        let 事件 = json!({"tool_name":"Bash","session_id":"parent","turn_id":"turn","tool_input":{"command":"echo ok"}});
        let 响应 = 处理钩子(目录.path(), &事件, false).await.unwrap();
        let 命令 = 响应
            .pointer("/hookSpecificOutput/updatedInput/command")
            .unwrap()
            .as_str()
            .unwrap();
        assert!(命令.contains("export TWINNY_TRIGGER_OPEN_ID='ou_'\\''$(evil)';"));
        let 子代理 = json!({"tool_name":"Bash","session_id":"parent","agent_id":"child","turn_id":"turn","tool_input":{"command":"echo ok"}});
        let 响应 = 处理钩子(目录.path(), &子代理, false).await.unwrap();
        let 命令 = 响应
            .pointer("/hookSpecificOutput/updatedInput/command")
            .unwrap()
            .as_str()
            .unwrap();
        assert!(命令.contains("export TWINNY_THREAD_ID='child';"));
        assert!(命令.contains("export TWINNY_TRIGGER_OPEN_ID='';"));
    }

    #[tokio::test]
    async fn 无法确认_windows_shell_时拒绝执行() {
        let 目录 = tempfile::tempdir().unwrap();
        let 无效 =
            json!({"tool_name":"Bash","session_id":"parent","tool_input":{"command":"echo ok"}});
        let 响应 = 处理钩子(目录.path(), &无效, true).await.unwrap();
        assert_eq!(响应["hookSpecificOutput"]["permissionDecision"], "deny");
        let 事件 = json!({"tool_name":"Bash","session_id":"a'b","turn_id":"turn","tool_input":{"command":"echo ok"}});
        let 响应 = 处理钩子(目录.path(), &事件, true).await.unwrap();
        assert_eq!(响应["hookSpecificOutput"]["permissionDecision"], "deny");
        assert!(响应.pointer("/hookSpecificOutput/updatedInput").is_none());
    }

    #[tokio::test]
    async fn 活动轮次等待精确身份且损坏文件会拒绝() {
        let 目录 = tempfile::tempdir().unwrap();
        let (文件, 标记) = 上下文路径(目录.path(), "thread", "turn");
        std::fs::write(&标记, "").unwrap();
        let 待写入 = 文件.clone();
        let 写入 = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(75)).await;
            std::fs::write(待写入, r#"{"triggerOpenId":"ou_new"}"#).unwrap();
        });
        let 事件 = json!({"tool_name":"Bash","session_id":"thread","turn_id":"turn","tool_input":{"command":"echo ok"}});
        let 响应 = 处理钩子(目录.path(), &事件, false).await.unwrap();
        写入.await.unwrap();
        assert!(
            响应
                .pointer("/hookSpecificOutput/updatedInput/command")
                .unwrap()
                .as_str()
                .unwrap()
                .contains("TWINNY_TRIGGER_OPEN_ID='ou_new'")
        );
        std::fs::write(文件, "{").unwrap();
        let 响应 = 处理钩子(目录.path(), &事件, false).await.unwrap();
        assert_eq!(响应["hookSpecificOutput"]["permissionDecision"], "deny");
        let 响应 = 处理钩子(&目录.path().join("missing"), &事件, false)
            .await
            .unwrap();
        assert_eq!(响应["hookSpecificOutput"]["permissionDecision"], "deny");
    }
}
