use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// 跨 Provider 恢复既有会话时允许转发的数据范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum 转发数据范围 {
    历史提示,
    工具输出,
    历史摘要,
}

impl 转发数据范围 {
    pub fn 协议名称(self) -> &'static str {
        match self {
            Self::历史提示 => "prompts",
            Self::工具输出 => "tool_outputs",
            Self::历史摘要 => "summaries",
        }
    }
}

/// 切换核验所处阶段；仅配置写入不能视为切换成功。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum 配置验证阶段 {
    仅配置写入,
    已恢复确认,
    已实测请求确认,
}

/// 手动压缩 RPC 响应的确认状态，明确区分受理确认与模型配置确认。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum 压缩响应状态 {
    请求已受理待事件确认,
    模型配置已确认,
}

impl 配置验证阶段 {
    pub fn 协议名称(self) -> &'static str {
        match self {
            Self::仅配置写入 => "config_written_only",
            Self::已恢复确认 => "resume_confirmed",
            Self::已实测请求确认 => "request_verified",
        }
    }
}

/// Provider/模型切换及跨供应商恢复失败的责任与异常分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum 切换失败分类 {
    缺少跨供应商转发授权,
    配置域不匹配,
    压缩模型不一致,
    未确认目标配置即压缩,
    上游确认不匹配,
    残留旧供应商参数,
    认证失败,
    端点不兼容,
    额度不足,
    网络失败,
}

impl 切换失败分类 {
    pub fn 错误码(self) -> &'static str {
        match self {
            Self::缺少跨供应商转发授权 => "CODEX_CROSS_PROVIDER_CONSENT_REQUIRED",
            Self::配置域不匹配 => "CODEX_HOME_DOMAIN_MISMATCH",
            Self::压缩模型不一致 => "CODEX_COMPACTION_MODEL_MISMATCH",
            Self::未确认目标配置即压缩 => "CODEX_COMPACTION_UNCONFIRMED_TARGET",
            Self::上游确认不匹配 => "CODEX_PROVIDER_CONFIRMATION_MISMATCH",
            Self::残留旧供应商参数 => "CODEX_STALE_PROVIDER_PARAMS",
            Self::认证失败 => "CODEX_PROVIDER_AUTH_FAILED",
            Self::端点不兼容 => "CODEX_PROVIDER_ENDPOINT_INCOMPATIBLE",
            Self::额度不足 => "CODEX_PROVIDER_QUOTA_EXHAUSTED",
            Self::网络失败 => "CODEX_PROVIDER_NETWORK_ERROR",
        }
    }

    pub fn 责任归属(self) -> &'static str {
        match self {
            Self::缺少跨供应商转发授权 => "user_consent",
            Self::配置域不匹配 | Self::残留旧供应商参数 | Self::未确认目标配置即压缩 => {
                "local_config"
            }
            Self::压缩模型不一致 | Self::上游确认不匹配 => "codex_resume",
            Self::认证失败 => "auth",
            Self::端点不兼容 | Self::额度不足 => "provider_upstream",
            Self::网络失败 => "network",
        }
    }

    pub fn 默认说明(self) -> &'static str {
        match self {
            Self::缺少跨供应商转发授权 => {
                "跨 Provider 恢复旧会话前须明确展示目标端点、模型和待转发数据范围并取得授权"
            }
            Self::配置域不匹配 => "配置域 CODEX_HOME 不一致，已拒绝跨配置域读取或回退",
            Self::压缩模型不一致 => {
                "上下文压缩使用的模型或供应商与当前有效目标不一致（执行前已阻断或执行后已拒绝采信，需以恢复快照确认上下文未被污染）"
            }
            Self::未确认目标配置即压缩 => {
                "发起上下文压缩前须先通过恢复或实测请求确认当前有效目标供应商与模型，已阻断远端压缩避免旧模型改写上下文"
            }
            Self::上游确认不匹配 => {
                "上游确认的会话供应商、模型或推理档位与目标切换配置不一致"
            }
            Self::残留旧供应商参数 => "参数包含与当前目标不一致的旧供应商网关或模型覆盖",
            Self::认证失败 => "目标供应商认证失败，已保留原会话且不静默回退其他付费渠道",
            Self::端点不兼容 => "目标供应商端点不兼容当前接口，已保留原会话",
            Self::额度不足 => "目标供应商额度不足，已保留原会话且不自动切换收费渠道",
            Self::网络失败 => "目标供应商请求网络失败，已保留原会话",
        }
    }
}

/// 结构化且已脱敏的切换阻断错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct 切换错误详情 {
    pub 分类: 切换失败分类,
    pub 责任归属: &'static str,
    pub 可继续原会话: bool,
    pub 脱敏摘要: String,
}

