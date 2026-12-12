//! Local discovery through an explicitly selected Codex configuration domain.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    codex::app_server::{AppServerError, AppServerProcess},
    personal_workspace::核验工作目录,
};

const 查询时限: Duration = Duration::from_secs(12);
const 页大小: usize = 20;
const 官方会话来源: &[&str] = &[
    "cli",
    "vscode",
    "exec",
    "appServer",
    "subAgent",
    "subAgentReview",
    "subAgentCompact",
    "subAgentThreadSpawn",
    "subAgentOther",
    "unknown",
];

#[derive(Debug, thiserror::Error)]
pub enum 联络错误 {
    #[error("the local project or Codex profile is unavailable")]
    ScopeUnavailable,
    #[error("the official runtime has not confirmed the requested profile")]
    DomainMismatch,
    #[error("the local session is unavailable in the authorized project")]
    SessionUnavailable,
    #[error("the official runtime does not support this query")]
    运行时不支持此查询,
    #[error("the official runtime did not return usable metadata")]
    RuntimeUnavailable,
    #[error("the local runtime query timed out")]
    TimedOut,
    #[error("the local runtime could not be shut down safely")]
    CleanupUnconfirmed,
    #[cfg(feature = "agent-link-lan")]
    #[error("the new session's durable state could not be confirmed")]
    会话持久化未确认,
}

#[derive(Debug, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct 会话摘要 {
    pub(crate) id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    provider: Option<String>,
    model: Option<String>,
    #[serde(rename = "observation")]
    观测状态: 会话观测,
}

#[derive(Debug, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
enum 会话观测 {
    Stored,
    Idle,
    Active,
    Faulted,
    Unknown,
}

pub enum 本机查询<'a> {
    Device,
    Sessions {
        cursor: Option<&'a str>,
        archived: bool,
    },
    Session {
        id: &'a str,
    },
    Goal {
        id: &'a str,
    },
}

pub struct 项目范围 {
    pub(crate) 工作目录: PathBuf,
    pub(crate) 配置域: PathBuf,
}

/// 由接收设备配置。远端发起设备不能选择、替换或传递供应商凭据。
#[cfg(feature = "agent-link-lan")]
#[derive(Clone, PartialEq, Eq, serde::Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Codex运行组合 {
    provider: String,
    model: String,
    reasoning_effort: String,
}

#[cfg(feature = "agent-link-lan")]
impl Codex运行组合 {
    pub fn 新建(供应商: &str, 模型: &str, 推理强度: &str) -> Result<Self, 联络错误> {
        let 合法标识 = |值: &str| {
            !值.is_empty()
                && 值.len() <= 128
                && 值
                    .bytes()
                    .all(|字符| 字符.is_ascii_alphanumeric() || b"-_./:".contains(&字符))
        };
        if !合法标识(供应商) || !合法标识(模型) || !合法标识(推理强度) {
            return Err(联络错误::RuntimeUnavailable);
        }
        Ok(Self {
            provider: 供应商.to_owned(),
            model: 模型.to_owned(),
            reasoning_effort: 推理强度.to_owned(),
        })
    }

    pub(crate) fn 设置启动参数(&self, 参数: &mut Value) {
        参数["modelProvider"] = json!(self.provider);
        参数["model"] = json!(self.model);
        参数["config"] = json!({"model_reasoning_effort":self.reasoning_effort});
    }

    pub(crate) fn 设置轮次参数(&self, 参数: &mut Value) {
        参数["model"] = json!(self.model);
        参数["effort"] = json!(self.reasoning_effort);
        // The official collaboration settings take precedence over legacy overrides.
        参数["collaborationMode"] = crate::codex::plan_interaction::官方协作模式(
            false,
            &self.model,
            Some(&self.reasoning_effort),
        );
    }

    pub(crate) fn 匹配活动设置(&self, 设置: &Value) -> bool {
        设置["modelProvider"] == self.provider
            && 设置["model"] == self.model
            && 设置["effort"] == self.reasoning_effort
    }
}

