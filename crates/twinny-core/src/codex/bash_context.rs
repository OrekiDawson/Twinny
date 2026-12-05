use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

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
            .map(|(名称, 值)| {
                if windows {
                    format!("$env:{名称} = {};", 引号(值, true))
                } else {
                    format!("export {名称}={};", 引号(值, false))
                }
            })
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
    async fn 无效身份拒绝执行并正确引用_windows_值() {
        let 目录 = tempfile::tempdir().unwrap();
        let 无效 =
            json!({"tool_name":"Bash","session_id":"parent","tool_input":{"command":"echo ok"}});
        let 响应 = 处理钩子(目录.path(), &无效, true).await.unwrap();
        assert_eq!(响应["hookSpecificOutput"]["permissionDecision"], "deny");
        let 事件 = json!({"tool_name":"Bash","session_id":"a'b","turn_id":"turn","tool_input":{"command":"echo ok"}});
        let 响应 = 处理钩子(目录.path(), &事件, true).await.unwrap();
        assert!(
            响应
                .pointer("/hookSpecificOutput/updatedInput/command")
                .unwrap()
                .as_str()
                .unwrap()
                .contains("$env:TWINNY_THREAD_ID = 'a''b';")
        );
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