impl 切换错误详情 {
    fn 新建(分类: 切换失败分类, 脱敏摘要: impl Into<String>) -> Self {
        Self {
            分类,
            责任归属: 分类.责任归属(),
            可继续原会话: true,
            脱敏摘要: 脱敏摘要.into(),
        }
    }
}

impl std::fmt::Display for 切换错误详情 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", self.分类.错误码(), self.脱敏摘要)
    }
}

impl std::error::Error for 切换错误详情 {}

/// 切换目标 Provider 与模型配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct 供应商目标配置 {
    pub 供应商: String,
    pub 模型: String,
    pub 端点: String,
    pub 推理强度: Option<String>,
    pub 上下文窗口: Option<u64>,
    pub 配置域路径: PathBuf,
}

/// 切换前待恢复的既有会话基线；新会话可将 `包含历史上下文` 设为 `false`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct 历史会话基线 {
    pub 会话标识: String,
    pub 原供应商: String,
    pub 原模型: String,
    pub 包含历史上下文: bool,
    pub 配置域路径: PathBuf,
}

/// 用户对跨供应商转发旧上下文的明确授权凭证。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct 跨供应商转发授权 {
    pub 会话标识: String,
    pub 目标供应商: String,
    pub 目标模型: String,
    pub 目标端点: String,
    pub 授权范围: Vec<转发数据范围>,
    pub 已明确授权: bool,
}

/// Provider/模型切换及预采样/手动压缩模型一致性核验器。
#[derive(Debug, Clone)]
pub struct 切换核验器 {
    基线: 历史会话基线,
    目标: 供应商目标配置,
    目标端点身份: String,
    需要转发授权: bool,
    脱敏端点: String,
    验证阶段: 配置验证阶段,
    历史曾实测成功: bool,
    已核验转发授权: bool,
    已获授权范围: Vec<转发数据范围>,
    最近错误: Option<切换错误详情>,
}

impl 切换核验器 {
    pub fn 新建(
        基线: 历史会话基线, 目标: 供应商目标配置
    ) -> Result<Self, 切换错误详情> {
        Self::新建含原端点(基线, 目标, None)
    }

    /// 原端点必须来自可信的会话基线；未知时保守要求转发授权。
    pub fn 新建含原端点(
        基线: 历史会话基线,
        目标: 供应商目标配置,
        原端点: Option<&str>,
    ) -> Result<Self, 切换错误详情> {
        if 基线.会话标识.trim().is_empty()
            || 目标.供应商.trim().is_empty()
            || 目标.模型.trim().is_empty()
        {
            return Err(切换错误详情::新建(
                切换失败分类::上游确认不匹配,
                "会话标识、目标供应商和目标模型不能为空",
            ));
        }
        let 目标端点身份 = 规范化目标端点身份(&目标.端点).ok_or_else(|| {
            切换错误详情::新建(
                切换失败分类::端点不兼容,
                "目标端点须为合法的 http/https 地址",
            )
        })?;
        let 脱敏端点 = 规范化并脱敏端点(&目标.端点).ok_or_else(|| {
            切换错误详情::新建(
                切换失败分类::端点不兼容,
                "目标端点须为合法的 http/https 地址",
            )
        })?;
        if 规范化配置域(&基线.配置域路径) != 规范化配置域(&目标.配置域路径)
        {
            return Err(切换错误详情::新建(
                切换失败分类::配置域不匹配,
                "原会话配置域与目标 CODEX_HOME 不一致，禁止跨配置域回退或混合状态",
            ));
        }
        let 原端点身份 = 原端点.and_then(规范化目标端点身份);
        let 需要转发授权 = 基线.包含历史上下文
            && (基线.原供应商 != 目标.供应商
                || 原端点身份.as_deref() != Some(目标端点身份.as_str()));
        Ok(Self {
            基线,
            目标,
            目标端点身份,
            需要转发授权,
            脱敏端点,
            验证阶段: 配置验证阶段::仅配置写入,
            历史曾实测成功: false,
            已核验转发授权: !需要转发授权,
            已获授权范围: Vec::new(),
            最近错误: None,
        })
    }

    pub fn 验证阶段(&self) -> 配置验证阶段 {
        self.验证阶段
    }

    pub fn 切换已实测成功(&self) -> bool {
        self.验证阶段 == 配置验证阶段::已实测请求确认 && self.最近错误.is_none()
    }

    pub fn 曾经实测通过(&self) -> bool {
        self.历史曾实测成功
    }

