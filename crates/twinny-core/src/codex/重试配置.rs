use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::connection::Codex连接;
use super::重试默认值::配置域重试默认值;
use std::sync::Arc;
use tokio::sync::Semaphore;

/// Codex 0.174 的请求次数与流重连次数使用相同的有限上界。
pub const 原生最大重试次数: u64 = 100;
const 配置请求时限: Duration = Duration::from_secs(10);
const 无界连接重试键: &str = "unbounded_connection_retries";

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct 新会话重试配置凭证([u8; 32]);

impl 新会话重试配置凭证 {
    fn 从官方配置(响应: &Value) -> Result<Self, 重试配置错误> {
        let 配置 = 响应
            .get("config")
            .filter(|配置| 配置.is_object())
            .ok_or(重试配置错误::配置无效)?;
        let 配置层 = 响应
            .get("layers")
            .filter(|层| 层.is_array())
            .ok_or(重试配置错误::配置无效)?;
        let 内容 =
            serde_json::to_vec(&(配置, 配置层)).map_err(|_| 重试配置错误::配置无效)?;
        Ok(Self(Sha256::digest(内容).into()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum 重试类别 {
    请求,
    流重连,
}

impl 重试类别 {
    fn 配置键(self) -> &'static str {
        match self {
            Self::请求 => "request_max_retries",
            Self::流重连 => "stream_max_retries",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum 重试配置修改 {
    Provider次数 { 类别: 重试类别, 次数: u64 },
    恢复Provider默认 { 类别: Option<重试类别> },
    启用有限连接重试,
    恢复连接重试默认,
}

/// 官方引擎读取的配置。缺省字段留给引擎选择版本默认值。
#[derive(Debug, PartialEq, Eq)]
pub struct Provider重试配置 {
    pub 供应商: String,
    pub 请求: Option<u64>,
    pub 流重连: Option<u64>,
    pub 无界连接重试配置: Option<bool>,
    pub 连接重试有用户覆盖: bool,
    pub 用户配置版本: Option<String>,
    pub 请求有用户覆盖: bool,
    pub 流重连有用户覆盖: bool,
}

impl Provider重试配置 {
    pub fn 已继承(&self, 类别: 重试类别) -> bool {
        match 类别 {
            重试类别::请求 => !self.请求有用户覆盖,
            重试类别::流重连 => !self.流重连有用户覆盖,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct 重试配置写入结果 {
    pub 配置: Provider重试配置,
    pub 请求值未确认: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum 重试配置错误 {
    #[error("配置域不可用")]
    配置域不可用,
    #[error("读取官方重试配置失败")]
    读取失败,
    #[error("官方引擎配置域与选定配置域不一致或无法确认")]
    配置域不匹配,
    #[error("当前引擎未返回此 Provider 的可编辑重试配置")]
    Provider不支持,
    #[error("内置 Provider 的重试覆盖无法确认生效")]
    内置Provider不支持,
    #[error("缺少选定配置域的用户配置版本")]
    缺少用户配置版本,
    #[error("用户配置版本已变化，请重新读取")]
    用户配置版本已变化,
    #[error("重试次数必须在 0 到 {原生最大重试次数} 之间")]
    次数超限,
    #[error("读取到无效的重试配置")]
    配置无效,
    #[error("配置写入未确认，请重新读取后再决定是否重试")]
    写入未确认,
}

pub struct Codex重试配置<'a> {
    连接: &'a Codex连接,
    用户配置文件: PathBuf,
    工作目录: &'a Path,
}

impl<'a> Codex重试配置<'a> {
    pub fn 新建(
        连接: &'a Codex连接,
        配置域: &Path,
        工作目录: &'a Path,
    ) -> Result<Self, 重试配置错误> {
        let 根 = 配置域
            .canonicalize()
            .map_err(|_| 重试配置错误::配置域不可用)?;
        if !根.is_dir() {
            return Err(重试配置错误::配置域不可用);
        }
        Ok(Self {
            连接,
            用户配置文件: 根.join("config.toml"),
            工作目录,
        })
    }

    /// 配置域已在受限的文件系统任务中解析。
    pub fn 从规范目录创建(
        连接: &'a Codex连接,
        规范配置域: PathBuf,
        工作目录: &'a Path,
    ) -> Self {
        Self {
            连接,
            用户配置文件: 规范配置域.join("config.toml"),
            工作目录,
        }
    }

    pub async fn 读取(
        &self, 供应商: &str
    ) -> Result<Provider重试配置, 重试配置错误> {
        let 响应 = self.读取官方配置().await?;
        let 用户层 = 校验用户配置域(&响应, &self.用户配置文件)?;
        读取配置快照(&响应, 供应商, 用户层)
    }

    pub async fn 读取域连接设置(&self) -> Result<Provider重试配置, 重试配置错误> {
        let 响应 = self.读取官方配置().await?;
        let 用户层 = 校验用户配置域(&响应, &self.用户配置文件)?;
        读取配置快照内部(&响应, None, 用户层)
    }

    async fn 读取官方配置(&self) -> Result<Value, 重试配置错误> {
        let 工作目录 = self.工作目录.to_str().ok_or(重试配置错误::配置域不可用)?;
        let 参数 = json!({"cwd": 工作目录, "includeLayers": true});
        let 响应 = tokio::time::timeout(配置请求时限, self.连接.请求("config/read", 参数))
            .await
            .map_err(|_| 重试配置错误::读取失败)?
            .map_err(|_| 重试配置错误::读取失败)?;
        Ok(响应)
    }

    /// 仅填充自定义 Provider 缺少的值，由官方引擎加载到新会话。
    pub async fn 应用新会话默认值(
        &self,
        参数: &mut Map<String, Value>,
        默认值: 配置域重试默认值,
        文件检查额度: Arc<Semaphore>,
    ) -> Result<Option<新会话重试配置凭证>, 重试配置错误> {
        if 默认值 == 配置域重试默认值::default() {
            return Ok(None);
        }
        let 响应 = self.读取已校验配置(文件检查额度).await?;
        if !填充新会话默认值(参数, &响应["config"], 默认值)? {
            return Ok(None);
        }
        新会话重试配置凭证::从官方配置(&响应).map(Some)
    }

    /// 仅在 Twinny 实际向新会话补充过默认值时核对启动前后的官方快照。
    pub async fn 核对新会话配置(
        &self,
        启动前: 新会话重试配置凭证,
        文件检查额度: Arc<Semaphore>,
    ) -> Result<bool, 重试配置错误> {
        let 响应 = self.读取已校验配置(文件检查额度).await?;
        Ok(启动前 == 新会话重试配置凭证::从官方配置(&响应)?)
    }

    async fn 读取已校验配置(
        &self,
        文件检查额度: Arc<Semaphore>,
    ) -> Result<Value, 重试配置错误> {
        let 响应 = self.读取官方配置().await?;
        let 预期 = self.用户配置文件.clone();
        let 许可 = 文件检查额度
            .try_acquire_owned()
            .map_err(|_| 重试配置错误::读取失败)?;
        let 检查 = tokio::task::spawn_blocking(move || {
            let _许可 = 许可;
            校验用户配置域(&响应, &预期)?;
            Ok::<_, 重试配置错误>(响应)
        });
        tokio::time::timeout(配置请求时限, 检查)
            .await
            .map_err(|_| 重试配置错误::读取失败)?
            .map_err(|_| 重试配置错误::读取失败)?
    }

    /// 由 App Server 按版本原子更新用户配置，不重新载入已运行的线程。
    pub async fn 设置(
        &self,
        供应商: &str,
        修改: 重试配置修改,
        版本: &str,
    ) -> Result<重试配置写入结果, 重试配置错误> {
        let 参数 = 生成编辑参数(供应商, 修改, 版本)?;
        let 仅连接 = 是域连接修改(修改);
        let 当前 = if 仅连接 {
            self.读取域连接设置().await?
        } else {
            self.读取(供应商).await?
        };
        match 当前.用户配置版本.as_deref() {
            None => return Err(重试配置错误::缺少用户配置版本),
            Some(当前版本) if 当前版本 != 版本 => {
                return Err(重试配置错误::用户配置版本已变化);
            }
            Some(_) => {}
        }
        let 响应 = tokio::time::timeout(配置请求时限, self.连接.请求("config/batchWrite", 参数))
            .await
            .map_err(|_| 重试配置错误::写入未确认)?
            .map_err(|_| 重试配置错误::写入未确认)?;
        let 被其他配置层覆盖 = match 响应["status"].as_str() {
            Some("ok") => false,
            Some("okOverridden") => true,
            _ => return Err(重试配置错误::写入未确认),
        };
        let 返回路径 = 响应["filePath"].as_str().ok_or(重试配置错误::写入未确认)?;
        if !核对配置文件(Path::new(返回路径), &self.用户配置文件) {
            return Err(重试配置错误::写入未确认);
        }
        let 配置 = if 仅连接 {
            self.读取域连接设置().await
        } else {
            self.读取(供应商).await
        }
        .map_err(|_| 重试配置错误::写入未确认)?;
        let 请求值未确认 = !读取值符合修改(&配置, 修改)
            || (被其他配置层覆盖
                && !matches!(
                    修改,
                    重试配置修改::恢复Provider默认 { .. }
                        | 重试配置修改::恢复连接重试默认
                ));
        Ok(重试配置写入结果 {
            配置, 请求值未确认
        })
    }
}

fn 校验用户配置域<'a>(
    响应: &'a Value,
    预期: &Path,
) -> Result<&'a Value, 重试配置错误> {
    let 层 = 响应["layers"]
        .as_array()
        .ok_or(重试配置错误::配置域不匹配)?;
    let mut 用户层 = 层
        .iter()
        .filter(|项| 项.pointer("/name/type").and_then(Value::as_str) == Some("user"));
    let 选定 = 用户层.next().ok_or(重试配置错误::配置域不匹配)?;
    let 路径 = 选定
        .pointer("/name/file")
        .and_then(Value::as_str)
        .ok_or(重试配置错误::配置域不匹配)?;
    if 用户层.next().is_some() || !核对配置文件(Path::new(路径), 预期) {
        return Err(重试配置错误::配置域不匹配);
    }
    Ok(选定)
}

fn 核对配置文件(路径: &Path, 预期: &Path) -> bool {
    // 不接受指向另一配置域的链接，即使官方当前能够读取该文件。
    let 真实 = match 路径.canonicalize() {
        Ok(真实) => 真实,
        Err(_) if matches!(std::fs::symlink_metadata(路径), Err(错误) if 错误.kind() == std::io::ErrorKind::NotFound) =>
        {
            let Some(父目录) = 路径.parent() else {
                return false;
            };
            let Some(名称) = 路径.file_name() else {
                return false;
            };
            let Ok(父目录) = 父目录.canonicalize() else {
                return false;
            };
            父目录.join(名称)
        }
        Err(_) => return false,
    };
    #[cfg(windows)]
    {
        真实.parent() == 预期.parent()
            && 真实
                .file_name()
                .and_then(|名称| 名称.to_str())
                .zip(预期.file_name().and_then(|名称| 名称.to_str()))
                .is_some_and(|(实际, 预期)| 实际.eq_ignore_ascii_case(预期))
            && match std::fs::symlink_metadata(&真实) {
                Ok(_) => same_file::is_same_file(&真实, 预期).unwrap_or(false),
                Err(错误) => 错误.kind() == std::io::ErrorKind::NotFound && 真实 == 预期,
            }
    }
    #[cfg(not(windows))]
    {
        真实 == 预期
    }
}

fn 读取配置快照(
    响应: &Value,
    供应商: &str,
    用户层: &Value,
) -> Result<Provider重试配置, 重试配置错误> {
    读取配置快照内部(响应, Some(供应商), 用户层)
}

fn 读取配置快照内部(
    响应: &Value,
    供应商: Option<&str>,
    用户层: &Value,
) -> Result<Provider重试配置, 重试配置错误> {
    let 供应商配置 = if let Some(供应商) = 供应商 {
        检查内置供应商(供应商)?;
        Some(
            响应["config"]["model_providers"]
                .get(供应商)
                .and_then(Value::as_object)
                .ok_or(重试配置错误::Provider不支持)?,
        )
    } else {
        None
    };
    let 次数 = |类别: 重试类别| match 供应商配置.and_then(|配置| 配置.get(类别.配置键()))
    {
        None | Some(Value::Null) => Ok(None),
        Some(值) => 值.as_u64().map(Some).ok_or(重试配置错误::配置无效),
    };
    let 无界连接重试配置 = match 响应.pointer("/config/features/unbounded_connection_retries") {
        None | Some(Value::Null) => None,
        Some(值) => Some(值.as_bool().ok_or(重试配置错误::配置无效)?),
    };
    let 用户配置 = 用户层["config"].as_object().ok_or(重试配置错误::配置无效)?;
    let 连接重试有用户覆盖 = 用户配置
        .get("features")
        .is_some_and(|特性| 特性.get(无界连接重试键).is_some());
    let 用户供应商 = 用户配置
        .get("model_providers")
        .and_then(|供应商列表| 供应商.and_then(|供应商| 供应商列表.get(供应商)));
    let 有覆盖 = |类别: 重试类别| 用户供应商.is_some_and(|配置| 配置.get(类别.配置键()).is_some());
    let 用户配置版本 = 用户层["version"]
        .as_str()
        .filter(|版本| !版本.is_empty())
        .map(str::to_owned);
    Ok(Provider重试配置 {
        供应商: 供应商.unwrap_or_default().to_owned(),
        请求: 次数(重试类别::请求)?,
        流重连: 次数(重试类别::流重连)?,
        无界连接重试配置,
        连接重试有用户覆盖,
        用户配置版本,
        请求有用户覆盖: 有覆盖(重试类别::请求),
        流重连有用户覆盖: 有覆盖(重试类别::流重连),
    })
}

/// 能从会话参数独立确认已覆盖每个默认值时，无需访问官方配置。
pub fn 会话已明确覆盖重试默认值(
    参数: &Map<String, Value>,
    默认值: 配置域重试默认值,
) -> bool {
    let Some(配置) = 参数.get("config").and_then(Value::as_object) else {
        return false;
    };
    let Some(供应商) = 参数
        .get("modelProvider")
        .and_then(Value::as_str)
        .or_else(|| 配置.get("model_provider").and_then(Value::as_str))
        .filter(|供应商| !供应商.is_empty())
    else {
        return false;
    };
    [
        (重试类别::请求, 默认值.请求),
        (重试类别::流重连, 默认值.流重连),
    ]
    .into_iter()
    .all(|(类别, 默认)| {
        默认.is_none()
            || 配置
                .get(&供应商配置键(供应商, 类别))
                .or_else(|| 配置.get("model_providers")?.get(供应商)?.get(类别.配置键()))
                .and_then(Value::as_u64)
                .is_some_and(|次数| 次数 <= 原生最大重试次数)
    })
}

fn 填充新会话默认值(
    参数: &mut Map<String, Value>,
    官方配置: &Value,
    默认值: 配置域重试默认值,
) -> Result<bool, 重试配置错误> {
    let 会话配置 = 参数.get("config");
    if 会话配置.is_some_and(|值| !值.is_null() && !值.is_object()) {
        return Err(重试配置错误::配置无效);
    }
    // 显式 profile 和其他点路径覆盖的优先级由引擎决定。
    if 会话配置.is_some_and(|配置| {
        配置.as_object().is_some_and(|配置| {
            配置.keys().any(|键| {
                matches!(键.as_str(), "profile" | "profiles")
                    || 键.starts_with("profiles.")
                    || (键.starts_with("model_providers.")
                        && !键.ends_with(".request_max_retries")
                        && !键.ends_with(".stream_max_retries"))
            })
        })
    }) {
        return Ok(false);
    }
    let 供应商 = 参数
        .get("modelProvider")
        .and_then(Value::as_str)
        .or_else(|| 会话配置.and_then(|配置| 配置["model_provider"].as_str()))
        .or_else(|| 官方配置["model_provider"].as_str())
        .unwrap_or("openai")
        .to_owned();
    let 供应商 = 供应商.as_str();
    if 检查内置供应商(供应商).is_err() {
        return Ok(false);
    }
    let 内联供应商 = 会话配置
        .and_then(|配置| 配置.get("model_providers"))
        .filter(|表| !表.is_null())
        .map(|表| {
            let 表 = 表.as_object().ok_or(重试配置错误::配置无效)?;
            表.get(供应商)
                .map(|配置| 配置.as_object().ok_or(重试配置错误::配置无效))
                .transpose()
        })
        .transpose()?
        .flatten();
    let 供应商配置 = 官方配置["model_providers"]
        .get(供应商)
        .and_then(Value::as_object);
    if 内联供应商.is_none() && 供应商配置.is_none() {
        return Err(重试配置错误::Provider不支持);
    }
    let 补充: Vec<_> = [
        (重试类别::请求, 默认值.请求),
        (重试类别::流重连, 默认值.流重连),
    ]
    .into_iter()
    .filter_map(|(类别, 次数)| {
        let 次数 = 次数?;
        let 键 = 供应商配置键(供应商, 类别);
        if 会话配置.is_some_and(|配置| 配置.get(&键).is_some())
            || 内联供应商.is_some_and(|配置| 配置.contains_key(类别.配置键()))
            || 供应商配置
                .is_some_and(|配置| 配置.get(类别.配置键()).is_some_and(|值| !值.is_null()))
        {
            return None;
        }
        Some((类别, 键, json!(次数)))
    })
    .collect();
    let 有补充 = !补充.is_empty();
    if 有补充 {
        let 配置 = 参数.entry("config").or_insert(Value::Null);
        if 配置.is_null() {
            *配置 = json!({});
        }
        let 配置 = 配置.as_object_mut().expect("已验证配置类型");
        let 写入内联 = 配置
            .get("model_providers")
            .and_then(|表| 表.get(供应商))
            .is_some();
        for (类别, 键, 值) in 补充 {
            if 写入内联 {
                配置.get_mut("model_providers").expect("已验证供应商表")[供应商][类别.配置键()] =
                    值;
            } else {
                配置.insert(键, 值);
            }
        }
    }
    Ok(有补充)
}

fn 是域连接修改(修改: 重试配置修改) -> bool {
    matches!(
        修改,
        重试配置修改::启用有限连接重试 | 重试配置修改::恢复连接重试默认
    )
}

fn 生成编辑参数(
    供应商: &str,
    修改: 重试配置修改,
    版本: &str,
) -> Result<Value, 重试配置错误> {
    if !是域连接修改(修改) {
        检查内置供应商(供应商)?;
        if 供应商.is_empty() {
            return Err(重试配置错误::Provider不支持);
        }
    }
    if 版本.is_empty() {
        return Err(重试配置错误::缺少用户配置版本);
    }
    let 编辑 = |键: String, 策略: &str, 值: Value| json!({"keyPath": 键, "mergeStrategy": 策略, "value": 值});
    let 清除 = |类别| 编辑(供应商配置键(供应商, 类别), "replace", Value::Null);
    let 编辑列表 = match 修改 {
        重试配置修改::Provider次数 { 类别, 次数 } => {
            if 次数 > 原生最大重试次数 {
                return Err(重试配置错误::次数超限);
            }
            vec![编辑(供应商配置键(供应商, 类别), "upsert", json!(次数))]
        }
        重试配置修改::恢复Provider默认 {
            类别: Some(类别)
        } => vec![清除(类别)],
        重试配置修改::恢复Provider默认 { 类别: None } => {
            vec![清除(重试类别::请求), 清除(重试类别::流重连)]
        }
        重试配置修改::启用有限连接重试 => vec![编辑(
            format!("features.{无界连接重试键}"),
            "upsert",
            json!(false),
        )],
        重试配置修改::恢复连接重试默认 => vec![编辑(
            format!("features.{无界连接重试键}"),
            "replace",
            Value::Null,
        )],
    };
    Ok(json!({
        "edits": 编辑列表,
        "expectedVersion": 版本,
        "reloadUserConfig": false
    }))
}

fn 读取值符合修改(配置: &Provider重试配置, 修改: 重试配置修改) -> bool {
    match 修改 {
        重试配置修改::Provider次数 {
            类别: 重试类别::请求,
            次数,
        } => 配置.请求 == Some(次数),
        重试配置修改::Provider次数 {
            类别: 重试类别::流重连,
            次数,
        } => 配置.流重连 == Some(次数),
        重试配置修改::恢复Provider默认 {
            类别: Some(类别)
        } => 配置.已继承(类别),
        重试配置修改::恢复Provider默认 { 类别: None } => {
            配置.已继承(重试类别::请求) && 配置.已继承(重试类别::流重连)
        }
        重试配置修改::启用有限连接重试 => {
            配置.连接重试有用户覆盖 && 配置.无界连接重试配置 == Some(false)
        }
        重试配置修改::恢复连接重试默认 => !配置.连接重试有用户覆盖,
    }
}

fn 供应商配置键(供应商: &str, 类别: 重试类别) -> String {
    // 简单名称保留原有路径形式，其他名称使用官方 keyPath 的双引号片段。
    let 供应商片段 = if 供应商
        .bytes()
        .all(|字节| 字节.is_ascii_alphanumeric() || matches!(字节, b'_' | b'-'))
    {
        供应商.to_owned()
    } else {
        format!("\"{}\"", 供应商.replace('\\', "\\\\").replace('"', "\\\""))
    };
    format!("model_providers.{供应商片段}.{}", 类别.配置键())
}

fn 检查内置供应商(供应商: &str) -> Result<(), 重试配置错误> {
    // Codex 0.174 对这些内置条目的合并不应用用户提供的重试字段。
    if matches!(
        供应商,
        "openai" | "amazon-bedrock" | "amazon-bedrock-runtime" | "gcp" | "ollama" | "lmstudio"
    ) {
        return Err(重试配置错误::内置Provider不支持);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 新会话默认值保留独立供应商覆盖和其他设置() {
        let 官方配置 = json!({
            "model_provider":"selected",
            "model_providers":{"selected":{"request_max_retries":2},"other":{}}
        });
        let 默认值 = 配置域重试默认值 {
            请求: Some(4),
            流重连: Some(0),
        };
        let mut 参数 = json!({"config":{"model_reasoning_effort":"high"}})
            .as_object()
            .unwrap()
            .clone();
        填充新会话默认值(&mut 参数, &官方配置, 默认值).unwrap();
        assert_eq!(
            参数["config"],
            json!({
                "model_reasoning_effort":"high", "model_providers.selected.stream_max_retries":0
            })
        );
        let mut 参数 = json!({"modelProvider":"other"})
            .as_object()
            .unwrap()
            .clone();
        填充新会话默认值(&mut 参数, &官方配置, 默认值).unwrap();
        assert_eq!(
            参数["config"],
            json!({
                "model_providers.other.request_max_retries":4, "model_providers.other.stream_max_retries":0
            })
        );
        let 前 = json!({"config":{"model_providers.other.stream_max_retries":2}});
        let mut 参数 = 前.as_object().unwrap().clone();
        填充新会话默认值(&mut 参数, &官方配置, 默认值).unwrap();
        assert_eq!(
            参数["config"],
            json!({
                "model_providers.other.stream_max_retries":2,
                "model_providers.selected.stream_max_retries":0
            })
        );
        let mut 参数 = json!({
            "modelProvider":"other",
            "config":{"model_providers.other.stream_max_retries":2}
        })
        .as_object()
        .unwrap()
        .clone();
        填充新会话默认值(&mut 参数, &官方配置, 默认值).unwrap();
        assert_eq!(
            参数["config"],
            json!({
                "model_providers.other.stream_max_retries":2,
                "model_providers.other.request_max_retries":4
            })
        );
    }

    #[test]
    fn 新会话内联表只补齐缺失的重连字段() {
        let mut 参数 = json!({
            "modelProvider": "selected",
            "config": {
                "model_providers": {
                    "selected": {"name": "Local", "request_max_retries": 3},
                    "other": {"name": "Other", "stream_max_retries": 8}
                }
            }
        })
        .as_object()
        .unwrap()
        .clone();
        填充新会话默认值(
            &mut 参数,
            &json!({"model_providers": {}}),
            配置域重试默认值 {
                请求: Some(4),
                流重连: Some(0),
            },
        )
        .unwrap();
        assert_eq!(
            参数["config"]["model_providers"],
            json!({
                "selected": {"name": "Local", "request_max_retries": 3, "stream_max_retries": 0},
                "other": {"name": "Other", "stream_max_retries": 8}
            })
        );
    }

    #[test]
    fn 内置供应商配置域仍可修改连接重试() {
        let 官方配置 = json!({"config":{
            "model_provider":"openai", "features":{"unbounded_connection_retries":false}
        }});
        let 用户层 = json!({"version":"sha256:1","config":{"features":{"unbounded_connection_retries":false}}});
        let 配置 = 读取配置快照内部(&官方配置, None, &用户层).unwrap();
        assert_eq!(配置.请求, None);
        assert_eq!(配置.流重连, None);
        assert!(读取值符合修改(&配置, 重试配置修改::启用有限连接重试));
        let 编辑 = 生成编辑参数("openai", 重试配置修改::恢复连接重试默认, "sha256:1").unwrap();
        assert_eq!(
            编辑["edits"],
            json!([{
                "keyPath":"features.unbounded_connection_retries", "mergeStrategy":"replace", "value":null
            }])
        );
        assert_eq!(编辑["reloadUserConfig"], false);
    }

    #[test]
    fn 用户配置层必须属于选定配置域() {
        let 根 = std::env::temp_dir().join(format!(
            "twinny-重试域-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let 选定 = 根.join("selected");
        let 其他 = 根.join("other");
        std::fs::create_dir_all(&选定).unwrap();
        std::fs::create_dir_all(&其他).unwrap();
        let 选定 = 选定.canonicalize().unwrap();
        let 其他 = 其他.canonicalize().unwrap();
        let 预期 = 选定.join("config.toml");
        let 用户层 = |路径: &Path| json!({"name":{"type":"user","file":路径}});
        assert!(校验用户配置域(&json!({"layers":[用户层(&预期)]}), &预期).is_ok());
        assert!(matches!(
            校验用户配置域(
                &json!({"layers":[用户层(&其他.join("config.toml"))]}),
                &预期
            ),
            Err(重试配置错误::配置域不匹配)
        ));
        assert!(matches!(
            校验用户配置域(
                &json!({"layers":[用户层(&选定.join("CONFIG.toml"))]}),
                &预期
            ),
            Err(重试配置错误::配置域不匹配)
        ));
        assert!(matches!(
            校验用户配置域(&json!({"layers":[]}), &预期),
            Err(重试配置错误::配置域不匹配)
        ));
        assert!(matches!(
            校验用户配置域(&json!({"layers":[用户层(&预期),用户层(&预期)]}), &预期),
            Err(重试配置错误::配置域不匹配)
        ));
        std::fs::write(&预期, b"").unwrap();
        let 硬链接 = 其他.join("config.toml");
        std::fs::hard_link(&预期, &硬链接).unwrap();
        assert!(matches!(
            校验用户配置域(&json!({"layers":[用户层(&硬链接)]}), &预期),
            Err(重试配置错误::配置域不匹配)
        ));
        std::fs::remove_dir_all(根).unwrap();
    }

    #[test]
    fn 配置缺省与零次重试分别保留() {
        let 配置 = json!({"config":{"model_providers":{"test":{"request_max_retries":0,"stream_max_retries":null}}}});
        let 结果 = 读取配置快照(&配置, "test", &json!({"config":{}})).unwrap();
        assert_eq!(结果.请求, Some(0));
        assert_eq!(结果.流重连, None);
        assert_eq!(结果.无界连接重试配置, None);
        assert_eq!(结果.用户配置版本, None);
    }

    #[test]
    fn 恢复供应商覆盖只核验用户层且整组原子提交() {
        let 生效配置 = json!({"config":{"model_providers":{"test":{
            "request_max_retries":5,"stream_max_retries":4
        }}}});
        let 用户层 = json!({"version":"sha256:1","config":{"model_providers":{"test":{
            "request_max_retries":5
        }}}});
        let 配置 = 读取配置快照(&生效配置, "test", &用户层).unwrap();
        let 单项 = 重试配置修改::恢复Provider默认 {
            类别: Some(重试类别::请求),
        };
        let 整组 = 重试配置修改::恢复Provider默认 { 类别: None };
        assert!(!读取值符合修改(&配置, 单项));
        assert!(!读取值符合修改(&配置, 整组));
        let 恢复后 = 读取配置快照(&生效配置, "test", &json!({"config":{}})).unwrap();
        assert!(读取值符合修改(&恢复后, 单项));
        assert!(读取值符合修改(&恢复后, 整组));
        assert_eq!(恢复后.请求, Some(5));
        assert_eq!(恢复后.流重连, Some(4));
        let 参数 = 生成编辑参数("test", 整组, "sha256:1").unwrap();
        assert_eq!(参数["expectedVersion"], "sha256:1");
        assert_eq!(
            参数["edits"],
            json!([
                {"keyPath":"model_providers.test.request_max_retries","mergeStrategy":"replace","value":null},
                {"keyPath":"model_providers.test.stream_max_retries","mergeStrategy":"replace","value":null}
            ])
        );
    }

    #[test]
    fn 区分无界连接重试的显式设置与缺省() {
        for (值, 预期) in [
            (json!(true), Some(true)),
            (json!(false), Some(false)),
            (Value::Null, None),
        ] {
            let 配置 = json!({"config":{"features":{"unbounded_connection_retries":值},"model_providers":{"test":{}}}});
            let 结果 = 读取配置快照(&配置, "test", &json!({"config":{}})).unwrap();
            assert_eq!(结果.无界连接重试配置, 预期);
        }
        let 配置 = json!({"config":{"features":{"unbounded_connection_retries":"false"},"model_providers":{"test":{}}}});
        assert!(matches!(
            读取配置快照(&配置, "test", &json!({"config":{}})),
            Err(重试配置错误::配置无效)
        ));
    }

    #[test]
    fn 按版本原子写入指定类别且不刷新活动线程() {
        let 参数 = 生成编辑参数(
            "test-provider",
            重试配置修改::Provider次数 {
                类别: 重试类别::流重连,
                次数: 0,
            },
            "sha256:1",
        )
        .unwrap();
        assert_eq!(
            参数["edits"][0]["keyPath"],
            "model_providers.test-provider.stream_max_retries"
        );
        assert_eq!(参数["edits"][0]["value"], 0);
        assert_eq!(参数["expectedVersion"], "sha256:1");
        assert_eq!(参数["reloadUserConfig"], false);
        assert!(
            生成编辑参数(
                "test-provider",
                重试配置修改::Provider次数 {
                    类别: 重试类别::请求,
                    次数: 101
                },
                "sha256:1"
            )
            .is_err()
        );
        let 参数 = 生成编辑参数(
            "供应商.带\"引号\\路径",
            重试配置修改::Provider次数 {
                类别: 重试类别::请求,
                次数: 1,
            },
            "sha256:1",
        )
        .unwrap();
        assert_eq!(
            参数["edits"][0]["keyPath"],
            "model_providers.\"供应商.带\\\"引号\\\\路径\".request_max_retries"
        );
    }

    #[test]
    fn 有限连接重试需要显式关闭并核对读回值() {
        let 修改 = 重试配置修改::启用有限连接重试;
        let 参数 = 生成编辑参数("test-provider", 修改, "sha256:1").unwrap();
        assert_eq!(
            参数["edits"],
            json!([{"keyPath":"features.unbounded_connection_retries","mergeStrategy":"upsert","value":false}])
        );
        assert_eq!(参数["expectedVersion"], "sha256:1");
        assert_eq!(参数["reloadUserConfig"], false);
        let mut 配置 = Provider重试配置 {
            供应商: "test-provider".into(),
            请求: Some(0),
            流重连: Some(0),
            无界连接重试配置: None,
            连接重试有用户覆盖: false,
            用户配置版本: None,
            请求有用户覆盖: false,
            流重连有用户覆盖: false,
        };
        assert!(!读取值符合修改(&配置, 修改));
        配置.无界连接重试配置 = Some(true);
        assert!(!读取值符合修改(&配置, 修改));
        配置.无界连接重试配置 = Some(false);
        assert!(!读取值符合修改(&配置, 修改));
        配置.连接重试有用户覆盖 = true;
        assert!(读取值符合修改(&配置, 修改));
    }

    #[test]
    fn 恢复连接重试只核对用户覆盖且保留上层生效值() {
        let 生效配置 = json!({"config":{
            "features": {"unbounded_connection_retries": false},
            "model_providers": {"test": {"request_max_retries": 3}}
        }});
        let 有覆盖 =
            json!({"version":"v1","config":{"features":{"unbounded_connection_retries":false}}});
        let 无覆盖 = json!({"version":"v2","config":{"features":{"hooks":false}}});
        let 修改 = 重试配置修改::恢复连接重试默认;
        let 设置 = 读取配置快照(&生效配置, "test", &有覆盖).unwrap();
        assert!(!读取值符合修改(&设置, 修改));
        let 继承 = 读取配置快照(&生效配置, "test", &无覆盖).unwrap();
        assert!(读取值符合修改(&继承, 修改));
        assert_eq!(继承.无界连接重试配置, Some(false));
        assert_eq!(继承.请求, Some(3));
        let 参数 = 生成编辑参数("test", 修改, "v1").unwrap();
        assert_eq!(参数["expectedVersion"], "v1");
        assert_eq!(参数["reloadUserConfig"], false);
        assert_eq!(
            参数["edits"],
            json!([
                {"keyPath":"features.unbounded_connection_retries","mergeStrategy":"replace","value":null}
            ])
        );
    }

    #[test]
    fn 内置供应商的配置值不能作为生效重试次数() {
        for 供应商 in [
            "openai",
            "amazon-bedrock",
            "amazon-bedrock-runtime",
            "gcp",
            "ollama",
            "lmstudio",
        ] {
            let 配置 = json!({"config":{"model_providers":{供应商:{"request_max_retries":0}}}});
            assert!(matches!(
                读取配置快照(&配置, 供应商, &json!({"config":{}})),
                Err(重试配置错误::内置Provider不支持)
            ));
            assert!(matches!(
                生成编辑参数(
                    供应商,
                    重试配置修改::Provider次数 {
                        类别: 重试类别::请求,
                        次数: 0
                    },
                    "sha256:1"
                ),
                Err(重试配置错误::内置Provider不支持)
            ));
        }
    }
}