impl 项目范围 {
    pub fn 打开(项目: &Path, 配置域: &Path) -> Result<Self, 联络错误> {
        Self::打开并核验(项目, 配置域, 核验工作目录)
    }

    fn 打开并核验(
        项目: &Path,
        配置域: &Path,
        核验目录: impl Fn(&Path) -> std::io::Result<PathBuf>,
    ) -> Result<Self, 联络错误> {
        if 项目.to_str().is_none() || 配置域.to_str().is_none() {
            return Err(联络错误::ScopeUnavailable);
        }
        let 工作目录 = 核验目录(项目).map_err(|_| 联络错误::ScopeUnavailable)?;
        let 配置域 = 核验目录(配置域).map_err(|_| 联络错误::ScopeUnavailable)?;
        if 工作目录.to_str().is_none() || 配置域.to_str().is_none() {
            return Err(联络错误::ScopeUnavailable);
        }
        Ok(Self {
            工作目录, 配置域
        })
    }

    pub async fn 查询(
        &self, 程序: &Path, 查询: 本机查询<'_>
    ) -> Result<Value, 联络错误> {
        let mut 引擎 = AppServerProcess::spawn(程序, &self.工作目录, Some(&self.配置域))
            .await
            .map_err(|_| 联络错误::RuntimeUnavailable)?;
        let 结果 = tokio::time::timeout(查询时限, self.从引擎查询(&mut 引擎, 查询)).await;
        引擎
            .terminate_and_wait()
            .await
            .map_err(|_| 联络错误::CleanupUnconfirmed)?;
        结果.map_err(|_| 联络错误::TimedOut)?
    }

    #[cfg(feature = "agent-link-lan")]
    pub(crate) async fn 查询登记会话(
        &self,
        程序: &Path,
        会话: &[String],
    ) -> Result<Vec<会话摘要>, 联络错误> {
        if 会话.is_empty() {
            return Ok(Vec::new());
        }
        let mut 引擎 = AppServerProcess::spawn(程序, &self.工作目录, Some(&self.配置域))
            .await
            .map_err(|_| 联络错误::RuntimeUnavailable)?;
        let 结果 = tokio::time::timeout(查询时限, async {
            self.初始化并核对域(&mut 引擎).await?;
            let mut 摘要 = Vec::with_capacity(会话.len());
            for (序号, 标识) in 会话.iter().enumerate() {
                match self.读取本项目会话(&mut 引擎, 2 + 序号 as u64, 标识).await {
                    Ok(会话) => 摘要.push(会话),
                    Err(联络错误::SessionUnavailable) => {}
                    Err(错误) => return Err(错误),
                }
            }
            Ok(摘要)
        })
        .await;
        引擎
            .terminate_and_wait()
            .await
            .map_err(|_| 联络错误::CleanupUnconfirmed)?;
        结果.map_err(|_| 联络错误::TimedOut)?
    }

    async fn 从引擎查询(
        &self,
        引擎: &mut AppServerProcess,
        查询: 本机查询<'_>,
    ) -> Result<Value, 联络错误> {
        self.初始化并核对域(引擎).await?;

        self.已核验的查询(引擎, 查询).await
    }