    pub fn 撤销转发授权(&mut self) {
        self.已核验转发授权 = !self.需要跨供应商转发授权();
        self.已获授权范围.clear();
        self.验证阶段 = 配置验证阶段::仅配置写入;
    }

    pub fn 需要跨供应商转发授权(&self) -> bool {
        self.需要转发授权
    }

    pub fn 核验恢复与转发授权(
        &mut self,
        授权: Option<&跨供应商转发授权>,
        所需范围: &[转发数据范围],
    ) -> Result<(), 切换错误详情> {
        if !self.需要跨供应商转发授权() {
            self.已核验转发授权 = true;
            self.已获授权范围 = 所需范围.to_vec();
            return Ok(());
        }
        // 默认拒绝语义：重新校验前先使既有跨供应商授权失效。
        self.已核验转发授权 = false;
        self.已获授权范围.clear();
        let Some(凭证) = 授权 else {
            return self.记录失败(
                切换失败分类::缺少跨供应商转发授权,
                切换失败分类::缺少跨供应商转发授权.默认说明(),
            );
        };
        let 凭证端点 = 规范化目标端点身份(&凭证.目标端点);
        if !凭证.已明确授权
            || 所需范围.is_empty()
            || 凭证.授权范围.is_empty()
            || 凭证.会话标识 != self.基线.会话标识
            || 凭证.目标供应商 != self.目标.供应商
            || 凭证.目标模型 != self.目标.模型
            || 凭证端点.as_deref() != Some(self.目标端点身份.as_str())
            || !所需范围
                .iter()
                .all(|项| 凭证.授权范围.iter().any(|已授| 已授 == 项))
        {
            return self.记录失败(
                切换失败分类::缺少跨供应商转发授权,
                "跨 Provider 转发授权缺失、已失效或与目标会话、端点、模型及数据范围不匹配",
            );
        }
        self.已核验转发授权 = true;
        self.已获授权范围 = 凭证.授权范围.clone();
        Ok(())
    }

    fn 确保操作已获授权(
        &mut self,
        所需范围: &[转发数据范围],
        阻断说明: &str,
    ) -> Result<(), 切换错误详情> {
        if !self.需要跨供应商转发授权() {
            return Ok(());
        }
        let 范围有效 = self.已核验转发授权
            && !所需范围.is_empty()
            && !self.已获授权范围.is_empty()
            && 所需范围
                .iter()
                .all(|项| self.已获授权范围.iter().any(|已授| 已授 == 项));
        if !范围有效 {
            self.已核验转发授权 = false;
            self.已获授权范围.clear();
            return self.记录失败(切换失败分类::缺少跨供应商转发授权, 阻断说明);
        }
        Ok(())
    }

    pub fn 构造安全恢复参数(
        &mut self,
        工作目录: &str,
        附加参数: Option<&Map<String, Value>>,
    ) -> Result<Value, 切换错误详情> {
        self.确保操作已获授权(
            &[转发数据范围::历史提示],
            切换失败分类::缺少跨供应商转发授权.默认说明(),
        )?;
        let mut 参数 = Map::new();
        if let Some(额外) = 附加参数 {
            for (键, 值) in 额外 {
                match 键.as_str() {
                    "history" if !值.is_null() => {
                        return Err(self
                            .记录失败(
                                切换失败分类::残留旧供应商参数,
                                "恢复请求不得通过历史参数替换已授权会话",
                            )
                            .unwrap_err());
                    }
                    "path" if !值.is_null() && 值.as_str() != Some("") => {
                        return Err(self
                            .记录失败(
                                切换失败分类::残留旧供应商参数,
                                "恢复请求不得通过路径参数替换已授权会话",
                            )
                            .unwrap_err());
                    }
                    "modelProvider" if 值.as_str() != Some(self.目标.供应商.as_str()) => {
                        return Err(self
                            .记录失败(
                                切换失败分类::残留旧供应商参数,
                                "附加参数中检测到旧 modelProvider 残留，已拒绝发送",
                            )
                            .unwrap_err());
                    }
                    "model" if 值.as_str() != Some(self.目标.模型.as_str()) => {
                        return Err(self
                            .记录失败(
                                切换失败分类::残留旧供应商参数,
                                "附加参数中检测到旧 model 残留，已拒绝发送",
                            )
                            .unwrap_err());
                    }
                    "baseUrl" | "base_url" | "gatewayUrl" => {
                        let 规范 = 值.as_str().and_then(规范化目标端点身份);
                        if 规范.as_deref() != Some(self.目标端点身份.as_str()) {
                            return Err(self
                                .记录失败(
                                    切换失败分类::残留旧供应商参数,
                                    "附加参数中检测到旧网关或不一致端点残留，已拒绝发送",
                                )
                                .unwrap_err());
                        }
                    }
                    "apiKey" | "api_key" | "authToken" | "authorization" | "headers" => {
                        // 不透传旧调用方的明文认证头或旧 Provider 凭据键。
                    }
                    _ => {
                        参数.insert(键.clone(), 值.clone());
                    }
                }
            }
        }
        参数.insert("threadId".to_owned(), json!(self.基线.会话标识));
        参数.insert("cwd".to_owned(), json!(工作目录));
        参数.insert("model".to_owned(), json!(self.目标.模型));
        参数.insert("modelProvider".to_owned(), json!(self.目标.供应商));
        if let Some(强度) = &self.目标.推理强度 {
            let 配置 = 参数.entry("config").or_insert_with(|| json!({}));
            let Some(配置) = 配置.as_object_mut() else {
                return Err(self
                    .记录失败(
                        切换失败分类::残留旧供应商参数,
                        "恢复配置必须是对象，已拒绝发送",
                    )
                    .unwrap_err());
            };
            配置.insert("model_reasoning_effort".to_owned(), json!(强度));
        }
        Ok(Value::Object(参数))
    }

