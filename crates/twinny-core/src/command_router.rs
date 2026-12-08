use serde_json::{Value, json};
use std::collections::HashMap;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct 仓库身份 {
    所有者: String,
    名称: String,
}

impl 仓库身份 {
    pub fn 解析(值: &str) -> Result<Self, 命令错误> {
        let Some((所有者, 名称)) = 值.split_once('/') else {
            return Err(命令错误::无效仓库(值.into()));
        };
        if 所有者.is_empty()
            || 名称.is_empty()
            || matches!(所有者, "." | "..")
            || matches!(名称, "." | "..")
            || 所有者.contains('/')
            || 名称.contains('/')
            || 所有者.chars().any(char::is_whitespace)
            || 名称.chars().any(char::is_whitespace)
        {
            return Err(命令错误::无效仓库(值.into()));
        }
        Ok(Self {
            所有者: 所有者.into(),
            名称: 名称.into(),
        })
    }

    pub fn 所有者(&self) -> &str {
        &self.所有者
    }

    pub fn 名称(&self) -> &str {
        &self.名称
    }

    pub fn 全名(&self) -> String {
        format!("{}/{}", self.所有者, self.名称)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct 拉取请求键 {
    pub 仓库: 仓库身份,
    pub 编号: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum 审查类型 {
    增量,
    完整,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum 严重度 {
    严重,
    高,
    中,
    低,
    未知,
}

impl 严重度 {
    pub fn 解析(值: &str) -> Option<Self> {
        match 值.trim().to_ascii_lowercase().as_str() {
            "critical" => Some(Self::严重),
            "high" => Some(Self::高),
            "medium" => Some(Self::中),
            "low" => Some(Self::低),
            "unknown" => Some(Self::未知),
            _ => None,
        }
    }

    pub fn 名称(self) -> &'static str {
        match self {
            Self::严重 => "critical",
            Self::高 => "high",
            Self::中 => "medium",
            Self::低 => "low",
            Self::未知 => "unknown",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct 目标覆盖 {
    pub 仓库: Option<仓库身份>,
    pub 拉取请求: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct 意见筛选 {
    pub 仅新增: bool,
    pub 仅未解决: bool,
    pub 严重度: Vec<严重度>,
    pub 页码: Option<usize>,
    pub 偏移: Option<usize>,
    pub 快照: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct 审查请求 {
    pub 类型: 审查类型,
    pub 目标: 目标覆盖,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kody命令 {
    工作台 {
        目标: 目标覆盖,
    },
    帮助 {
        主题: Option<String>,
    },
    状态 {
        目标: 目标覆盖,
    },
    同步 {
        目标: 目标覆盖,
    },
    意见 {
        目标: 目标覆盖,
        筛选: 意见筛选,
    },
    审查(审查请求),
    业务审查 {
        目标: 目标覆盖,
    },
    规则 {
        目标: 目标覆盖,
    },
    修复 {
        意见标识: String,
    },
    历史 {
        目标: 目标覆盖,
    },
    报告 {
        目标: 目标覆盖,
    },
    诊断,
    配置,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum 命令 {
    Kody(Kody命令),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum 交付阶段 {
    P0,
    P1,
    P2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct 命令规格 {
    pub 名称: &'static str,
    pub 阶段: 交付阶段,
    pub 摘要: &'static str,
}

pub const KODY命令清单: &[命令规格] = &[
    命令规格 {
        名称: "/kody",
        阶段: 交付阶段::P0,
        摘要: "打开审查工作台并显示当前上下文",
    },
    命令规格 {
        名称: "/kody help",
        阶段: 交付阶段::P0,
        摘要: "显示命令、参数和能力",
    },
    命令规格 {
        名称: "/kody status",
        阶段: 交付阶段::P0,
        摘要: "显示当前 HEAD、审查覆盖和门禁",
    },
    命令规格 {
        名称: "/kody sync",
        阶段: 交付阶段::P0,
        摘要: "增量同步审查评论与线程",
    },
    命令规格 {
        名称: "/kody findings",
        阶段: 交付阶段::P0,
        摘要: "筛选并汇总审查意见",
    },
    命令规格 {
        名称: "/kody review",
        阶段: 交付阶段::P0,
        摘要: "触发或复用增量审查",
    },
    命令规格 {
        名称: "/kody business",
        阶段: 交付阶段::P1,
        摘要: "按需执行业务逻辑审查",
    },
    命令规格 {
        名称: "/kody rules",
        阶段: 交付阶段::P1,
        摘要: "只读显示实际生效规则",
    },
    命令规格 {
        名称: "/kody fix",
        阶段: 交付阶段::P1,
        摘要: "将选定意见交给当前 Codex Thread",
    },
    命令规格 {
        名称: "/kody history",
        阶段: 交付阶段::P2,
        摘要: "按 PR 和 SHA 查询历史审查",
    },
    命令规格 {
        名称: "/kody report",
        阶段: 交付阶段::P2,
        摘要: "生成带证据链接的审查报告",
    },
    命令规格 {
        名称: "/kody doctor",
        阶段: 交付阶段::P2,
        摘要: "诊断 CLI、认证、权限和连通性",
    },
    命令规格 {
        名称: "/kody config",
        阶段: 交付阶段::P2,
        摘要: "只读显示有效集成配置",
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kody能力 {
    pub cli可用: bool,
    pub cli版本: Option<String>,
    pub github可用: bool,
    pub 已认证: bool,
    pub 可触发增量审查: bool,
    pub 可触发完整审查: bool,
}

impl Kody能力 {
    pub fn 确认可执行(&self, 命令: &Kody命令) -> Result<(), 命令错误> {
        if !self.cli可用 && !matches!(命令, Kody命令::帮助 { .. }) {
            return Err(命令错误::能力不可用("Kodus CLI"));
        }
        if requires_github(命令) && !self.github可用 {
            return Err(命令错误::能力不可用("GitHub API"));
        }
        if requires_github(命令) && !self.已认证 {
            return Err(命令错误::能力不可用("GitHub 认证"));
        }
        match 命令 {
            Kody命令::审查(请求) if 请求.类型 == 审查类型::完整 && !self.可触发完整审查 => {
                Err(命令错误::能力不可用("完整审查"))
            }
            Kody命令::审查(_) if !self.可触发增量审查 => {
                Err(命令错误::能力不可用("增量审查"))
            }
            _ => Ok(()),
        }
    }
}

pub fn 命令清单协议值() -> Value {
    Value::Array(
        KODY命令清单
            .iter()
            .map(|规格| {
                json!({
                    "name": 规格.名称,
                    "phase": match 规格.阶段 {
                        交付阶段::P0 => "P0",
                        交付阶段::P1 => "P1",
                        交付阶段::P2 => "P2",
                    },
                    "description": 规格.摘要,
                })
            })
            .collect(),
    )
}

pub fn 能力协议值(能力: &Kody能力) -> Value {
    json!({
        "kodusCli": {
            "available": 能力.cli可用,
            "version": 能力.cli版本,
        },
        "github": {
            "available": 能力.github可用,
            "authenticated": 能力.已认证,
        },
        "review": {
            "incremental": 能力.可触发增量审查,
            "full": 能力.可触发完整审查,
        }
    })
}

pub fn 命令协议值(命令: &命令) -> Value {
    match 命令 {
        命令::Kody(命令) => json!({
            "namespace": "kody",
            "command": kody命令协议值(命令),
        }),
    }
}

fn kody命令协议值(命令: &Kody命令) -> Value {
    match 命令 {
        Kody命令::工作台 { 目标 } => json!({
            "action": "workbench",
            "target": 目标协议值(目标),
        }),
        Kody命令::帮助 { 主题 } => json!({
            "action": "help",
            "topic": 主题,
            "commands": 命令清单协议值(),
        }),
        Kody命令::状态 { 目标 } => json!({
            "action": "status",
            "target": 目标协议值(目标),
        }),
        Kody命令::同步 { 目标 } => json!({
            "action": "sync",
            "target": 目标协议值(目标),
        }),
        Kody命令::意见 { 目标, 筛选 } => json!({
            "action": "findings",
            "target": 目标协议值(目标),
            "filter": {
                "newOnly": 筛选.仅新增,
                "unresolvedOnly": 筛选.仅未解决,
                "page": 筛选.页码,
                "offset": 筛选.偏移,
                "snapshot": 筛选.快照,
                "severity": 筛选.严重度.iter().map(|等级| match 等级 {
                    严重度::严重 => "critical",
                    严重度::高 => "high",
                    严重度::中 => "medium",
                    严重度::低 => "low",
                    严重度::未知 => "unknown",
                }).collect::<Vec<_>>(),
            }
        }),
        Kody命令::审查(请求) => json!({
            "action": "review",
            "type": match 请求.类型 {
                审查类型::增量 => "incremental",
                审查类型::完整 => "full",
            },
            "target": 目标协议值(&请求.目标),
        }),
        Kody命令::业务审查 { 目标 } => json!({
            "action": "business",
            "target": 目标协议值(目标),
        }),
        Kody命令::规则 { 目标 } => json!({
            "action": "rules",
            "target": 目标协议值(目标),
        }),
        Kody命令::修复 { 意见标识 } => json!({
            "action": "fix",
            "findingId": 意见标识,
        }),
        Kody命令::历史 { 目标 } => json!({
            "action": "history",
            "target": 目标协议值(目标),
        }),
        Kody命令::报告 { 目标 } => json!({
            "action": "report",
            "target": 目标协议值(目标),
        }),
        Kody命令::诊断 => json!({"action": "doctor"}),
        Kody命令::配置 => json!({"action": "config"}),
    }
}

fn 目标协议值(目标: &目标覆盖) -> Value {
    json!({
        "repository": 目标.仓库.as_ref().map(仓库身份::全名),
        "pullRequest": 目标.拉取请求,
    })
}

fn requires_github(命令: &Kody命令) -> bool {
    matches!(
        命令,
        Kody命令::状态 { .. }
            | Kody命令::同步 { .. }
            | Kody命令::意见 { .. }
            | Kody命令::审查(_)
            | Kody命令::业务审查 { .. }
            | Kody命令::规则 { .. }
            | Kody命令::历史 { .. }
            | Kody命令::报告 { .. }
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct 审查请求签名 {
    pub 头提交: String,
    pub 配置指纹: String,
    pub 范围指纹: String,
    pub 类型: 审查类型,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct 完成审查 {
    pub 签名: 审查请求签名,
    pub 已审提交: String,
    pub 来源链接: String,
    pub 远端运行标识: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum 活动审查状态 {
    排队中,
    进行中,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct 活动审查 {
    签名: 审查请求签名,
    状态: 活动审查状态,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum 审查请求决定 {
    开始请求,
    复用完成(完成审查),
    观察进行中 { 兼容回执: bool },
    观察排队 { 兼容回执: bool },
}

#[derive(Debug, Clone, Default)]
pub struct 审查协调器 {
    活动: HashMap<拉取请求键, 活动审查>,
    完成: HashMap<拉取请求键, Vec<完成审查>>,
}

impl 审查协调器 {
    pub fn 请求审查(
        &mut self, 键: 拉取请求键, 签名: 审查请求签名
    ) -> 审查请求决定 {
        if let Some(活动) = self.活动.get(&键) {
            return match 活动.状态 {
                活动审查状态::排队中 => 审查请求决定::观察排队 {
                    兼容回执: 活动.签名 == 签名,
                },
                活动审查状态::进行中 => 审查请求决定::观察进行中 {
                    兼容回执: 活动.签名 == 签名,
                },
            };
        }
        if let Some(完成) = self
            .完成
            .get(&键)
            .and_then(|列表| 列表.iter().rev().find(|完成| 完成.签名 == 签名))
        {
            return 审查请求决定::复用完成(完成.clone());
        }
        self.活动.insert(
            键,
            活动审查 {
                签名,
                状态: 活动审查状态::进行中,
            },
        );
        审查请求决定::开始请求
    }

    pub fn 标记排队(&mut self, 键: &拉取请求键) {
        if let Some(活动) = self.活动.get_mut(键) {
            活动.状态 = 活动审查状态::排队中;
        }
    }

    pub fn 标记进行中(&mut self, 键: &拉取请求键) {
        if let Some(活动) = self.活动.get_mut(键) {
            活动.状态 = 活动审查状态::进行中;
        }
    }

    pub fn 标记完成(&mut self, 键: &拉取请求键, 完成: 完成审查) {
        self.活动.remove(键);
        let 记录 = self.完成.entry(键.clone()).or_default();
        if let Some(位置) = 记录.iter().position(|项| 项 == &完成) {
            记录.remove(位置);
        }
        记录.push(完成);
    }

    pub fn 标记失败(&mut self, 键: &拉取请求键) {
        self.活动.remove(键);
    }

    pub fn 清除未确认状态(&mut self, 键: &拉取请求键) {
        self.活动.remove(键);
        self.完成.remove(键);
    }

    pub fn 活动签名(&self, 键: &拉取请求键) -> Option<&审查请求签名> {
        self.活动.get(键).map(|活动| &活动.签名)
    }

    pub fn 已完成(&self, 键: &拉取请求键) -> &[完成审查] {
        self.完成.get(键).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn 清除提交的完成记录(&mut self, 键: &拉取请求键, 头提交: &str) {
        self.活动.remove(键);
        if let Some(完成) = self.完成.get_mut(键) {
            完成.retain(|项| 项.已审提交 != 头提交);
        }
    }
}

pub fn 解析斜杠命令(输入: &str) -> Result<命令, 命令错误> {
    let 词 = 分词(输入)?;
    if !词
        .first()
        .is_some_and(|名称| 名称.eq_ignore_ascii_case("/kody"))
    {
        return Err(命令错误::未知命令(
            词.first().cloned().unwrap_or_default(),
        ));
    }
    Ok(命令::Kody(解析子命令参数(&词[1..])?))
}

#[cfg(test)]
mod 命令命名空间测试 {
    use super::{分词, 解析斜杠命令};

    #[test]
    fn 末尾转义空白保留在参数中() {
        for 空白 in [' ', '\u{00a0}', '\u{feff}'] {
            let 输入 = format!(" /kody help topic\\{空白}");
            assert_eq!(
                分词(&输入).unwrap(),
                vec!["/kody", "help", &format!("topic{空白}")]
            );
        }
    }

    #[test]
    fn 命名空间大小写与消息入口一致() {
        assert_eq!(
            解析斜杠命令("/KODY status").unwrap(),
            解析斜杠命令("/kody status").unwrap()
        );
        assert!(解析斜杠命令("/KODYx status").is_err());
        for 空白 in ['\u{00a0}', '\u{2028}', '\u{feff}', '\u{000b}'] {
            let 命令 = format!("{空白}/KODY{空白}status{空白}");
            assert_eq!(
                解析斜杠命令(&命令).unwrap(),
                解析斜杠命令("/kody status").unwrap()
            );
        }
        assert!(解析斜杠命令("/KODY\u{0085}status").is_err());
    }
}

fn 解析子命令参数(参数: &[String]) -> Result<Kody命令, 命令错误> {
    let Some(子命令) = 参数.first().map(String::as_str) else {
        return Ok(Kody命令::工作台 {
            目标: 目标覆盖::default(),
        });
    };
    let 余下 = &参数[1..];
    match 子命令 {
        "help" => {
            if 余下.len() > 1 {
                return Err(命令错误::参数错误("help 最多接受一个主题".into()));
            }
            Ok(Kody命令::帮助 {
                主题: 余下.first().cloned(),
            })
        }
        "status" => Ok(Kody命令::状态 {
            目标: 解析目标覆盖(余下)?,
        }),
        "sync" => Ok(Kody命令::同步 {
            目标: 解析目标覆盖(余下)?,
        }),
        "findings" => {
            let (目标, 筛选参数) = 分离目标参数(余下)?;
            Ok(Kody命令::意见 {
                目标,
                筛选: 解析意见筛选(&筛选参数)?,
            })
        }
        "review" => {
            let mut 类型 = 审查类型::增量;
            let mut 目标参数 = Vec::new();
            for 参数 in 余下 {
                if 参数 == "--full" {
                    类型 = 审查类型::完整;
                } else {
                    目标参数.push(参数.clone());
                }
            }
            Ok(Kody命令::审查(审查请求 {
                类型,
                目标: 解析目标覆盖(&目标参数)?,
            }))
        }
        "business" => Ok(Kody命令::业务审查 {
            目标: 解析目标覆盖(余下)?,
        }),
        "rules" => Ok(Kody命令::规则 {
            目标: 解析目标覆盖(余下)?,
        }),
        "fix" => {
            if 余下.len() != 1 || 余下[0].starts_with("--") {
                return Err(命令错误::参数错误(
                    "/kody fix 需要唯一意见标识".into(),
                ));
            }
            Ok(Kody命令::修复 {
                意见标识: 余下[0].clone(),
            })
        }
        "history" => Ok(Kody命令::历史 {
            目标: 解析目标覆盖(余下)?,
        }),
        "report" => Ok(Kody命令::报告 {
            目标: 解析目标覆盖(余下)?,
        }),
        "doctor" if 余下.is_empty() => Ok(Kody命令::诊断),
        "config" if 余下.is_empty() => Ok(Kody命令::配置),
        "doctor" | "config" => Err(命令错误::参数错误(
            format!("/kody {子命令} 不接受参数"),
        )),
        _ => Err(命令错误::未知子命令(子命令.into())),
    }
}

fn 分离目标参数(参数: &[String]) -> Result<(目标覆盖, Vec<String>), 命令错误> {
    let mut 目标参数 = Vec::new();
    let mut 余下 = Vec::new();
    let mut 索引 = 0;
    while 索引 < 参数.len() {
        match 参数[索引].as_str() {
            "--repo" | "--pr" => {
                let Some(值) = 参数.get(索引 + 1) else {
                    return Err(命令错误::参数错误(format!("{} 缺少值", 参数[索引])));
                };
                目标参数.push(参数[索引].clone());
                目标参数.push(值.clone());
                索引 += 2;
            }
            _ => {
                余下.push(参数[索引].clone());
                索引 += 1;
            }
        }
    }
    Ok((解析目标覆盖(&目标参数)?, 余下))
}

fn 解析目标覆盖(参数: &[String]) -> Result<目标覆盖, 命令错误> {
    let mut 目标 = 目标覆盖::default();
    let mut 索引 = 0;
    while 索引 < 参数.len() {
        match 参数[索引].as_str() {
            "--repo" => {
                let Some(值) = 参数.get(索引 + 1) else {
                    return Err(命令错误::参数错误("--repo 缺少值".into()));
                };
                if 目标.仓库.is_some() {
                    return Err(命令错误::参数错误("--repo 只能指定一次".into()));
                }
                目标.仓库 = Some(仓库身份::解析(值)?);
                索引 += 2;
            }
            "--pr" => {
                let Some(值) = 参数.get(索引 + 1) else {
                    return Err(命令错误::参数错误("--pr 缺少值".into()));
                };
                if 目标.拉取请求.is_some() {
                    return Err(命令错误::参数错误("--pr 只能指定一次".into()));
                }
                let 编号 = 值
                    .parse::<u64>()
                    .ok()
                    .filter(|编号| *编号 > 0)
                    .ok_or_else(|| 命令错误::参数错误("--pr 必须为正整数".into()))?;
                目标.拉取请求 = Some(编号);
                索引 += 2;
            }
            未知 => {
                return Err(命令错误::参数错误(format!("未知参数：{未知}")));
            }
        }
    }
    Ok(目标)
}

fn 解析意见筛选(参数: &[String]) -> Result<意见筛选, 命令错误> {
    let mut 筛选 = 意见筛选::default();
    let mut 索引 = 0;
    while 索引 < 参数.len() {
        match 参数[索引].as_str() {
            "--offset" => {
                let 值 = 参数
                    .get(索引 + 1)
                    .ok_or_else(|| 命令错误::参数错误("--offset 缺少值".into()))?;
                if 筛选.偏移.is_some()
                    || 值.is_empty()
                    || 值.starts_with('0')
                    || !值.bytes().all(|字节| 字节.is_ascii_digit())
                {
                    return Err(命令错误::参数错误(
                        "--offset 必须指定一次正整数".into(),
                    ));
                }
                筛选.偏移 = Some(
                    值.parse::<usize>()
                        .map_err(|_| 命令错误::参数错误("--offset 超出范围".into()))?,
                );
                索引 += 2;
            }
            "--page" => {
                let 值 = 参数
                    .get(索引 + 1)
                    .ok_or_else(|| 命令错误::参数错误("--page 缺少值".into()))?;
                if 筛选.页码.is_some()
                    || 值.starts_with('0')
                    || !值.bytes().all(|字节| 字节.is_ascii_digit())
                {
                    return Err(命令错误::参数错误(
                        "--page 必须指定一次正整数".into(),
                    ));
                }
                筛选.页码 = Some(
                    值.parse::<usize>()
                        .ok()
                        .filter(|值| *值 > 0)
                        .ok_or_else(|| 命令错误::参数错误("--page 必须为正整数".into()))?,
                );
                索引 += 2;
            }
            "--snapshot" => {
                let 值 = 参数
                    .get(索引 + 1)
                    .ok_or_else(|| 命令错误::参数错误("--snapshot 缺少值".into()))?;
                if 筛选.快照.is_some()
                    || 值.len() != 64
                    || !值
                        .bytes()
                        .all(|字节| 字节.is_ascii_digit() || (b'a'..=b'f').contains(&字节))
                {
                    return Err(命令错误::参数错误(
                        "--snapshot 必须指定一次 64 位小写十六进制指纹".into(),
                    ));
                }
                筛选.快照 = Some(值.clone());
                索引 += 2;
            }
            "--new" => {
                if 筛选.仅新增 {
                    return Err(命令错误::参数错误("--new 只能指定一次".into()));
                }
                筛选.仅新增 = true;
                索引 += 1;
            }
            "--unresolved" => {
                if 筛选.仅未解决 {
                    return Err(命令错误::参数错误(
                        "--unresolved 只能指定一次".into(),
                    ));
                }
                筛选.仅未解决 = true;
                索引 += 1;
            }
            "--severity" => {
                let Some(值) = 参数.get(索引 + 1) else {
                    return Err(命令错误::参数错误("--severity 缺少值".into()));
                };
                if !筛选.严重度.is_empty() {
                    return Err(命令错误::参数错误("--severity 只能指定一次".into()));
                }
                for 等级 in 值.split(',') {
                    let 等级 = 严重度::解析(等级)
                        .ok_or_else(|| 命令错误::参数错误(format!("未知严重度：{等级}")))?;
                    if !筛选.严重度.contains(&等级) {
                        筛选.严重度.push(等级);
                    }
                }
                if 筛选.严重度.is_empty() {
                    return Err(命令错误::参数错误(
                        "--severity 至少需要一个等级".into(),
                    ));
                }
                索引 += 2;
            }
            未知 => {
                return Err(命令错误::参数错误(format!("未知参数：{未知}")));
            }
        }
    }
    if (筛选.页码.unwrap_or(1) > 1) != 筛选.快照.is_some() {
        return Err(命令错误::参数错误(
            "第二页起必须提供快照，第一页不能指定快照".into(),
        ));
    }
    if 筛选.偏移.is_some() && 筛选.快照.is_none() {
        return Err(命令错误::参数错误("偏移只能用于快照续页".into()));
    }
    Ok(筛选)
}

fn 分词(输入: &str) -> Result<Vec<String>, 命令错误> {
    let mut 词 = Vec::new();
    let mut 当前 = String::new();
    let mut 引号: Option<char> = None;
    let mut 转义 = false;
    for 字符 in 输入.chars() {
        if 转义 {
            当前.push(字符);
            转义 = false;
            continue;
        }
        if 字符 == '\\' && 引号 != Some('\'') {
            转义 = true;
            continue;
        }
        if let Some(当前引号) = 引号 {
            if 字符 == 当前引号 {
                引号 = None;
            } else {
                当前.push(字符);
            }
            continue;
        }
        match 字符 {
            '\'' | '"' => 引号 = Some(字符),
            字符 if 是消息空白(字符) => {
                if !当前.is_empty() {
                    词.push(std::mem::take(&mut 当前));
                }
            }
            _ => 当前.push(字符),
        }
    }
    if 转义 {
        return Err(命令错误::语法错误("末尾存在未完成的转义".into()));
    }
    if 引号.is_some() {
        return Err(命令错误::语法错误("引号未闭合".into()));
    }
    if !当前.is_empty() {
        词.push(当前);
    }
    Ok(词)
}

// 遵循 ECMAScript `\s` 定义以与前端消息入口保持一致（匹配 U+FEFF、不匹配 U+0085），不可用 `char::is_whitespace` 替代。
fn 是消息空白(字符: char) -> bool {
    matches!(字符, '\u{0009}'..='\u{000d}' | '\u{0020}' | '\u{00a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum 命令错误 {
    #[error("无法解析斜杠命令：{0}")]
    语法错误(String),
    #[error("未知命令：{0}")]
    未知命令(String),
    #[error("未知 Kody 子命令：{0}")]
    未知子命令(String),
    #[error("命令参数错误：{0}")]
    参数错误(String),
    #[error("无效仓库身份：{0}")]
    无效仓库(String),
    #[error("能力不可用：{0}")]
    能力不可用(&'static str),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn 审查签名(提交: &str, 类型: 审查类型) -> 审查请求签名 {
        审查请求签名 {
            头提交: 提交.into(),
            配置指纹: "config".into(),
            范围指纹: "scope".into(),
            类型,
        }
    }

    fn 拉取请求() -> 拉取请求键 {
        拉取请求键 {
            仓库: 仓库身份::解析("OrekiDawson/Twinny").unwrap(),
            编号: 107,
        }
    }

    #[test]
    fn 解析首批命令与目标覆盖() {
        let 状态 = 解析斜杠命令("/kody status --repo OrekiDawson/Twinny --pr 63").unwrap();
        assert_eq!(
            状态,
            命令::Kody(Kody命令::状态 {
                目标: 目标覆盖 {
                    仓库: Some(仓库身份::解析("OrekiDawson/Twinny").unwrap()),
                    拉取请求: Some(63),
                },
            })
        );
        assert_eq!(
            命令协议值(&状态).pointer("/command/action"),
            Some(&json!("status"))
        );
        assert_eq!(
            命令协议值(&状态).pointer("/command/target/repository"),
            Some(&json!("OrekiDawson/Twinny"))
        );
        assert_eq!(
            解析斜杠命令("/kody review --full").unwrap(),
            命令::Kody(Kody命令::审查(审查请求 {
                类型: 审查类型::完整,
                目标: 目标覆盖::default(),
            }))
        );
        assert_eq!(
            解析斜杠命令("/kody findings --unresolved --severity critical,high,unknown").unwrap(),
            命令::Kody(Kody命令::意见 {
                目标: 目标覆盖::default(),
                筛选: 意见筛选 {
                    仅新增: false,
                    仅未解决: true,
                    严重度: vec![严重度::严重, 严重度::高, 严重度::未知],
                    ..意见筛选::default()
                },
            })
        );
    }

    #[test]
    fn 拒绝未知参数和无效目标() {
        for 参数 in [
            "--page 0",
            "--page 01",
            "--page -1",
            "--page 999999999999999999999999999999999999",
            "--page 2",
            "--offset 1",
            "--offset 0",
            "--offset 01",
            "--offset -1",
            "--offset 999999999999999999999999999999999999",
            "--page 2 --offset 1 --offset 2 --snapshot aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "--page",
            "--snapshot abc",
            "--page 1 --snapshot aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "--page 2 --page 2 --snapshot aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "--page 2 --snapshot aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa --snapshot aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ] {
            assert!(
                解析斜杠命令(&format!("/kody findings {参数}")).is_err(),
                "{参数}"
            );
        }
        assert!(matches!(
            解析斜杠命令("/kody status --repo ../Twinny"),
            Err(命令错误::无效仓库(_))
        ));
        assert!(matches!(
            解析斜杠命令("/kody status --pr 0"),
            Err(命令错误::参数错误(_))
        ));
        assert!(matches!(
            解析斜杠命令("/kody review --unknown"),
            Err(命令错误::参数错误(_))
        ));
        assert!(matches!(
            解析斜杠命令("/kody findings --severity urgent"),
            Err(命令错误::参数错误(_))
        ));
    }

    #[test]
    fn 能力过滤只在支持时允许审查() {
        let 能力 = Kody能力 {
            cli可用: true,
            cli版本: Some("0.4.22".into()),
            github可用: true,
            已认证: true,
            可触发增量审查: true,
            可触发完整审查: false,
        };
        assert!(
            能力
                .确认可执行(&Kody命令::审查(审查请求 {
                    类型: 审查类型::增量,
                    目标: 目标覆盖::default(),
                }))
                .is_ok()
        );
        assert_eq!(
            能力
                .确认可执行(&Kody命令::审查(审查请求 {
                    类型: 审查类型::完整,
                    目标: 目标覆盖::default(),
                }))
                .unwrap_err(),
            命令错误::能力不可用("完整审查")
        );
    }

    #[test]
    fn 进行中和排队审查阻止新请求() {
        let mut 协调器 = 审查协调器::default();
        let 键 = 拉取请求();
        assert_eq!(
            协调器.请求审查(键.clone(), 审查签名("a", 审查类型::增量)),
            审查请求决定::开始请求
        );
        assert_eq!(
            协调器.请求审查(键.clone(), 审查签名("a", 审查类型::增量)),
            审查请求决定::观察进行中 { 兼容回执: true }
        );
        assert_eq!(
            协调器.请求审查(键.clone(), 审查签名("b", 审查类型::增量)),
            审查请求决定::观察进行中 {
                兼容回执: false
            }
        );
        协调器.标记排队(&键);
        assert_eq!(
            协调器.请求审查(键.clone(), 审查签名("c", 审查类型::完整)),
            审查请求决定::观察排队 {
                兼容回执: false
            }
        );
    }

    #[test]
    fn 重复确认的审查证据成为最近复用结果() {
        let mut 协调器 = 审查协调器::default();
        let 键 = 拉取请求();
        let 签名 = 审查签名("head", 审查类型::增量);
        let 甲 = 完成审查 {
            签名: 签名.clone(),
            已审提交: "head".into(),
            来源链接: "https://example.test/a".into(),
            远端运行标识: Some("a".into()),
        };
        let mut 乙 = 甲.clone();
        乙.来源链接 = "https://example.test/b".into();
        乙.远端运行标识 = Some("b".into());
        协调器.标记完成(&键, 甲.clone());
        协调器.标记完成(&键, 乙);
        协调器.标记完成(&键, 甲.clone());
        assert_eq!(协调器.已完成(&键).len(), 2);
        assert_eq!(协调器.请求审查(键, 签名), 审查请求决定::复用完成(甲));
    }

    #[test]
    fn 完成结果仅按完整签名复用且仓库隔离() {
        let mut 协调器 = 审查协调器::default();
        let 键 = 拉取请求();
        let 签名 = 审查签名("head", 审查类型::增量);
        协调器.请求审查(键.clone(), 签名.clone());
        协调器.标记完成(
            &键,
            完成审查 {
                签名: 签名.clone(),
                已审提交: "head".into(),
                来源链接: "https://example.test/review".into(),
                远端运行标识: None,
            },
        );
        assert!(matches!(
            协调器.请求审查(键.clone(), 签名),
            审查请求决定::复用完成(_)
        ));
        assert_eq!(
            协调器.请求审查(键.clone(), 审查签名("head", 审查类型::完整)),
            审查请求决定::开始请求
        );
        协调器.标记失败(&键);
        let 其他仓库 = 拉取请求键 {
            仓库: 仓库身份::解析("fork/Twinny").unwrap(),
            编号: 107,
        };
        assert_eq!(
            协调器.请求审查(其他仓库, 审查签名("head", 审查类型::增量)),
            审查请求决定::开始请求
        );
    }

    #[test]
    fn 远端不再确认覆盖时清除旧成功缓存() {
        let mut 协调器 = 审查协调器::default();
        let 键 = 拉取请求();
        let 签名 = 审查签名("head", 审查类型::增量);
        协调器.标记完成(
            &键,
            完成审查 {
                签名: 签名.clone(),
                已审提交: "head".into(),
                来源链接: "https://example.test/review".into(),
                远端运行标识: None,
            },
        );
        协调器.清除未确认状态(&键);
        assert_eq!(协调器.请求审查(键, 签名), 审查请求决定::开始请求);
    }
}
