use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Mutex};
use tokio::sync::oneshot;

const 显示上限: usize = 64 * 1024;

#[derive(Clone, Serialize)]
pub(crate) struct 审批展示 {
    pub request_id: Value,
    pub kind: &'static str,
    pub details: Option<String>,
    pub cwd: Option<String>,
    pub can_accept: bool,
    pub can_decline: bool,
    pub can_cancel: bool,
}

impl 审批展示 {
    pub fn 解析(
        请求: &Value, 聊天: &str, 轮次: &str, 文件预览: Option<&str>
    ) -> Option<Self> {
        let 参数 = 请求.get("params")?;
        if 参数.get("threadId")?.as_str()? != 聊天 || 参数.get("turnId")?.as_str()? != 轮次
        {
            return None;
        }
        let 请求编号 = 请求.get("id")?;
        if !请求编号.as_i64().is_some()
            && !请求编号
                .as_str()
                .is_some_and(|编号| !编号.is_empty() && 编号.len() <= 1024)
        {
            return None;
        }
        let (类型, 详情, 工作目录) = match 请求.get("method")?.as_str()? {
            "item/commandExecution/requestApproval" => {
                if 参数
                    .get("networkApprovalContext")
                    .is_some_and(|值| !值.is_null())
                    || 参数
                        .get("additionalPermissions")
                        .is_some_and(|值| !值.is_null())
                {
                    return None;
                }
                ("command", 可显示(&参数["command"]), 可显示(&参数["cwd"]))
            }
            "item/fileChange/requestApproval" => {
                if 参数.get("grantRoot").is_some_and(|值| !值.is_null()) {
                    return None;
                }
                (
                    "files",
                    文件预览.filter(|预览| !预览.is_empty() && 预览.len() <= 显示上限),
                    None,
                )
            }
            _ => return None,
        };
        let 决策可用 = |名称: &str| match 参数.get("availableDecisions") {
            None | Some(Value::Null) => true,
            Some(值) => 值
                .as_array()
                .is_some_and(|决策| 决策.iter().any(|项| 项.as_str() == Some(名称))),
        };
        let 可批准 =
            详情.is_some() && (类型 != "command" || 工作目录.is_some()) && 决策可用("accept");
        let 可拒绝 = 决策可用("decline");
        let 可取消 = 决策可用("cancel");
        if !可批准 && !可拒绝 && !可取消 {
            return None;
        }
        Some(Self {
            request_id: 请求编号.clone(),
            kind: 类型,
            details: 详情.map(str::to_owned),
            cwd: 工作目录.map(str::to_owned),
            can_accept: 可批准,
            can_decline: 可拒绝,
            can_cancel: 可取消,
        })
    }
}

fn 可显示(值: &Value) -> Option<&str> {
    值.as_str()
        .filter(|文本| !文本.trim().is_empty() && 文本.len() <= 显示上限)
}

pub(crate) fn 文件审批预览(条目: &Value) -> Option<String> {
    if 条目.get("type")?.as_str()? != "fileChange" {
        return None;
    }
    let 变更 = 条目.get("changes")?.as_array()?;
    if 变更.is_empty() || 变更.len() > 32 {
        return None;
    }
    let mut 预览 = String::new();
    for 文件 in 变更 {
        let 路径 = 可显示(文件.get("path")?)?;
        let 差异 = 文件["diff"].as_str()?;
        let 类型 = 文件.pointer("/kind/type").and_then(Value::as_str)?;
        let 新路径 = match 类型 {
            "add" | "delete" => "",
            "update" => match 文件.pointer("/kind/move_path") {
                None | Some(Value::Null) => "",
                Some(值) => 可显示(值)?,
            },
            _ => return None,
        };
        if 预览.len() + 路径.len() + 新路径.len() + 差异.len() + 类型.len() + 9 > 显示上限
        {
            return None;
        }
        预览.push_str(类型);
        预览.push(' ');
        预览.push_str(路径);
        if !新路径.is_empty() {
            预览.push_str(" -> ");
            预览.push_str(新路径);
        }
        预览.push('\n');
        预览.push_str(差异);
        预览.push_str("\n\n");
    }
    Some(预览)
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum 审批决定 {
    Accept,
    Decline,
    Cancel,
}

impl 审批决定 {
    pub fn 回复(self) -> Value {
        json!({"decision": match self { Self::Accept => "accept", Self::Decline => "decline", Self::Cancel => "cancel" }})
    }
}

struct 待审批 {
    轮次: String,
    展示: 审批展示,
    发送: Option<oneshot::Sender<审批决定>>,
}

#[derive(Default)]
pub(crate) struct 桌面审批(Mutex<HashMap<String, 待审批>>);

pub(crate) struct 审批登记<'a> {
    服务: &'a 桌面审批,
    聊天: &'a str,
}