    pub fn 构造安全手动压缩参数(&mut self) -> Result<Value, 切换错误详情> {
        self.确保操作已获授权(
            &[
                转发数据范围::历史提示,
                转发数据范围::工具输出,
                转发数据范围::历史摘要,
            ],
            "未取得包含历史提示、工具输出与摘要范围的跨 Provider 转发授权前禁止发起上下文压缩",
        )?;
        if self.验证阶段 == 配置验证阶段::仅配置写入 {
            return Err(self
                .记录失败(
                    切换失败分类::未确认目标配置即压缩,
                    切换失败分类::未确认目标配置即压缩.默认说明(),
                )
                .unwrap_err());
        }
        Ok(json!({"threadId": self.基线.会话标识}))
    }

    pub fn 核验恢复响应(&mut self, 响应: &Value) -> Result<(), 切换错误详情> {
        self.确保操作已获授权(
            &[转发数据范围::历史提示],
            切换失败分类::缺少跨供应商转发授权.默认说明(),
        )?;
        let 会话 = 响应
            .pointer("/thread/id")
            .or_else(|| 响应.get("threadId"))
            .and_then(Value::as_str);
        let 供应商 = 响应
            .pointer("/thread/modelProvider")
            .or_else(|| 响应.get("modelProvider"))
            .and_then(Value::as_str);
        let 模型 = 响应
            .pointer("/thread/model")
            .or_else(|| 响应.get("model"))
            .and_then(Value::as_str);
        if 会话 != Some(self.基线.会话标识.as_str())
            || 供应商 != Some(self.目标.供应商.as_str())
            || 模型 != Some(self.目标.模型.as_str())
        {
            return self.记录失败(
                切换失败分类::上游确认不匹配,
                "恢复响应中的会话、供应商或模型与当前切换目标不一致",
            );
        }
        if let Some(期望强度) = self.目标.推理强度.as_deref() {
            let 实际强度 = 响应
                .pointer("/thread/reasoningEffort")
                .or_else(|| 响应.get("reasoningEffort"))
                .and_then(Value::as_str);
            if 实际强度 != Some(期望强度) {
                return self.记录失败(
                    切换失败分类::上游确认不匹配,
                    "恢复响应中的推理强度缺失或与当前目标配置不一致",
                );
            }
        }
        if self.验证阶段 == 配置验证阶段::仅配置写入 {
            self.验证阶段 = 配置验证阶段::已恢复确认;
        }
        self.最近错误 = None;
        Ok(())
    }

    pub fn 核验压缩响应(
        &mut self,
        响应: &Value,
    ) -> Result<压缩响应状态, 切换错误详情> {
        self.确保操作已获授权(
            &[
                转发数据范围::历史提示,
                转发数据范围::工具输出,
                转发数据范围::历史摘要,
            ],
            "未取得包含历史提示、工具输出与摘要范围的跨 Provider 转发授权前禁止采信上下文压缩响应",
        )?;
        let 包含模型或供应商 = 提取文本字段(
            响应,
            &[
                "/model",
                "/params/model",
                "/contextCompaction/model",
                "/params/contextCompaction/model",
                "/turn/model",
                "/params/turn/model",
                "/modelProvider",
                "/params/modelProvider",
                "/contextCompaction/modelProvider",
                "/params/contextCompaction/modelProvider",
                "/params/provider",
            ],
        )
        .is_some();
        if 包含模型或供应商 {
            self.核验压缩事件模型一致(响应)?;
            return Ok(压缩响应状态::模型配置已确认);
        }
        Ok(压缩响应状态::请求已受理待事件确认)
    }

