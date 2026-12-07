use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use thiserror::Error;
use tokio::process::Command;

use crate::command_router::{
    Kody命令, Kody能力, 仓库身份, 命令, 命令协议值, 命令错误, 完成审查, 审查协调器, 审查类型,
    审查请求决定, 审查请求签名, 拉取请求键, 目标覆盖, 能力协议值, 解析斜杠命令,
};

const 外部命令超时: Duration = Duration::from_secs(20);
const 错误输出上限: usize = 2 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kody运行上下文 {
    pub 工作树: PathBuf,
    pub 配置指纹: String,
    pub 范围指纹: String,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum Kody执行错误 {
    #[error(transparent)]
    命令无效(#[from] 命令错误),
    #[error("外部命令缺少可用程序：{0}")]
    程序缺失(&'static str),
    #[error("外部命令执行失败：{0}，退出码 {1}")]
    命令失败(&'static str, String),
    #[error("外部命令执行超时：{0}，结果未确认")]
    命令超时(&'static str),
    #[error("外部命令输出无法解析：{0}")]
    输出无效(&'static str),
    #[error("工作树不是有效的 Git 仓库")]
    工作树无效,
    #[error("无法从 origin 识别 GitHub 仓库")]
    GitHub仓库无效,
    #[error("当前上下文没有唯一的开放 Pull Request")]
    未选择拉取请求(Vec<Value>),
    #[error("命令尚未接入真实执行能力：{0}")]
    尚未支持(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct 拉取请求快照 {
    pub 编号: u64,
    pub 头提交: String,
    pub 来源仓库: Option<仓库身份>,
    pub 来源链接: String,
    pub 草稿: bool,
    pub 状态: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct 定位结果 {
    仓库: 仓库身份,
    分支: String,
    本地头提交: String,
    拉取请求: 拉取请求快照,
}

#[derive(Debug, Clone)]
pub struct Kody服务 {
    kodus程序: PathBuf,
    gh程序: PathBuf,
    git程序: PathBuf,
    审查协调器: 审查协调器,
}

impl Default for Kody服务 {
    fn default() -> Self {
        Self {
            kodus程序: PathBuf::from(if cfg!(windows) { "kodus.cmd" } else { "kodus" }),
            gh程序: PathBuf::from(if cfg!(windows) { "gh.exe" } else { "gh" }),
            git程序: PathBuf::from(if cfg!(windows) { "git.exe" } else { "git" }),
            审查协调器: 审查协调器::default(),
        }
    }
}

impl Kody服务 {
    pub fn 使用程序(kodus: PathBuf, gh: PathBuf, git: PathBuf) -> Self {
        Self {
            kodus程序: kodus,
            gh程序: gh,
            git程序: git,
            审查协调器: 审查协调器::default(),
        }
    }

    pub async fn 执行(
        &mut self,
        输入: &str,
        上下文: &Kody运行上下文,
    ) -> Result<Value, Kody执行错误> {
        let 命令 = 解析斜杠命令(输入)?;
        let 命令::Kody(命令) = 命令;
        if matches!(命令, Kody命令::帮助 { .. }) {
            return Ok(json!({
                "command": 命令协议值(&crate::command_router::命令::Kody(命令)),
                "capabilitiesStatus": "unknown",
            }));
        }
        let 能力 = self.检测能力().await;
        能力
            .确认可执行(&命令)
            .map_err(|_| Kody执行错误::程序缺失("Kody 或 GitHub"))?;
        match 命令 {
            Kody命令::工作台 { 目标 } | Kody命令::状态 { 目标 } => {
                self.状态(&目标, 上下文, &能力).await
            }
            Kody命令::审查(请求) => {
                let 定位 = self.定位(&请求.目标, 上下文).await?;
                let 历史 = self.审查历史(&定位, 上下文).await?;
                if let Some(活动) = 活动审查(&历史) {
                    return Ok(json!({
                        "status":"existing_review",
                        "submitted":false,
                        "coverage":"unknown",
                        "active":活动,
                        "pullRequest":拉取请求协议值(&定位.拉取请求),
                    }));
                }
                if let Some(完成) = 当前覆盖(&定位.拉取请求.头提交, &历史) {
                    return Ok(json!({
                        "status":"reused",
                        "submitted":false,
                        "coverage":"current",
                        "evidence":完成,
                        "pullRequest":拉取请求协议值(&定位.拉取请求),
                    }));
                }
                let 签名 = 审查请求签名 {
                    头提交: 定位.拉取请求.头提交.clone(),
                    配置指纹: 上下文.配置指纹.clone(),
                    范围指纹: 上下文.范围指纹.clone(),
                    类型: 请求.类型,
                };
                let 键 = 拉取请求键 {
                    仓库: 定位.仓库.clone(),
                    编号: 定位.拉取请求.编号,
                };
                match self.审查协调器.请求审查(键.clone(), 签名.clone()) {
                    审查请求决定::开始请求 => {
                        let 触发 = self.触发审查(&定位, 上下文).await;
                        if let Err(错误) = 触发 {
                            if matches!(错误, Kody执行错误::命令超时(_)) {
                                return Err(错误);
                            }
                            self.审查协调器.标记失败(&键);
                            return Err(错误);
                        }
                        Ok(json!({
                            "status":"accepted",
                            "submitted":true,
                            "coverage":"unknown",
                            "headSha":签名.头提交,
                            "reviewType": 审查类型名称(签名.类型),
                            "pullRequest":拉取请求协议值(&定位.拉取请求),
                        }))
                    }
                    审查请求决定::复用完成(完成) => Ok(json!({
                        "status":"reused",
                        "submitted":false,
                        "coverage":"current",
                        "evidence":完成协议值(&完成),
                    })),
                    审查请求决定::观察进行中 { 兼容回执 } | 审查请求决定::观察排队 { 兼容回执 } => {
                        Ok(json!({
                            "status":"observed",
                            "submitted":false,
                            "coverage":"unknown",
                            "currentRequestAccepted":兼容回执,
                        }))
                    }
                }
            }
            Kody命令::同步 { .. } => Err(Kody执行错误::尚未支持("sync")),
            Kody命令::意见 { .. } => Err(Kody执行错误::尚未支持("findings")),
            Kody命令::业务审查 { .. }
            | Kody命令::规则 { .. }
            | Kody命令::修复 { .. }
            | Kody命令::历史 { .. }
            | Kody命令::报告 { .. }
            | Kody命令::诊断
            | Kody命令::配置
            | Kody命令::帮助 { .. } => Err(Kody执行错误::尚未支持("非 P0 命令")),
        }
    }

    pub async fn 检测能力(&self) -> Kody能力 {
        let 版本 = self
            .运行文本(&self.kodus程序, &["--version"], None)
            .await
            .ok()
            .map(|值| 值.trim().to_owned())
            .filter(|值| !值.is_empty());
        let github可用 = self
            .运行文本(&self.gh程序, &["--version"], None)
            .await
            .is_ok();
        let 已认证 = github可用
            && self
                .运行文本(&self.gh程序, &["auth", "status"], None)
                .await
                .is_ok();
        Kody能力 {
            cli可用: 版本.is_some(),
            cli版本: 版本,
            github可用,
            已认证,
            可触发增量审查: github可用 && 已认证,
            可触发完整审查: false,
        }
    }

    async fn 状态(
        &self,
        目标: &目标覆盖,
        上下文: &Kody运行上下文,
        能力: &Kody能力,
    ) -> Result<Value, Kody执行错误> {
        let 定位 = self.定位(目标, 上下文).await?;
        let 历史 = self.审查历史(&定位, 上下文).await?;
        let 当前 = 当前覆盖(&定位.拉取请求.头提交, &历史);
        let 活动 = 活动审查(&历史);
        Ok(json!({
            "repository":定位.仓库.全名(),
            "branch":定位.分支,
            "localHeadSha":定位.本地头提交,
            "pullRequest":拉取请求协议值(&定位.拉取请求),
            "coverage":match (活动.as_ref(), 当前.as_ref()) {
                (Some(_), _) => "running-or-queued",
                (None, Some(_)) => "current",
                (None, None) => "unknown",
            },
            "activeReview":活动,
            "currentEvidence":当前,
            "recentReviews":历史,
            "capabilities":能力协议值(能力),
        }))
    }

    async fn 定位(
        &self,
        目标: &目标覆盖,
        上下文: &Kody运行上下文,
    ) -> Result<定位结果, Kody执行错误> {
        if !上下文.工作树.is_dir() {
            return Err(Kody执行错误::工作树无效);
        }
        let 分支 = self
            .运行文本(
                &self.git程序,
                &["-C", 路径文本(&上下文.工作树)?, "branch", "--show-current"],
                None,
            )
            .await?;
        let 本地头提交 = self
            .运行文本(
                &self.git程序,
                &["-C", 路径文本(&上下文.工作树)?, "rev-parse", "HEAD"],
                None,
            )
            .await?;
        let 仓库 = match 目标.仓库.clone() {
            Some(仓库) => 仓库,
            None => {
                let origin = self
                    .运行文本(
                        &self.git程序,
                        &[
                            "-C",
                            路径文本(&上下文.工作树)?,
                            "remote",
                            "get-url",
                            "origin",
                        ],
                        None,
                    )
                    .await?;
                解析远端仓库(&origin).ok_or(Kody执行错误::GitHub仓库无效)?
            }
        };
        let 拉取请求 = if let Some(编号) = 目标.拉取请求 {
            self.读取拉取请求(&仓库, 编号, None, 上下文).await?
        } else {
            let 输出 = self
                .运行文本(
                    &self.gh程序,
                    &[
                        "pr",
                        "list",
                        "--repo",
                        &仓库.全名(),
                        "--head",
                        &分支,
                        "--state",
                        "open",
                        "--limit",
                        "20",
                        "--json",
                        "number,headRefOid,headRepository,url,isDraft,state",
                    ],
                    Some(&上下文.工作树),
                )
                .await?;
            let 候选 = serde_json::from_str::<Value>(&输出)
                .map_err(|_| Kody执行错误::输出无效("Pull Request 候选列表"))?;
            let 列表 = 候选
                .as_array()
                .ok_or(Kody执行错误::输出无效("Pull Request 候选列表"))?;
            match 列表.as_slice() {
                [] => return Err(Kody执行错误::未选择拉取请求(Vec::new())),
                [一项] => {
                    解析拉取请求(一项).ok_or(Kody执行错误::输出无效("Pull Request"))?
                }
                多项 => {
                    let 候选 = 多项.iter().filter_map(候选协议值).collect();
                    return Err(Kody执行错误::未选择拉取请求(候选));
                }
            }
        };
        Ok(定位结果 {
            仓库,
            分支,
            本地头提交,
            拉取请求,
        })
    }

    async fn 读取拉取请求(
        &self,
        仓库: &仓库身份,
        编号: u64,
        分支: Option<&str>,
        上下文: &Kody运行上下文,
    ) -> Result<拉取请求快照, Kody执行错误> {
        let 编号文本 = 编号.to_string();
        let 仓库全名 = 仓库.全名();
        let mut 参数 = vec![
            "pr",
            "view",
            &编号文本,
            "--repo",
            &仓库全名,
            "--json",
            "number,headRefOid,headRepository,url,isDraft,state",
        ];
        if let Some(分支) = 分支 {
            参数.extend(["--head", 分支]);
        }
        let 输出 = self
            .运行文本(&self.gh程序, &参数, Some(&上下文.工作树))
            .await?;
        let 值 = serde_json::from_str::<Value>(&输出)
            .map_err(|_| Kody执行错误::输出无效("Pull Request"))?;
        解析拉取请求(&值).ok_or(Kody执行错误::输出无效("Pull Request"))
    }

    async fn 审查历史(
        &self,
        定位: &定位结果,
        上下文: &Kody运行上下文,
    ) -> Result<Vec<Value>, Kody执行错误> {
        let 编号 = 定位.拉取请求.编号.to_string();
        let 输出 = self
            .运行文本(
                &self.kodus程序,
                &[
                    "pr",
                    "reviews",
                    &编号,
                    "--repo",
                    &定位.仓库.全名(),
                    "--limit",
                    "20",
                    "--json",
                ],
                Some(&上下文.工作树),
            )
            .await?;
        let 值 = serde_json::from_str::<Value>(&输出)
            .map_err(|_| Kody执行错误::输出无效("Kodus 审查历史"))?;
        let 列表 = 值
            .pointer("/runs")
            .and_then(Value::as_array)
            .or_else(|| 值.as_array())
            .ok_or(Kody执行错误::输出无效("Kodus 审查历史"))?;
        Ok(列表
            .iter()
            .filter_map(|项| {
                let 状态 = 项.pointer("/automationExecution/status")?.as_str()?;
                let 已审提交 = 项.get("reviewedCommitSha").and_then(Value::as_str);
                Some(json!({
                    "reviewedCommitSha":已审提交,
                    "status":状态,
                    "createdAt":项.get("createdAt").and_then(Value::as_str),
                    "url":项.get("url").and_then(Value::as_str),
                }))
            })
            .collect())
    }

    async fn 触发审查(
        &self,
        定位: &定位结果,
        上下文: &Kody运行上下文,
    ) -> Result<(), Kody执行错误> {
        let 编号 = 定位.拉取请求.编号.to_string();
        self.运行文本(
            &self.gh程序,
            &[
                "pr",
                "comment",
                &编号,
                "--repo",
                &定位.仓库.全名(),
                "--body",
                "@kody start-review",
            ],
            Some(&上下文.工作树),
        )
        .await?;
        Ok(())
    }

    async fn 运行文本(
        &self,
        程序: &Path,
        参数: &[&str],
        工作目录: Option<&Path>,
    ) -> Result<String, Kody执行错误> {
        let mut 命令 = Command::new(程序);
        命令
            .args(参数)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("GH_PAGER", "cat")
            .env("NO_COLOR", "1")
            .kill_on_drop(true);
        if let Some(工作目录) = 工作目录 {
            命令.current_dir(工作目录);
        }
        #[cfg(windows)]
        {
            命令.creation_flags(0x0800_0000);
        }
        let 结果 = tokio::time::timeout(外部命令超时, 命令.output())
            .await
            .map_err(|_| Kody执行错误::命令超时(程序名称(程序)))?;
        let 输出 = 结果.map_err(|_| Kody执行错误::程序缺失(程序名称(程序)))?;
        if !输出.status.success() {
            let 退出码 = 输出
                .status
                .code()
                .map_or_else(|| "未知".into(), |值| 值.to_string());
            return Err(Kody执行错误::命令失败(程序名称(程序), 退出码));
        }
        let 文本 = String::from_utf8(输出.stdout)
            .map_err(|_| Kody执行错误::输出无效(程序名称(程序)))?;
        if 文本.len() > 错误输出上限.max(8 * 1024 * 1024) {
            return Err(Kody执行错误::输出无效(程序名称(程序)));
        }
        Ok(文本)
    }
}

fn 路径文本(路径: &Path) -> Result<&str, Kody执行错误> {
    路径.to_str().ok_or(Kody执行错误::工作树无效)
}

fn 程序名称(程序: &Path) -> &'static str {
    match 程序.file_stem().and_then(|值| 值.to_str()) {
        Some("kodus") => "kodus",
        Some("gh") => "gh",
        Some("git") => "git",
        _ => "外部命令",
    }
}

pub fn 解析远端仓库(远端: &str) -> Option<仓库身份> {
    let 远端 = 远端.trim().trim_end_matches('/');
    let 路径 = 远端
        .strip_prefix("https://github.com/")
        .or_else(|| 远端.strip_prefix("http://github.com/"))
        .or_else(|| 远端.strip_prefix("ssh://git@github.com/"))
        .or_else(|| 远端.strip_prefix("git@github.com:"))?;
    仓库身份::解析(路径.trim_end_matches(".git")).ok()
}

fn 解析拉取请求(值: &Value) -> Option<拉取请求快照> {
    Some(拉取请求快照 {
        编号: 值.get("number")?.as_u64().filter(|值| *值 > 0)?,
        头提交: 值.get("headRefOid")?.as_str()?.into(),
        来源仓库: 值
            .pointer("/headRepository/nameWithOwner")
            .and_then(Value::as_str)
            .and_then(|值| 仓库身份::解析(值).ok()),
        来源链接: 值.get("url")?.as_str()?.into(),
        草稿: 值.get("isDraft").and_then(Value::as_bool).unwrap_or(false),
        状态: 值
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("UNKNOWN")
            .into(),
    })
}

fn 候选协议值(值: &Value) -> Option<Value> {
    let 拉取请求 = 解析拉取请求(值)?;
    Some(拉取请求协议值(&拉取请求))
}

fn 拉取请求协议值(拉取请求: &拉取请求快照) -> Value {
    json!({
        "number":拉取请求.编号,
        "headSha":拉取请求.头提交,
        "headRepository":拉取请求.来源仓库.as_ref().map(仓库身份::全名),
        "url":拉取请求.来源链接,
        "isDraft":拉取请求.草稿,
        "state":拉取请求.状态,
    })
}

fn 活动审查(历史: &[Value]) -> Option<Value> {
    历史.iter().find_map(|项| {
        let 状态 = 项.get("status")?.as_str()?;
        matches!(状态, "in_progress" | "pending").then(|| 项.clone())
    })
}

fn 当前覆盖(头提交: &str, 历史: &[Value]) -> Option<Value> {
    历史.iter().find_map(|项| {
        let 状态 = 项.get("status")?.as_str()?;
        let 已审提交 = 项.get("reviewedCommitSha")?.as_str()?;
        (状态 == "success" && 已审提交 == 头提交).then(|| 项.clone())
    })
}

fn 完成协议值(完成: &完成审查) -> Value {
    json!({
        "reviewedCommitSha":完成.已审提交,
        "url":完成.来源链接,
        "reviewType":审查类型名称(完成.签名.类型),
    })
}

fn 审查类型名称(类型: 审查类型) -> &'static str {
    match 类型 {
        审查类型::增量 => "incremental",
        审查类型::完整 => "full",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 识别常见远端并拒绝其他主机() {
        for 远端 in [
            "https://github.com/OrekiDawson/Twinny.git",
            "git@github.com:OrekiDawson/Twinny.git",
            "ssh://git@github.com/OrekiDawson/Twinny",
        ] {
            assert_eq!(解析远端仓库(远端).unwrap().全名(), "OrekiDawson/Twinny");
        }
        assert!(解析远端仓库("https://example.com/OrekiDawson/Twinny.git").is_none());
    }

    #[test]
    fn 只把成功且绑定当前提交的记录视为覆盖() {
        let 历史 = vec![
            json!({"status":"success","reviewedCommitSha":"old","url":"old"}),
            json!({"status":"in_progress","reviewedCommitSha":null}),
            json!({"status":"success","reviewedCommitSha":"current","url":"current"}),
        ];
        assert_eq!(
            当前覆盖("current", &历史)
                .and_then(|值| 值["url"].as_str().map(str::to_owned))
                .as_deref(),
            Some("current")
        );
        assert_eq!(
            活动审查(&历史)
                .and_then(|值| 值["status"].as_str().map(str::to_owned))
                .as_deref(),
            Some("in_progress")
        );
    }
}