impl Drop for 审批登记<'_> {
    fn drop(&mut self) {
        if let Ok(mut 待处理) = self.服务.0.lock() {
            待处理.remove(self.聊天);
        }
    }
}

impl 桌面审批 {
    pub fn 登记<'a>(
        &'a self,
        聊天: &'a str,
        轮次: &str,
        展示: &审批展示,
    ) -> Result<(审批登记<'a>, oneshot::Receiver<审批决定>), &'static str> {
        let mut 待处理 = self.0.lock().map_err(|_| "approval_unhandled")?;
        let (发送, 接收) = oneshot::channel();
        let std::collections::hash_map::Entry::Vacant(空位) = 待处理.entry(聊天.to_owned())
        else {
            return Err("approval_unhandled");
        };
        空位.insert(待审批 {
            轮次: 轮次.into(),
            展示: 展示.clone(),
            发送: Some(发送),
        });
        Ok((
            审批登记 {
                服务: self, 聊天
            },
            接收,
        ))
    }

    pub fn 决定(
        &self,
        聊天: &str,
        轮次: &str,
        请求: &Value,
        决定: 审批决定,
    ) -> Result<(), &'static str> {
        let mut 待处理 = self.0.lock().map_err(|_| "approval_unavailable")?;
        let 登记 = 待处理
            .get_mut(聊天)
            .filter(|项| 项.轮次 == 轮次 && 项.展示.request_id == *请求)
            .ok_or("approval_unavailable")?;
        let 允许 = match 决定 {
            审批决定::Accept => 登记.展示.can_accept,
            审批决定::Decline => 登记.展示.can_decline,
            审批决定::Cancel => 登记.展示.can_cancel,
        };
        if !允许 {
            return Err("approval_unavailable");
        }
        登记
            .发送
            .take()
            .ok_or("approval_unavailable")?
            .send(决定)
            .map_err(|_| "approval_unavailable")
    }
}

#[tauri::command]
pub(crate) fn respond_to_approval(
    window: tauri::WebviewWindow,
    id: String,
    turn_id: String,
    request_id: Value,
    decision: 审批决定,
    审批: tauri::State<'_, 桌面审批>,
) -> Result<(), &'static str> {
    if window.label() != "main" {
        return Err("approval_unavailable");
    }
    审批.决定(&id, &turn_id, &request_id, decision)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 审批仅允许匹配请求的单次决策() {
        let 请求 = json!({
            "id":"request-1","method":"item/commandExecution/requestApproval",
            "params":{"threadId":"chat","turnId":"turn","itemId":"item",
                "command":"echo fixture","cwd":"C:/fixture","availableDecisions":["decline"]},
        });
        let 展示 = 审批展示::解析(&请求, "chat", "turn", None).unwrap();
        assert!(!展示.can_accept);
        let 服务 = 桌面审批::default();
        let (登记, mut 接收) = 服务.登记("chat", "turn", &展示).unwrap();
        assert!(
            服务
                .决定("chat", "turn", &json!("wrong"), 审批决定::Decline)
                .is_err()
        );
        assert!(
            服务
                .决定("chat", "turn", &展示.request_id, 审批决定::Accept)
                .is_err()
        );
        assert!(接收.try_recv().is_err());
        服务
            .决定("chat", "turn", &展示.request_id, 审批决定::Decline)
            .unwrap();
        assert_eq!(
            接收.try_recv().unwrap().回复(),
            json!({"decision":"decline"})
        );
        assert!(
            服务
                .决定("chat", "turn", &展示.request_id, 审批决定::Decline)
                .is_err()
        );
        drop(登记);
        assert!(
            服务
                .决定("chat", "turn", &展示.request_id, 审批决定::Decline)
                .is_err()
        );
    }
    #[test]
    fn 文件审批预览包含重命名目标并可按引擎取消() {
        let 条目 = json!({"type":"fileChange","changes":[
            {"path":"old.txt","kind":{"type":"update","move_path":"new.txt"},"diff":""}
        ]});
        let 预览 = 文件审批预览(&条目).unwrap();
        assert!(预览.contains("old.txt -> new.txt"));
        let 请求 = json!({
            "id":4,"method":"item/fileChange/requestApproval",
            "params":{"threadId":"chat","turnId":"turn","itemId":"item","availableDecisions":["cancel"]},
        });
        let 展示 = 审批展示::解析(&请求, "chat", "turn", Some(&预览)).unwrap();
        assert!(展示.can_cancel);
        assert!(!展示.can_accept);
        assert!(!展示.can_decline);
        assert_eq!(审批决定::Cancel.回复(), json!({"decision":"cancel"}));
    }
}