    pub fn 核验压缩事件模型一致(
        &mut self,
        载荷: &Value,
    ) -> Result<(), 切换错误详情> {
        self.确保操作已获授权(
            &[
                转发数据范围::历史提示,
                转发数据范围::工具输出,
                转发数据范围::历史摘要,
            ],
            "未取得包含历史提示、工具输出与摘要范围的跨 Provider 转发授权前拒绝执行或采信上下文压缩",
        )?;
        let 线程 = 提取文本字段(载荷, &["/params/threadId", "/threadId", "/thread/id"]);
        if let Some(标识) = 线程
            && 标识 != self.基线.会话标识
        {
            return self.记录失败(
                切换失败分类::压缩模型不一致,
                "压缩事件关联的会话标识与当前切换会话不匹配",
            );
        }
        let 实际模型 = 提取文本字段(
            载荷,
            &[
                "/params/model",
                "/params/contextCompaction/model",
                "/contextCompaction/model",
                "/params/turn/model",
                "/turn/model",
                "/model",
            ],
        );
        let 实际供应商 = 提取文本字段(
            载荷,
            &[
                "/params/modelProvider",
                "/params/contextCompaction/modelProvider",
                "/contextCompaction/modelProvider",
                "/params/provider",
                "/modelProvider",
            ],
        );
        if 实际模型 != Some(self.目标.模型.as_str()) {
            return self.记录失败(
                切换失败分类::压缩模型不一致,
                "预采样或手动压缩使用的模型与当前有效目标模型不一致，已拒绝采信后续结果",
            );
        }
        if 实际供应商 != Some(self.目标.供应商.as_str()) {
            return self.记录失败(
                切换失败分类::压缩模型不一致,
                "预采样或手动压缩缺少供应商确认信息，或确认的供应商与当前有效目标供应商不一致",
            );
        }
        Ok(())
    }

    pub fn 记录上游请求错误(
        &mut self,
        分类: 切换失败分类,
        脱敏摘要: &str,
    ) -> 切换错误详情 {
        self.记录失败(分类, 脱敏摘要).unwrap_err()
    }

    pub fn 记录实际请求结果(
        &mut self,
        成功: bool,
        确认供应商: Option<&str>,
        确认模型: Option<&str>,
        失败分类: Option<切换失败分类>,
    ) -> Result<(), 切换错误详情> {
        self.确保操作已获授权(
            &[转发数据范围::历史提示],
            切换失败分类::缺少跨供应商转发授权.默认说明(),
        )?;
        if 成功 {
            if 确认供应商 == Some(self.目标.供应商.as_str())
                && 确认模型 == Some(self.目标.模型.as_str())
            {
                self.验证阶段 = 配置验证阶段::已实测请求确认;
                self.历史曾实测成功 = true;
                self.最近错误 = None;
                return Ok(());
            }
            return self.记录失败(
                切换失败分类::上游确认不匹配,
                "实际请求返回的供应商或模型未匹配切换目标，拒绝按配置写入宣称成功",
            );
        }
        let 分类 = 失败分类.unwrap_or(切换失败分类::网络失败);
        self.记录失败(分类, 分类.默认说明())
    }

    pub fn 脱敏证据(&self) -> Value {
        let 范围列表: Vec<&'static str> = self
            .已获授权范围
            .iter()
            .copied()
            .map(转发数据范围::协议名称)
            .collect();
        let 错误 = self.最近错误.as_ref().map(|详情| {
            json!({
                "code": 详情.分类.错误码(),
                "owner": 详情.责任归属,
                "originalSessionPreserved": 详情.可继续原会话,
                "summary": 详情.脱敏摘要,
            })
        });
        json!({
            "threadId": self.基线.会话标识,
            "stage": self.验证阶段.协议名称(),
            "requestVerified": self.切换已实测成功(),
            "everRequestVerified": self.历史曾实测成功,
            "fromProvider": self.基线.原供应商,
            "fromModel": self.基线.原模型,
            "targetProvider": self.目标.供应商,
            "targetModel": self.目标.模型,
            "targetEndpoint": self.脱敏端点,
            "requiresForwardConsent": self.需要跨供应商转发授权(),
            "consentVerified": self.已核验转发授权,
            "approvedScopes": 范围列表,
            "lastError": 错误,
        })
    }