    pub(crate) async fn 初始化并核对域(
        &self,
        引擎: &mut AppServerProcess,
    ) -> Result<(), 联络错误> {
        let 初始化 = 引擎.initialize(1, json!({"clientInfo":{"name":"twinny-agent-link","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}}))
            .await.map_err(|_| 联络错误::RuntimeUnavailable)?;
        let 域 = 初始化
            .pointer("/result/codexHome")
            .ok_or(联络错误::DomainMismatch)?;
        if !匹配目录(域, &self.配置域).await {
            return Err(联络错误::DomainMismatch);
        }
        Ok(())
    }

    async fn 已核验的查询(
        &self,
        引擎: &mut AppServerProcess,
        查询: 本机查询<'_>,
    ) -> Result<Value, 联络错误> {
        match 查询 {
            本机查询::Device => Ok(json!({
                "transport": "local",
                "os": std::env::consts::OS,
                "architecture": std::env::consts::ARCH,
                "runtime": "codex",
                "profileVerified": true,
                "protocolVersion": 1,
                "authority": "isolatedRead",
                "capabilities": {
                    "cliQueries": ["device", "sessions", "session", "goal"],
                    "runtimeGoalRead": "unverified",
                    "sessionCreate": false,
                    "queue": false,
                    "steer": false,
                    "subscribe": false,
                    "wait": false
                }
            })),
            本机查询::Sessions { cursor, archived } => {
                if cursor.is_some_and(|游标| 游标.is_empty() || 游标.len() > 4096) {
                    return Err(联络错误::RuntimeUnavailable);
                }
                let 工作目录 = self.工作目录.to_str().ok_or(联络错误::ScopeUnavailable)?;
                let 响应 = 请求(
                    引擎,
                    2,
                    "thread/list",
                    json!({"cwd":工作目录,"limit":页大小,"cursor":cursor,"archived":archived,
                    "modelProviders":[],"sourceKinds":官方会话来源}),
                )
                .await?;
                解析会话页(&响应, &self.工作目录)
            }
            本机查询::Session { id } | 本机查询::Goal { id } => {
                let 会话标识 = 规范会话标识(id)?;
                let 会话 = self.读取本项目会话(引擎, 2, &会话标识).await?;
                if matches!(查询, 本机查询::Session { .. }) {
                    return serde_json::to_value(会话)
                        .map_err(|_| 联络错误::RuntimeUnavailable);
                }
                let 响应 = 请求(引擎, 3, "thread/goal/get", json!({"threadId":会话标识})).await?;
                let 目标 = 响应.get("goal").ok_or(联络错误::RuntimeUnavailable)?;
                if 目标.is_null() {
                    return Ok(json!({"sessionId":会话标识,"goal":null}));
                }
                if 目标["threadId"].as_str() != Some(会话标识.as_str()) {
                    return Err(联络错误::RuntimeUnavailable);
                }
                let 状态 = 目标["status"].as_str().filter(|状态| {
                    matches!(
                        *状态,
                        "active"
                            | "paused"
                            | "blocked"
                            | "complete"
                            | "usageLimited"
                            | "budgetLimited"
                    )
                });
                Ok(
                    json!({"sessionId":会话标识,"goal":{"status":状态,"timeUsedSeconds":目标["timeUsedSeconds"].as_u64(),"tokensUsed":目标["tokensUsed"].as_u64()}}),
                )
            }
        }
    }

    async fn 读取本项目会话(
        &self,
        引擎: &mut AppServerProcess,
        编号: u64,
        标识: &str,
    ) -> Result<会话摘要, 联络错误> {
        let 响应 = 请求(
            引擎,
            编号,
            "thread/read",
            json!({"threadId":标识,"includeTurns":false}),
        )
        .await?;
        let 元数据 = &响应["thread"];
        if 元数据["id"].as_str() != Some(标识)
            || crate::codex::thread_catalog::is_subagent(元数据)
            || !匹配会话项目(&元数据["cwd"], &self.工作目录)
        {
            return Err(联络错误::SessionUnavailable);
        }
        解析会话(元数据).ok_or(联络错误::RuntimeUnavailable)
    }

    #[cfg(feature = "agent-link-lan")]
    pub(crate) async fn 创建持久会话(
        &self,
        程序: &Path,
        名称: &str,
        运行组合: Option<&Codex运行组合>,
    ) -> Result<String, 联络错误> {
        let mut 引擎 = AppServerProcess::spawn(程序, &self.工作目录, Some(&self.配置域))
            .await
            .map_err(|_| 联络错误::RuntimeUnavailable)?;
        let 创建 = tokio::time::timeout(查询时限, async {
            self.初始化并核对域(&mut 引擎).await?;
            let mut 参数 =
                json!({"cwd":self.工作目录,"ephemeral":false,"allowProviderModelFallback":false});
            if let Some(运行组合) = 运行组合 {
                运行组合.设置启动参数(&mut 参数);
            }
            let 响应 = 请求(&mut 引擎, 2, "thread/start", 参数.clone()).await?;
            let 线程 = &响应["thread"];
            if 线程["ephemeral"] != false || !匹配会话项目(&线程["cwd"], &self.工作目录)
            {
                return Err(联络错误::会话持久化未确认);
            }
            let 标识 = 规范会话标识(线程["id"].as_str().ok_or(联络错误::会话持久化未确认)?)
                .map_err(|_| 联络错误::会话持久化未确认)?;
            crate::codex::thread::核对新会话模型设置(
                参数.as_object().ok_or(联络错误::会话持久化未确认)?,
                &标识,
                &响应,
            )
            .map_err(|_| 联络错误::会话持久化未确认)?;
            请求(
                &mut 引擎,
                3,
                "thread/name/set",
                json!({"threadId":标识,"name":名称}),
            )
            .await?;
            Ok::<_, 联络错误>(标识)
        })
        .await;
        引擎
            .terminate_and_wait()
            .await
            .map_err(|_| 联络错误::CleanupUnconfirmed)?;
        let 标识 = 创建.map_err(|_| 联络错误::TimedOut)??;
        // thread/start 回执不证明会话落盘。用新的官方进程读回同一个会话。
        self.查询(程序, 本机查询::Session { id: &标识 })
            .await
            .map_err(|_| 联络错误::会话持久化未确认)?;
        Ok(标识)
    }
}

pub(crate) async fn 请求(
    引擎: &mut AppServerProcess,
    编号: u64,
    方法: &str,
    参数: Value,
) -> Result<Value, 联络错误> {
    let 待读取的会话 = if 方法 == "thread/read" {
        参数["threadId"].as_str().map(str::to_owned)
    } else {
        None
    };
    let 响应 = 引擎
        .request(编号, 方法, 参数)
        .await
        .map_err(|错误| 运行时请求错误(错误, 待读取的会话.as_deref()))?;
    响应
        .get("result")
        .filter(|结果| 结果.is_object())
        .cloned()
        .ok_or(联络错误::RuntimeUnavailable)
}

fn 运行时请求错误(错误: AppServerError, 读取目标: Option<&str>) -> 联络错误 {
    match 错误 {
        AppServerError::Remote { 错误 } if 错误["code"].as_i64() == Some(-32601) => {
            联络错误::运行时不支持此查询
        }
        // Codex 0.174 does not provide a separate structured code for missing threads.
        AppServerError::Remote { 错误 }
            if 错误["code"].as_i64() == Some(-32600)
                && 读取目标.is_some_and(|目标| {
                    错误["message"]
                        .as_str()
                        .and_then(|消息| 消息.strip_prefix("thread not loaded: "))
                        == Some(目标)
                }) =>
        {
            联络错误::SessionUnavailable
        }
        _ => 联络错误::RuntimeUnavailable,
    }
}

async fn 匹配目录(值: &Value, 预期: &Path) -> bool {
    let Some(路径) = 值.as_str().map(PathBuf::from) else {
        return false;
    };
    tokio::task::spawn_blocking(move || 核验工作目录(&路径))
        .await
        .is_ok_and(|结果| 结果.is_ok_and(|路径| 路径 == 预期))
}

// 已保存的工作目录只能与用户授权的规范项目目录作词法匹配。
// 解析历史路径上的链接会把旧会话重新归属到链接的当前目标。
pub(crate) fn 匹配会话项目(值: &Value, 预期: &Path) -> bool {
    let Some(历史路径) = 值
        .as_str()
        .filter(|路径| !路径.is_empty() && 路径.len() <= 32_768 && !路径.contains('\0'))
        .map(Path::new)
    else {
        return false;
    };
    if 历史路径 == 预期 {
        return true;
    }
    #[cfg(windows)]
    {
        // App Server 可能省略绝对路径的 Win32 扩展前缀。
        // 仅允许前缀表达差异，禁止将短路径或组件大小写推断为同一授权。
        use std::{borrow::Cow, path::Component};
        if 预期.components().any(|组件| {
            matches!(组件, Component::Normal(名称) if
                名称.to_string_lossy().ends_with(['.', ' ']))
        }) {
            return false;
        }
        let Some(预期文本) = 预期.to_str() else {
            return false;
        };
        let 普通路径 = if let Some(服务器及共享) = 预期文本.strip_prefix(r"\\?\UNC\") {
            Cow::Owned(format!(r"\\{服务器及共享}"))
        } else if let Some(驱动器路径) = 预期文本.strip_prefix(r"\\?\")
            && matches!(Path::new(驱动器路径).components().next(),
                Some(Component::Prefix(前缀)) if matches!(前缀.kind(), std::path::Prefix::Disk(_)))
        {
            Cow::Borrowed(驱动器路径)
        } else {
            return false;
        };
        历史路径 == Path::new(普通路径.as_ref())
    }
    #[cfg(not(windows))]
    false
}

fn 文本(值: &Value, 上限: usize) -> Option<&str> {
    值.as_str().filter(|内容| {
        !内容.is_empty() && 内容.len() <= 上限 && !内容.chars().any(char::is_control)
    })
}

fn 解析会话(元数据: &Value) -> Option<会话摘要> {
    if crate::codex::thread_catalog::is_subagent(元数据) {
        return None;
    }
    let 会话标识 = 规范会话标识(元数据["id"].as_str()?).ok()?;
    let 观测状态 = match 元数据.pointer("/status/type").and_then(Value::as_str) {
        Some("notLoaded") => 会话观测::Stored,
        Some("idle") => 会话观测::Idle,
        Some("active") => 会话观测::Active,
        Some("systemError") => 会话观测::Faulted,
        _ => 会话观测::Unknown,
    };
    Some(会话摘要 {
        id: 会话标识,
        title: 文本(&元数据["name"], 160).map(str::to_owned),
        provider: 文本(&元数据["modelProvider"], 256).map(str::to_owned),
        model: 文本(&元数据["model"], 256).map(str::to_owned),
        观测状态,
    })
}

pub(crate) fn 规范会话标识(内容: &str) -> Result<String, 联络错误> {
    Uuid::parse_str(内容)
        .map(|标识| 标识.to_string())
        .map_err(|_| 联络错误::SessionUnavailable)
}

fn 解析会话页(响应: &Value, 工作目录: &Path) -> Result<Value, 联络错误> {
    let 列表 = 响应
        .get("data")
        .and_then(Value::as_array)
        .filter(|项| 项.len() <= 页大小)
        .ok_or(联络错误::RuntimeUnavailable)?;
    let 会话: Vec<_> = 列表
        .iter()
        .filter(|元数据| 匹配会话项目(&元数据["cwd"], 工作目录))
        .filter_map(解析会话)
        .collect();
    let 游标 = match 响应.get("nextCursor") {
        None | Some(Value::Null) => None,
        Some(值) => Some(文本(值, 4096).ok_or(联络错误::RuntimeUnavailable)?),
    };
    Ok(json!({"sessions":会话,"nextCursor":游标}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "agent-link-lan")]
    #[test]
    fn 局域网新会话必须确认接收端指定运行组合() {
        let 组合 = Codex运行组合::新建("fixture", "fixture-model", "xhigh").unwrap();
        let mut 参数 = json!({"allowProviderModelFallback":false});
        组合.设置启动参数(&mut 参数);
        assert_eq!(
            参数,
            json!({"modelProvider":"fixture","model":"fixture-model","config":{"model_reasoning_effort":"xhigh"},"allowProviderModelFallback":false})
        );
        let 响应 =
            json!({"modelProvider":"fixture","model":"fixture-model","reasoningEffort":"xhigh"});
        let 核对 = |响应: &Value| {
            crate::codex::thread::核对新会话模型设置(
                参数.as_object().unwrap(),
                "会话",
                响应,
            )
        };
        assert!(核对(&响应).is_ok());
        for (字段, 值) in [
            ("modelProvider", "other"),
            ("model", "other"),
            ("reasoningEffort", "high"),
        ] {
            let mut 替换 = 响应.clone();
            替换[字段] = json!(值);
            assert!(核对(&替换).is_err());
            替换.as_object_mut().unwrap().remove(字段);
            assert!(核对(&替换).is_err());
        }
        // thread/resume 的回执并不保证下一轮继续使用该推理档位。
        let mut 轮次 = json!({"threadId":"会话","input":[]});
        组合.设置轮次参数(&mut 轮次);
        assert_eq!(
            轮次,
            json!({"threadId":"会话","input":[],"model":"fixture-model","effort":"xhigh",
                "collaborationMode":{"mode":"default","settings":{"model":"fixture-model",
                    "reasoning_effort":"xhigh","developer_instructions":null}}})
        );
    }

    #[test]
    fn 无效线程标识被拒绝且合法格式使用同一规范标识() {
        for 标识 in ["t", "00000000-0000-0000-0000-00000000000z"] {
            assert!(matches!(
                规范会话标识(标识),
                Err(联络错误::SessionUnavailable)
            ));
        }
        let 标识 = "019c0000-0000-7000-8000-000000000012";
        assert_eq!(规范会话标识(标识).unwrap(), 标识);
        assert_eq!(规范会话标识(&标识.replace('-', "")).unwrap(), 标识);
    }

    #[test]
    fn 方法不支持保持独立状态且不透出错误正文() {
        let 错误 = |错误码, 内容| AppServerError::Remote {
            错误: json!({"code":错误码,"message":内容}),
        };
        assert!(matches!(
            运行时请求错误(错误(-32601, "private"), None),
            联络错误::运行时不支持此查询
        ));
        assert!(matches!(
            运行时请求错误(错误(-32602, "private"), Some("t")),
            联络错误::RuntimeUnavailable
        ));
        let 未加载 = || 错误(-32600, "thread not loaded: t");
        assert!(matches!(
            运行时请求错误(未加载(), Some("t")),
            联络错误::SessionUnavailable
        ));
        assert!(matches!(
            运行时请求错误(未加载(), Some("other")),
            联络错误::RuntimeUnavailable
        ));
        assert!(matches!(
            运行时请求错误(AppServerError::ProcessExited(Some(1)), Some("t")),
            联络错误::RuntimeUnavailable
        ));
    }

    #[cfg(unix)]
    #[test]
    fn 工作目录词法比较保留合法空白字符() {
        let 路径 = "/project/中文\n\t代码";
        assert!(匹配会话项目(&json!(路径), Path::new(路径)));
        assert!(!匹配会话项目(
            &json!("/project/中文代码"),
            Path::new(路径)
        ));
        assert!(!匹配会话项目(
            &json!("/project/\u{0000}"),
            Path::new("/project/\u{0000}")
        ));
    }

    #[cfg(unix)]
    #[test]
    fn 历史链接不能重新授予会话归属() {
        use std::{fs, time::SystemTime};

        let 根 = std::env::temp_dir().join(format!(
            "twinny-link-project-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&根).unwrap();
        let 工作目录 = 根.join("项目");
        let 配置域 = 根.join("配置域");
        let 历史位置 = 根.join("旧项目");
        for 目录 in [&工作目录, &配置域] {
            fs::create_dir(目录).unwrap();
        }
        std::os::unix::fs::symlink(&工作目录, &历史位置).unwrap();

        let 范围 = 项目范围::打开(&工作目录, &配置域).unwrap();
        assert!(匹配会话项目(&json!(范围.工作目录), &范围.工作目录));
        assert!(!匹配会话项目(&json!(历史位置), &范围.工作目录));
        fs::remove_dir_all(根).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn 非文本路径在文件系统访问前被拒绝() {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};

        let 目录 = std::env::temp_dir();
        let 非文本路径 = 目录.join(OsString::from_vec(vec![0xff]));
        for (项目, 配置域) in [(&非文本路径, &目录), (&目录, &非文本路径)] {
            assert!(matches!(
                项目范围::打开并核验(项目, 配置域, |_| {
                    panic!("非文本路径须在访问文件系统前被拒绝")
                }),
                Err(联络错误::ScopeUnavailable)
            ));
        }
    }

    #[cfg(windows)]
    #[test]
    fn 历史项目只接受同一词法路径的窗口前缀表达() {
        let 项目 = Path::new(r"\\?\C:\Twinny\项目");
        assert!(匹配会话项目(&json!(r"C:\Twinny\项目"), 项目));
        assert!(!匹配会话项目(&json!(r"C:\Twinny\旧链接"), 项目));
        assert!(!匹配会话项目(&json!(r"C:\Twinny\X\..\项目"), 项目));
        assert!(!匹配会话项目(
            &json!(r"C:\Twinny\项目."),
            Path::new(r"\\?\C:\Twinny\项目.")
        ));
        assert!(匹配会话项目(
            &json!(r"\\server\share\项目"),
            Path::new(r"\\?\UNC\server\share\项目")
        ));
    }

    #[test]
    fn 会话查询不公开原始路径历史和凭据() {
        let 标识 = "019c0000-0000-7000-8000-000000000012";
        let mut 元数据 = json!({"id":标识.replace('-', ""),"model":"m","modelProvider":"p","status":{"type":"notLoaded"},"cwd":"/private","preview":"secret","auth":"key"});
        let 结果 = serde_json::to_value(解析会话(&元数据).unwrap()).unwrap();
        assert_eq!(
            结果,
            json!({"id":标识,"provider":"p","model":"m","observation":"stored"})
        );
        assert_eq!(规范会话标识(结果["id"].as_str().unwrap()).unwrap(), 标识);
        元数据["id"] = json!("../other-profile/session");
        assert!(解析会话(&元数据).is_none());
    }

    #[test]
    fn 会话页跳过不可查询记录但保留本项目结果及游标() {
        let 项目 = std::env::temp_dir().join("项目");
        let 另一个项目 = std::env::temp_dir().join("其他项目");
        let 可查询标识 = "019c0000-0000-7000-8000-000000000012";
        let mut 结果 = json!({
            "data": [
                {"id":"old-id","cwd":项目},
                {"id":可查询标识,"cwd":项目,"status":{"type":"idle"}},
                {"id":"019c0000-0000-7000-8000-000000000013","cwd":另一个项目}
            ],
            "nextCursor":"opaque-page"
        });
        let 页 = 解析会话页(&结果, &项目).unwrap();
        assert_eq!(页["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(页["sessions"][0]["id"], 可查询标识);
        assert_eq!(页["nextCursor"], "opaque-page");
        结果["data"][1]["id"] = json!("old-id-2");
        let 空页 = 解析会话页(&结果, &项目).unwrap();
        assert_eq!(空页, json!({"sessions":[],"nextCursor":"opaque-page"}));
        结果["nextCursor"] = json!({"private":"invalid cursor"});
        assert!(matches!(
            解析会话页(&结果, &项目),
            Err(联络错误::RuntimeUnavailable)
        ));
    }
}