    fn 记录失败(
        &mut self, 分类: 切换失败分类, 摘要: &str
    ) -> Result<(), 切换错误详情> {
        if self.验证阶段 == 配置验证阶段::已实测请求确认 {
            self.历史曾实测成功 = true;
            self.验证阶段 = 配置验证阶段::已恢复确认;
        }
        if matches!(
            分类,
            切换失败分类::缺少跨供应商转发授权
                | 切换失败分类::配置域不匹配
                | 切换失败分类::上游确认不匹配
        ) {
            self.验证阶段 = 配置验证阶段::仅配置写入;
        }
        let 详情 = 切换错误详情::新建(分类, 摘要);
        self.最近错误 = Some(详情.clone());
        Err(详情)
    }
}

fn 提取文本字段<'a>(值: &'a Value, 路径列表: &[&str]) -> Option<&'a str> {
    路径列表
        .iter()
        .find_map(|指针| 值.pointer(指针).and_then(Value::as_str))
        .filter(|文本| !文本.is_empty())
}

fn 规范化配置域(路径: &Path) -> String {
    let 原始 = 路径.to_string_lossy().replace('\\', "/");
    let 去除尾斜杠 = 原始.trim_end_matches('/');
    #[cfg(windows)]
    {
        去除尾斜杠.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        去除尾斜杠.to_owned()
    }
}

fn 规范化目标端点身份(原始: &str) -> Option<String> {
    let 修剪 = 原始.trim();
    let (协议, 余下) = if let Some(rest) = 修剪.strip_prefix("https://") {
        ("https", rest)
    } else {
        ("http", 修剪.strip_prefix("http://")?)
    };
    let 无片段 = 余下.split('#').next().unwrap_or("");
    let (地址, 查询) = 无片段
        .split_once('?')
        .map_or((无片段, None), |(地址, 查询)| (地址, Some(查询)));
    let (权威段, 路径段) = 地址
        .split_once('/')
        .map_or((地址, ""), |(authority, path)| (authority, path));
    let (用户信息, 主机端口) = 权威段
        .rsplit_once('@')
        .map_or((None, 权威段), |(用户信息, 主机端口)| {
            (Some(用户信息), 主机端口)
        });
    if 主机端口.is_empty() || 主机端口.chars().any(char::is_whitespace) {
        return None;
    }
    let 规范路径 = 路径段.trim_end_matches('/');
    let mut 身份 = format!("{协议}://{}", 主机端口.to_ascii_lowercase());
    if !规范路径.is_empty() {
        身份.push('/');
        身份.push_str(规范路径);
    }
    // 用户信息和查询参数可能包含凭据，仅将其摘要用于身份比较。
    if 用户信息.is_some() || 查询.is_some() {
        let 摘要 = Sha256::digest(
            serde_json::to_vec(&(用户信息, 查询)).expect("strings are serializable"),
        );
        身份.push_str(&format!(
            "#{}",
            摘要
                .iter()
                .map(|字节| format!("{字节:02x}"))
                .collect::<String>()
        ));
    }
    Some(身份)
}

fn 规范化并脱敏端点(原始: &str) -> Option<String> {
    let 修剪 = 原始.trim();
    let (协议, 余下) = if let Some(rest) = 修剪.strip_prefix("https://") {
        ("https", rest)
    } else {
        ("http", 修剪.strip_prefix("http://")?)
    };
    let 权威段 = 余下.split(['/', '?', '#']).next().unwrap_or("");
    let 主机端口 = 权威段.rsplit('@').next().unwrap_or("");
    if 主机端口.is_empty() || 主机端口.chars().any(char::is_whitespace) {
        return None;
    }
    Some(format!("{协议}://{}", 主机端口.to_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn 测试配置域() -> PathBuf {
        PathBuf::from("/tmp/codex-home-isolated")
    }

    fn 测试基线(原供应商: &str, 原模型: &str, 包含历史: bool) -> 历史会话基线 {
        历史会话基线 {
            会话标识: "thread-switch-1".into(),
            原供应商: 原供应商.into(),
            原模型: 原模型.into(),
            包含历史上下文: 包含历史,
            配置域路径: 测试配置域(),
        }
    }

    fn 测试目标(供应商: &str, 模型: &str, 端点: &str) -> 供应商目标配置 {
        供应商目标配置 {
            供应商: 供应商.into(),
            模型: 模型.into(),
            端点: 端点.into(),
            推理强度: Some("medium".into()),
            上下文窗口: Some(128_000),
            配置域路径: 测试配置域(),
        }
    }

    #[test]
    fn 跨供应商恢复旧会话未经明确授权须阻断恢复与压缩且不宣称成功() {
        let mut 核验 = 切换核验器::新建(
            测试基线("ikuncode", "gpt-6.1-terra", true),
            测试目标(
                "deepseek",
                "deepseek-chat",
                "https://user:secret@api.deepseek.com/v1?key=raw",
            ),
        )
        .unwrap();
        assert!(核验.需要跨供应商转发授权());
        assert_eq!(核验.验证阶段(), 配置验证阶段::仅配置写入);
        assert!(!核验.切换已实测成功());

        let 未授权恢复 = 核验.核验恢复与转发授权(None, &[转发数据范围::历史提示]);
        assert_eq!(
            未授权恢复.unwrap_err().分类,
            切换失败分类::缺少跨供应商转发授权
        );
        assert_eq!(
            核验.构造安全恢复参数(".", None).unwrap_err().分类,
            切换失败分类::缺少跨供应商转发授权
        );
        assert_eq!(
            核验.构造安全手动压缩参数().unwrap_err().分类,
            切换失败分类::缺少跨供应商转发授权
        );

        let 证据 = 核验.脱敏证据();
        assert_eq!(证据["targetEndpoint"], "https://api.deepseek.com");
        assert!(!证据.to_string().contains("secret"));
        assert!(!证据.to_string().contains("raw"));
    }

    #[test]
    fn 双向切换同供应商换模型与压缩模型一致及实测确认全链路() {
        // 同供应商换模型无需跨供应商转发授权
        let mut 同源 = 切换核验器::新建含原端点(
            测试基线("ikuncode", "gpt-6.1-terra", true),
            测试目标("ikuncode", "gpt-6.1-flash", "https://api.ikun.example/v1"),
            Some("https://api.ikun.example/v1"),
        )
        .unwrap();
        assert!(!同源.需要跨供应商转发授权());
        同源.核验恢复与转发授权(None, &[]).unwrap();

        // 跨供应商双向切换（授权精确匹配范围、端点与模型）
        let mut 跨源 = 切换核验器::新建(
            测试基线("ikuncode", "gpt-6.1-terra", true),
            测试目标(
                "deepseek",
                "deepseek-chat",
                "https://api.deepseek.example/v1",
            ),
        )
        .unwrap();
        let 授权 = 跨供应商转发授权 {
            会话标识: "thread-switch-1".into(),
            目标供应商: "deepseek".into(),
            目标模型: "deepseek-chat".into(),
            目标端点: "https://api.deepseek.example/v1".into(),
            授权范围: vec![
                转发数据范围::历史提示,
                转发数据范围::工具输出,
                转发数据范围::历史摘要,
            ],
            已明确授权: true,
        };
        跨源
            .核验恢复与转发授权(
                Some(&授权),
                &[
                    转发数据范围::历史提示,
                    转发数据范围::工具输出,
                    转发数据范围::历史摘要,
                ],
            )
            .unwrap();

        let mut 额外 = Map::new();
        额外.insert("apiKey".into(), json!("stale-secret"));
        额外.insert("persistExtendedHistory".into(), json!(true));
        额外.insert(
            "config".into(),
            json!({"model_reasoning_effort":"low", "other":"preserved"}),
        );
        let 恢复载荷 = 跨源.构造安全恢复参数("/repo", Some(&额外)).unwrap();
        assert!(恢复载荷.get("apiKey").is_none());
        assert_eq!(恢复载荷["modelProvider"], "deepseek");
        assert_eq!(恢复载荷["model"], "deepseek-chat");
        assert_eq!(恢复载荷["config"]["model_reasoning_effort"], "medium");
        assert_eq!(恢复载荷["config"]["other"], "preserved");
        assert!(恢复载荷.get("reasoningEffort").is_none());

        // 仅配置写入后仍未确认成功
        assert!(!跨源.切换已实测成功());
        跨源
            .核验恢复响应(&json!({
                "thread": {
                    "id": "thread-switch-1",
                    "modelProvider": "deepseek",
                    "model": "deepseek-chat",
                    "reasoningEffort": "medium"
                }
            }))
            .unwrap();
        assert_eq!(跨源.验证阶段(), 配置验证阶段::已恢复确认);
        assert!(!跨源.切换已实测成功());

        // 若预采样压缩回退到旧模型 gpt-6.1-terra，立即识别为压缩模型不一致
        let 压缩错误 = 跨源
            .核验压缩事件模型一致(&json!({
                "method": "thread/compacted",
                "params": {
                    "threadId": "thread-switch-1",
                    "modelProvider": "ikuncode",
                    "model": "gpt-6.1-terra"
                }
            }))
            .unwrap_err();
        assert_eq!(压缩错误.分类, 切换失败分类::压缩模型不一致);

        // 目标模型压缩与实际请求确认均通过
        let 压缩参数 = 跨源.构造安全手动压缩参数().unwrap();
        assert_eq!(压缩参数, json!({"threadId":"thread-switch-1"}));
        跨源
            .核验压缩事件模型一致(&json!({
                "method": "thread/compacted",
                "params": {
                    "threadId": "thread-switch-1",
                    "modelProvider": "deepseek",
                    "model": "deepseek-chat"
                }
            }))
            .unwrap();
        跨源
            .记录实际请求结果(true, Some("deepseek"), Some("deepseek-chat"), None)
            .unwrap();
        assert!(跨源.切换已实测成功());
        assert!(跨源.曾经实测通过());

        // 后续校验失败后，仅保留历史曾通过标记，当前切换成功状态须降级
        let 无供应商 = 跨源
            .核验压缩响应(&json!({"model": "deepseek-chat"}))
            .unwrap_err();
        assert_eq!(无供应商.分类, 切换失败分类::压缩模型不一致);
        assert!(!跨源.切换已实测成功());
        assert!(跨源.曾经实测通过());
        let 降级证据 = 跨源.脱敏证据();
        assert_eq!(降级证据["requestVerified"], false);
        assert_eq!(降级证据["everRequestVerified"], true);

        // 撤销或无效重授权会立即废止此前授权，采用默认拒绝语义
        let 未授压缩 = 切换核验器::新建(
            测试基线("ikuncode", "gpt-6.1-terra", true),
            测试目标(
                "deepseek",
                "deepseek-chat",
                "https://api.deepseek.example/v1",
            ),
        )
        .unwrap();
        let _ = 跨源.核验恢复与转发授权(
            Some(&跨供应商转发授权 {
                目标端点: "https://api.deepseek.example/v2".into(),
                ..授权.clone()
            }),
            &[转发数据范围::历史提示],
        );
        assert_eq!(
            跨源.构造安全手动压缩参数().unwrap_err().分类,
            切换失败分类::缺少跨供应商转发授权
        );
        drop(未授压缩);
    }

    #[test]
    fn 原端点未知或同供应商切换端点时要求明确转发授权() {
        let 基线 = 测试基线("ikuncode", "旧模型", true);
        let 目标 = 测试目标("ikuncode", "新模型", "https://api.example/v2");
        let 未知 = 切换核验器::新建(基线.clone(), 目标.clone()).unwrap();
        assert!(未知.需要跨供应商转发授权());
        let 已改变 = 切换核验器::新建含原端点(
            基线.clone(),
            目标.clone(),
            Some("https://api.example/v1"),
        )
        .unwrap();
        assert!(已改变.需要跨供应商转发授权());
        let 相同 = 切换核验器::新建含原端点(基线, 目标, Some("https://API.EXAMPLE/v2/")).unwrap();
        assert!(!相同.需要跨供应商转发授权());
        assert_ne!(
            规范化目标端点身份("https://user:secret@api.example/v2?tenant=one"),
            规范化目标端点身份("https://user:secret@api.example/v2?tenant=two"),
        );
        let 身份 = 规范化目标端点身份("https://user:secret@api.example/v2?token=private").unwrap();
        assert!(!身份.contains("secret"));
        assert!(!身份.contains("private"));
    }

    #[test]
    fn 配置域隔离与残留旧网关参数及上游失败保留原会话() {
        let 域隔离 = 切换核验器::新建(
            测试基线("ikuncode", "gpt-6.1-terra", true),
            供应商目标配置 {
                配置域路径: PathBuf::from("/tmp/other-codex-home"),
                ..测试目标("deepseek", "deepseek-chat", "https://api.deepseek.example")
            },
        );
        assert_eq!(域隔离.unwrap_err().分类, 切换失败分类::配置域不匹配);

        let mut 核验 = 切换核验器::新建(
            测试基线("deepseek", "deepseek-chat", false),
            测试目标("ikuncode", "gpt-6.1-terra", "https://api.ikun.example"),
        )
        .unwrap();
        let mut 残留 = Map::new();
        残留.insert("baseUrl".into(), json!("https://api.deepseek.example"));
        assert_eq!(
            核验.构造安全恢复参数(".", Some(&残留)).unwrap_err().分类,
            切换失败分类::残留旧供应商参数
        );

        for (键, 值) in [("history", json!([])), ("path", json!("/other/session"))] {
            let mut 附加 = Map::new();
            附加.insert(键.into(), 值);
            assert_eq!(
                核验.构造安全恢复参数(".", Some(&附加)).unwrap_err().分类,
                切换失败分类::残留旧供应商参数
            );
        }

        let 配额错误 = 核验
            .记录实际请求结果(false, None, None, Some(切换失败分类::额度不足))
            .unwrap_err();
        assert_eq!(配额错误.分类, 切换失败分类::额度不足);
        assert!(配额错误.可继续原会话);
        assert!(!核验.切换已实测成功());
    }
}
