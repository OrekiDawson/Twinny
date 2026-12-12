use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
    time::Duration,
};

use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

use crate::process::ProcessSpec;

const APP_ID: u64 = 413034;
const BOT_ID: u64 = 148880201;
const BOT_LOGIN: &str = "kody-ai[bot]";
const 审查检查名称: &str = "Kody Code Review";
const 证据字节上限: u64 = 32 * 1024 * 1024;
const 查询期限: Duration = Duration::from_secs(25);

async fn 读取(程序: &Path, 目录: &Path, 参数: &[&str]) -> Result<Value, &'static str> {
    let mut 子进程 = ProcessSpec::new(程序, 目录)
        .args(参数.iter().copied())
        .env("GH_PROMPT_DISABLED", "1")
        .spawn()
        .map_err(|_| "tool_unavailable")?;
    let mut 标准输出 = 子进程
        .take_stdout()
        .ok_or("tool_unavailable")?
        .take(证据字节上限 + 1);
    let mut 错误输出 = 子进程
        .take_stderr()
        .ok_or("tool_unavailable")?
        .take(64 * 1024 + 1);
    let mut 正文 = Vec::new();
    let mut 错误 = Vec::new();
    let result = tokio::time::timeout(查询期限, async {
        let (退出, _, _) = tokio::try_join!(
            子进程.wait(),
            标准输出.read_to_end(&mut 正文),
            错误输出.read_to_end(&mut 错误),
        )
        .map_err(|_| "tool_unavailable")?;
        if !退出.success() || 正文.len() as u64 > 证据字节上限 || 错误.len() > 64 * 1024
        {
            return Err("incomplete_evidence");
        }
        serde_json::from_slice(&正文).map_err(|_| "invalid_evidence")
    })
    .await;
    if !matches!(result, Ok(Ok(_))) {
        let _ = 子进程.terminate_and_wait().await;
    }
    result.unwrap_or(Err("evidence_timeout"))
}

async fn 读取分页接口(
    gh: &Path,
    目录: &Path,
    路径: &str,
    字段: Option<&str>,
) -> Result<Vec<Value>, &'static str> {
    let 分隔符 = if 路径.contains('?') { '&' } else { '?' };
    let 路径 = format!("{路径}{分隔符}per_page=100");
    let 页 = 读取(
        gh,
        目录,
        &[
            "api",
            "--hostname",
            "github.com",
            &路径,
            "--paginate",
            "--slurp",
        ],
    )
    .await?;
    let 页 = 页.as_array().ok_or("incomplete_evidence")?;
    let mut 记录 = Vec::new();
    for 页 in 页 {
        let 值 = match 字段 {
            Some(字段) => 页.get(字段),
            None => Some(页),
        }
        .and_then(Value::as_array)
        .ok_or("incomplete_evidence")?;
        记录.extend(值.iter().cloned());
    }
    if let Some(字段) = 字段
        && 页.first().and_then(|页| 页["total_count"].as_u64()) != Some(记录.len() as u64)
        && matches!(字段, "check_runs")
    {
        return Err("incomplete_evidence");
    }
    Ok(记录)
}

const 线程查询: &str = r#"
query($owner:String!,$name:String!,$number:Int!,$after:String) {
  repository(owner:$owner,name:$name) {
    pullRequest(number:$number) {
      headRefOid baseRefOid
      reviewThreads(first:100,after:$after) {
        pageInfo { hasNextPage endCursor }
        nodes { isResolved isOutdated comments(first:1) { nodes { id } } }
      }
    }
  }
}"#;

fn 官方审查机器人(条目: &Value) -> bool {
    条目["user"]["id"] == BOT_ID
        && 条目["user"]["login"] == BOT_LOGIN
        && 条目["user"]["type"] == "Bot"
        && (条目["performed_via_github_app"].is_null()
            || 条目["performed_via_github_app"]["id"] == APP_ID
                && 条目["performed_via_github_app"]["slug"] == "kody-ai")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum 门禁证据<'a> {
    检查(&'a str),
    提交状态(&'a str),
}

impl<'a> 门禁证据<'a> {
    fn 状态(self) -> &'a str {
        match self {
            Self::检查(值) | Self::提交状态(值) => 值,
        }
    }
}

/// 两种证据均来自固定 HEAD 接口。只有官方 Check Run 能满足审查门禁。
fn 最新审查门禁<'a>(
    检查: &'a [Value],
    状态: &'a [Value],
    头: &str,
) -> Result<(Option<门禁证据<'a>>, Option<&'a Value>), &'static str> {
    let mut 最新检查: Option<(u64, &Value)> = None;
    for 项 in 检查
        .iter()
        .filter(|项| 项["app"]["id"] == APP_ID && 项["name"] == 审查检查名称)
    {
        if 项["head_sha"] != 头 {
            return Err("changed_review_check_head");
        }
        let id = 项["id"].as_u64().ok_or("invalid_review_check")?;
        if 最新检查.is_none_or(|(旧, _)| id > 旧) {
            最新检查 = Some((id, 项));
        }
    }
    if let Some((_, 项)) = 最新检查 {
        let 证据 = match 项["status"].as_str() {
            Some("completed") => 项["conclusion"]
                .as_str()
                .map(门禁证据::检查)
                .ok_or("invalid_review_check"),
            Some("queued" | "in_progress" | "waiting" | "requested" | "pending") => {
                Ok(门禁证据::检查("pending"))
            }
            _ => Err("invalid_review_check"),
        }?;
        return Ok((Some(证据), Some(项)));
    }

    // GitHub returns commit statuses newest first. Status objects need not contain "sha".
    let 最新状态 = 状态.iter().find(|项| {
        项["creator"]["id"] == BOT_ID
            && 项["creator"]["login"] == BOT_LOGIN
            && 项["creator"]["type"] == "Bot"
            && 项["context"] == 审查检查名称
    });
    let 证据 = match 最新状态 {
        Some(项) => match 项["state"].as_str() {
            Some(状态 @ ("pending" | "success" | "error" | "failure")) => {
                Ok(Some(门禁证据::提交状态(状态)))
            }
            _ => Err("invalid_review_status"),
        },
        None => Ok(None),
    }?;
    Ok((证据, None))
}

fn 检查覆盖审查轮次(检查: &Value, 轮次: &Value, 请求: &Value) -> bool {
    let 秒 = |文本: &str| {
        文本
            .ends_with('Z')
            .then(|| 文本.get(..19))
            .flatten()
            .map(str::to_owned)
    };
    let 时刻 = (
        轮次["automationExecution"]["createdAt"]
            .as_str()
            .and_then(秒),
        检查["started_at"].as_str().and_then(秒),
        检查["completed_at"].as_str().and_then(秒),
        轮次["automationExecution"]["updatedAt"]
            .as_str()
            .and_then(秒),
    );
    // 同一 HEAD 可能有多轮审查，检查的起止时间必须落在这次执行内。
    let 同一轮次 = matches!(时刻, (Some(开始), Some(检查开始), Some(检查完成), Some(结束))
        if 开始 <= 检查开始 && 检查开始 <= 检查完成 && 检查完成 <= 结束);
    同一轮次
        && 检查["pull_requests"].as_array().is_some_and(|关联| {
            关联.iter().any(|项| {
                项["number"] == 请求["number"]
                    && ["head", "base"].iter().all(|部分| {
                        let (检查引用, 请求引用) = (&项[部分], &请求[部分]);
                        ["ref", "sha"].iter().all(|字段| {
                            检查引用[字段].is_string() && 检查引用[字段] == 请求引用[字段]
                        }) && 检查引用["repo"]["id"].as_u64().is_some()
                            && 检查引用["repo"]["id"] == 请求引用["repo"]["id"]
                    })
            })
        })
}

fn 问题(正文: &str) -> Option<(&str, &'static str)> {
    let 有标记 = 正文.contains("<!-- kody-codereview -->") || 正文.contains("![kody code-review](");
    if !有标记 {
        return None;
    }
    let 标题 = 正文.lines().map(str::trim).find_map(|行| {
        行.strip_prefix("**")
            .and_then(|行| 行.strip_suffix("**"))
            .filter(|行| !行.is_empty() && 行.len() <= 640)
    })?;
    let 严重度 = ["critical", "high", "medium", "low"]
        .into_iter()
        .find(|值| {
            正文
                .lines()
                .take(2)
                .any(|行| 行.contains(&format!("severity_level-{值}-")))
        })
        .unwrap_or("unknown");
    Some((标题, 严重度))
}

#[derive(Clone, Copy)]
struct 线程状态 {
    已解决: bool,
    已过期: bool,
}

fn 严重级别(文案: &str) -> usize {
    ["unknown", "low", "medium", "high", "critical"]
        .iter()
        .position(|级别| *级别 == 文案)
        .unwrap_or(0)
}

fn 汇总意见(
    行内: &[Value],
    审查: &[Value],
    普通: &[Value],
    线程: &BTreeMap<String, 线程状态>,
) -> Vec<Value> {
    let mut 问题集 = Vec::<Value>::new();
    // 同名的普通评论只能附到一个已核实的线程，首评和回复共用线程身份。
    let mut 唯一候选 = BTreeMap::<&str, Option<(&str, usize, bool)>>::new();
    let 线程首评: BTreeMap<_, _> = 行内
        .iter()
        .filter_map(|评论| {
            let 编号 = 评论["id"].as_u64()?;
            let 标识 = 评论["node_id"].as_str()?;
            Some((编号, (标识, 线程.get(标识)?)))
        })
        .collect();
    for (类别, 列表) in [("inline", 行内), ("review", 审查), ("comment", 普通)] {
        for 条目 in 列表.iter().filter(|项| 官方审查机器人(项)) {
            let Some((标题, 严重度)) = 条目["body"].as_str().and_then(问题) else {
                continue;
            };
            let 提交 = if 类别 == "inline" {
                条目["original_commit_id"]
                    .as_str()
                    .or_else(|| 条目["commit_id"].as_str())
            } else {
                条目["commit_id"].as_str()
            };
            let 所属首评 = 条目["in_reply_to_id"].as_u64();
            let 所属线程 = if 类别 == "inline" {
                match 所属首评 {
                    Some(首评) => 线程首评.get(&首评).copied(),
                    None => 条目["node_id"]
                        .as_str()
                        .and_then(|标识| Some((标识, 线程.get(标识)?))),
                }
            } else {
                None
            };
            let 线程状态 = 所属线程.map(|(_, 状态)| 状态);
            let 已解决 = 线程状态.is_some_and(|状态| 状态.已解决);
            let 新项 = json!({"title":标题,"severity":严重度,"sourceSeverity":严重度,
                "source":类别,"url":条目["html_url"],"headSha":提交,
                "positionHeadSha":条目["commit_id"],"threadOutdated":线程状态.map(|状态| 状态.已过期),
                "resolution":if 已解决 {"resolved"} else {"unresolved"}});
            if 类别 == "comment"
                && let Some(Some((_, 候选, _))) = 唯一候选.get(标题)
                && let Some(对应) = 问题集.get_mut(*候选)
            {
                if 对应.get("rootCommentUrl").is_none() {
                    对应["rootCommentUrl"] = 新项["url"].clone();
                    对应["rootComments"] = json!([]);
                }
                if let Some(根评论) = 对应["rootComments"].as_array_mut() {
                    根评论.push(json!({"url":新项["url"],"severity":严重度}));
                }
                if 严重级别(严重度) > 严重级别(对应["severity"].as_str().unwrap_or("unknown"))
                {
                    对应["severity"] = json!(严重度);
                }
                // Resolving a GitHub thread does not resolve the separate root comment.
                对应["rootCommentUnverified"] = json!(true);
                continue;
            }
            if 类别 != "comment" {
                let 候选 = 所属线程.map(|(标识, _)| (标识, 问题集.len(), 所属首评.is_none()));
                唯一候选
                    .entry(标题)
                    .and_modify(|现有| match (*现有, 候选) {
                        (Some((旧线程, _, 旧为首评)), Some((新线程, _, 新为首评)))
                            if 旧线程 == 新线程 =>
                        {
                            if !旧为首评 && 新为首评 {
                                *现有 = 候选;
                            }
                        }
                        _ => *现有 = None,
                    })
                    .or_insert(候选);
            }
            问题集.push(新项);
        }
    }
    问题集
}

fn 涉及当前差异(意见: &Value, 头: &str) -> bool {
    if 意见["source"] != "inline" {
        return 意见["headSha"] == 头;
    }
    match 意见["threadOutdated"].as_bool() {
        Some(过期) => !过期,
        None => 意见["headSha"] == 头 || 意见["positionHeadSha"] == 头,
    }
}

async fn 审查线程(
    gh: &Path,
    目录: &Path,
    仓库: &str,
    编号: u64,
    头: &str,
    基线: &str,
) -> Result<BTreeMap<String, 线程状态>, &'static str> {
    let (所有者, 名称) = 仓库.split_once('/').ok_or("invalid_target")?;
    let mut 当前游标 = None::<String>;
    let mut 游标集合 = HashSet::new();
    let mut 线程 = BTreeMap::new();
    loop {
        let 查询 = format!("query={线程查询}");
        let 所有者 = format!("owner={所有者}");
        let 名称 = format!("name={名称}");
        let 编号 = format!("number={编号}");
        let mut 参数 = vec![
            "api",
            "graphql",
            "--hostname",
            "github.com",
            "-f",
            &查询,
            "-f",
            &所有者,
            "-f",
            &名称,
            "-F",
            &编号,
        ];
        let 变量 = 当前游标.as_ref().map(|游标| format!("after={游标}"));
        if let Some(变量) = &变量 {
            参数.extend(["-f", 变量]);
        }
        let 结果 = 读取(gh, 目录, &参数).await?;
        let 请求 = &结果["data"]["repository"]["pullRequest"];
        if 请求["headRefOid"] != 头 || 请求["baseRefOid"] != 基线 {
            return Err("changed_diff");
        }
        let 列表 = &请求["reviewThreads"];
        for 项 in 列表["nodes"].as_array().ok_or("incomplete_evidence")? {
            let 状态 = 线程状态 {
                已解决: 项["isResolved"].as_bool().ok_or("incomplete_evidence")?,
                已过期: 项["isOutdated"].as_bool().ok_or("incomplete_evidence")?,
            };
            if let Some(标识) = 项.pointer("/comments/nodes/0/id").and_then(Value::as_str) {
                线程.insert(标识.to_owned(), 状态);
            }
        }
        match 列表["pageInfo"]["hasNextPage"].as_bool() {
            Some(false) => return Ok(线程),
            Some(true) => {
                let 游标 = 列表["pageInfo"]["endCursor"]
                    .as_str()
                    .filter(|值| !值.is_empty())
                    .ok_or("incomplete_evidence")?;
                if !游标集合.insert(游标.to_owned()) {
                    return Err("incomplete_evidence");
                }
                当前游标 = Some(游标.to_owned());
            }
            None => return Err("incomplete_evidence"),
        }
    }
}

pub async fn 核对(gh: &Path, kodus: &Path, 目录: &Path, 仓库: &str, 编号: u64) -> Value {
    let 结果 = 核对完整(gh, kodus, 目录, 仓库, 编号).await;
    结果.unwrap_or_else(|原因| json!({"state":"unknown","reason":原因,"kodyGatePassed":false}))
}

async fn 核对完整(
    gh: &Path,
    kodus: &Path,
    目录: &Path,
    仓库: &str,
    编号: u64,
) -> Result<Value, &'static str> {
    if 编号 == 0
        || 仓库.split('/').count() != 2
        || 仓库.split('/').any(|值| {
            值.is_empty()
                || !值
                    .bytes()
                    .all(|字| 字.is_ascii_alphanumeric() || b"-_.".contains(&字))
        })
    {
        return Err("invalid_target");
    }
    let 请求 = format!("repos/{仓库}/pulls/{编号}");
    let 快照 = 读取(gh, 目录, &["api", "--hostname", "github.com", &请求]).await?;
    let 头 = 快照["head"]["sha"].as_str().ok_or("invalid_evidence")?;
    let 基线 = 快照["base"]["sha"].as_str().ok_or("invalid_evidence")?;
    let 目标分支 = 快照["base"]["ref"].as_str().ok_or("invalid_evidence")?;
    let 普通路径 = format!("repos/{仓库}/issues/{编号}/comments");
    let 行内路径 = format!("{请求}/comments");
    let 审查路径 = format!("{请求}/reviews");
    let 检查路径 = format!("repos/{仓库}/commits/{头}/check-runs?filter=all");
    let 状态路径 = format!("repos/{仓库}/commits/{头}/statuses");
    let 编号文本 = 编号.to_string();
    let 审查参数 = [
        "pr",
        "reviews",
        &编号文本,
        "--repo",
        仓库,
        "--limit",
        "100",
        "--json",
    ];
    let (普通, 行内, 审查, 线程, 检查, 状态, 轮次) = tokio::join!(
        读取分页接口(gh, 目录, &普通路径, None),
        读取分页接口(gh, 目录, &行内路径, None),
        读取分页接口(gh, 目录, &审查路径, None),
        审查线程(gh, 目录, 仓库, 编号, 头, 基线),
        读取分页接口(gh, 目录, &检查路径, Some("check_runs")),
        读取分页接口(gh, 目录, &状态路径, None),
        读取(kodus, 目录, &审查参数),
    );
    let (普通, 行内, 审查, 线程, 检查, 状态) = (普通?, 行内?, 审查?, 线程?, 检查?, 状态?);
    let 最新 = 读取(gh, 目录, &["api", "--hostname", "github.com", &请求]).await?;
    if 最新["head"]["sha"] != 头
        || 最新["base"]["sha"] != 基线
        || 最新["base"]["ref"] != 目标分支
        || 最新["comments"].as_u64() != Some(普通.len() as u64)
        || 最新["review_comments"].as_u64() != Some(行内.len() as u64)
        || 最新["comments"] != 快照["comments"]
        || 最新["review_comments"] != 快照["review_comments"]
    {
        return Err("changed_diff");
    }
    let 查询分支: String = url::form_urlencoded::byte_serialize(目标分支.as_bytes()).collect();
    let 分支路径 = format!("repos/{仓库}/branches/{查询分支}");
    let 分支 = 读取(gh, 目录, &["api", "--hostname", "github.com", &分支路径]).await?;
    let 最新基线 = 分支["commit"]["sha"]
        .as_str()
        .ok_or("incomplete_evidence")?;
    let 意见 = 汇总意见(&行内, &审查, &普通, &线程);
    let (门禁, 官方检查) = 最新审查门禁(&检查, &状态, 头)?;
    let 门禁状态 = 门禁.map(门禁证据::状态);
    let (轮次, 轮次缺失原因) = match 轮次 {
        Ok(值) if 值["truncated"] == false && 值["runs"].is_array() => (Some(值), None),
        Ok(值) if 值["truncated"] == true => (None, Some("kodus_history_truncated")),
        Ok(_) => (None, Some("invalid_kodus_history")),
        Err(原因) => (None, Some(原因)),
    };
    let 当前轮次 = 轮次
        .as_ref()
        .and_then(|值| 值["runs"].as_array())
        .and_then(|值| {
            值.iter()
                .find(|项| 项["reviewedCommitSha"] == 头 && 项["recordedReviewedHeadSha"] == 头)
        });
    let 未解决 = 当前轮次
        .and_then(|值| 值.pointer("/suggestionsCount/unresolved"))
        .and_then(Value::as_u64);
    let 运行中 = 门禁状态 == Some("pending");
    let 有问题 = matches!(门禁状态, Some("error" | "failure" | "action_required"))
        || 未解决.is_some_and(|值| 值 > 0)
        || 意见
            .iter()
            .any(|项| 项["resolution"] != "resolved" && 涉及当前差异(项, 头));
    let 有待归属 = 意见.iter().any(|项| {
        项["rootCommentUnverified"] == true
            || (项["source"] == "comment" && 项["headSha"].is_null())
            || (项["source"] == "inline"
                && 项["resolution"] != "resolved"
                && 项["threadOutdated"].is_null())
    });
    let 已审 = 门禁状态.is_some()
        || 轮次
            .as_ref()
            .and_then(|值| 值["runs"].as_array())
            .is_some_and(|值| !值.is_empty());
    let 审查实际成功 = 当前轮次.is_some_and(|项| crate::Kody服务::审查运行状态(项) == "success");
    // 分支比较链接会随推送变化。只有固定 SHA 或关联到本轮的官方检查可作为范围证据。
    let 已审差异 = format!("https://github.com/{仓库}/compare/{基线}...{头}");
    let 当前差异已审 = 审查实际成功
        && 未解决 == Some(0)
        && !有问题
        && !有待归属
        && !运行中
        && 当前轮次.is_some_and(|项| {
            项["compareUrl"] == 已审差异
                || 官方检查.is_some_and(|检查| 检查覆盖审查轮次(检查, 项, &快照))
        });
    let 基线已更新 = 最新基线 != 基线;
    let 审查通过 = 当前差异已审 && !基线已更新 && 门禁 == Some(门禁证据::检查("success"));
    let 缺少官方检查 = 当前差异已审 && !matches!(门禁, Some(门禁证据::检查(_)));
    let 未通过原因 = 轮次缺失原因
        .or_else(|| 基线已更新.then_some("base_advanced"))
        .or_else(|| 缺少官方检查.then_some("missing_official_review_check"));
    let 审查状态 = if 轮次.is_none() {
        "unknown"
    } else if 有问题 {
        "findings"
    } else if 运行中 {
        "running"
    } else if 审查通过 {
        "passed"
    } else if 基线已更新 {
        "stale"
    } else if 缺少官方检查 {
        "unknown"
    } else if 当前轮次.is_none() && 已审 {
        "stale"
    } else if 有待归属 || 当前轮次.is_some() {
        "awaitingReReview"
    } else {
        "notReviewed"
    };
    Ok(
        json!({"repository":仓库,"number":编号,"headSha":头,"baseSha":基线,"currentBaseSha":最新基线,"state":审查状态,
        "kodyGatePassed":审查通过,"knownUnresolved":未解决,"findings":意见,
        "reason":未通过原因,
        "executionId":当前轮次.and_then(|项| 项["executionId"].as_str()),
        "trustedSummaries":普通.iter().filter(|项| 官方审查机器人(项)
            && 项["body"].as_str().is_some_and(|正文| 正文.starts_with("## 代码审查已完成")
                || 正文.starts_with("## Code review completed"))).count(),
        "counts":{"comments":普通.len(),"inline":行内.len(),"reviews":审查.len(),"threads":线程.len(),
            "checkRuns":检查.len(),"commitStatuses":状态.len(),
            "trustedKodyComments":普通.iter().filter(|项目| 官方审查机器人(项目)).count()}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 同一提交只采用最新的官方检查结论() {
        let 检查 = |编号, 状态, 结论| {
            json!({"id":编号,"head_sha":"current","app":{"id":APP_ID},
                "name":审查检查名称,"status":状态,"conclusion":结论})
        };
        let 失败 = 检查(1, "completed", Some("failure"));
        let 通过 = 检查(2, "completed", Some("success"));
        let 排队 = 检查(3, "queued", None);
        assert_eq!(
            最新审查门禁(&[通过.clone(), 失败.clone()], &[], "current").map(|(证据, _)| 证据),
            Ok(Some(门禁证据::检查("success")))
        );
        assert_eq!(
            最新审查门禁(&[通过, 排队, 失败], &[], "current").map(|(证据, _)| 证据),
            Ok(Some(门禁证据::检查("pending")))
        );
        assert_eq!(
            最新审查门禁(&[检查(4, "completed", Some("success"))], &[], "old"),
            Err("changed_review_check_head")
        );
    }

    #[test]
    fn 以固定提交接口为准识别无独立提交字段的官方状态() {
        let 状态 = |编号, 阶段| {
            json!({"id":编号,"context":审查检查名称,"state":阶段,
            "creator":{"id":BOT_ID,"login":BOT_LOGIN,"type":"Bot"}})
        };
        let 最新 = 状态(2, "pending");
        let 旧 = 状态(1, "success");
        assert_eq!(
            最新审查门禁(&[], &[最新, 旧], "current"),
            Ok((Some(门禁证据::提交状态("pending")), None))
        );
        let 成功状态 = [状态(3, "success")];
        let (仅提交成功, 官方检查) = 最新审查门禁(&[], &成功状态, "current").unwrap();
        assert_eq!(仅提交成功, Some(门禁证据::提交状态("success")));
        assert!(官方检查.is_none());
        assert_ne!(仅提交成功, Some(门禁证据::检查("success")));
    }

    #[test]
    fn 检查必须绑定拉取请求头基线及同一审查轮次() {
        let 引用 = |名称, 提交, 仓库| json!({"ref":名称,"sha":提交,"repo":{"id":仓库}});
        let 请求 = json!({"number":202,"head":引用("work", "head", 10),
            "base":引用("main", "base", 20)});
        let 检查 = json!({"started_at":"2026-12-12T18:10:35Z",
            "completed_at":"2026-12-12T18:13:16Z","pull_requests":[请求.clone()]});
        let 轮次 = json!({"automationExecution":{"createdAt":"2026-12-12T18:10:34.841Z",
            "updatedAt":"2026-12-12T18:13:19.464Z"}});
        assert!(检查覆盖审查轮次(&检查, &轮次, &请求));
        for (路径, 值) in [
            ("/base/sha", json!("new-base")),
            ("/base/ref", json!("release")),
            ("/base/repo/id", json!(21)),
            ("/head/sha", json!("new-head")),
            ("/number", json!(203)),
        ] {
            let mut 其他 = 请求.clone();
            *其他.pointer_mut(路径).unwrap() = 值;
            assert!(!检查覆盖审查轮次(&检查, &轮次, &其他));
        }
        let mut 旧轮次的检查 = 检查;
        旧轮次的检查["started_at"] = json!("2026-12-12T18:07:35Z");
        assert!(!检查覆盖审查轮次(&旧轮次的检查, &轮次, &请求));
    }

    #[test]
    fn 普通评论必须来自官方审查身份() {
        let mut 条目 = json!({"user":{"id":BOT_ID,"type":"Bot","login":BOT_LOGIN},
            "performed_via_github_app":{"id":APP_ID,"slug":"kody-ai"}});
        assert!(官方审查机器人(&条目));
        条目["performed_via_github_app"]["id"] = json!(1);
        assert!(!官方审查机器人(&条目));
        条目["performed_via_github_app"] = Value::Null;
        条目["user"]["id"] = json!(1);
        assert!(!官方审查机器人(&条目));
        assert!(问题("## 代码审查已完成！").is_none());
        assert_eq!(
            问题(
                "![kody code-review](badge) ![high](severity_level-high-x)\n\n**问题**\n<!-- kody-codereview -->"
            ),
            Some(("问题", "high"))
        );
    }

    #[test]
    fn 同名意见保留原始提交及各轮证据() {
        let 行内项 = |提交, 行号, 节点, 标题: &str| {
            json!({
                "body": format!("<!-- kody-codereview -->\n**{标题}**"),
                "path": "src/check.rs", "original_commit_id": 提交, "commit_id": "new",
                "original_line": 行号, "node_id": 节点, "html_url": 节点,
                "user": {"id": BOT_ID, "login": BOT_LOGIN, "type": "Bot"}
            })
        };
        let 根评论 = |编号, 链接, 标题: &str| {
            json!({
                "body": format!("![high](severity_level-high-x)\n**{标题}**\n<!-- kody-codereview -->"),
                "id": 编号, "html_url": 链接,
                "user": {"id": BOT_ID, "login": BOT_LOGIN, "type": "Bot"}
            })
        };
        let 证据 = 汇总意见(
            &[
                行内项("old", 17, "old-thread", "同名意见"),
                行内项("new", 17, "new-thread", "同名意见"),
                行内项("new", 32, "second-thread", "同名意见"),
                行内项("new", 54, "unique-thread", "独立意见"),
            ],
            &[],
            &[
                根评论(1, "first", "同名意见"),
                根评论(2, "second", "同名意见"),
                根评论(3, "third", "独立意见"),
                根评论(4, "fourth", "独立意见"),
            ],
            &BTreeMap::from([
                (
                    "old-thread".into(),
                    线程状态 {
                        已解决: false,
                        已过期: false,
                    },
                ),
                (
                    "second-thread".into(),
                    线程状态 {
                        已解决: false,
                        已过期: true,
                    },
                ),
                (
                    "unique-thread".into(),
                    线程状态 {
                        已解决: true,
                        已过期: false,
                    },
                ),
            ]),
        );
        assert_eq!(证据.len(), 6);
        let 旧意见 = 证据.iter().find(|项| 项["url"] == "old-thread").unwrap();
        assert_eq!(旧意见["headSha"], "old");
        assert_eq!(旧意见["resolution"], "unresolved");
        assert_eq!(旧意见["positionHeadSha"], "new");
        assert!(涉及当前差异(旧意见, "new"));
        let 过期意见 = 证据.iter().find(|项| 项["url"] == "second-thread").unwrap();
        assert!(!涉及当前差异(过期意见, "new"));
        assert_eq!(
            证据
                .iter()
                .filter(|项| 项["title"] == "同名意见" && 项["headSha"] == "new")
                .count(),
            2
        );
        let 独立意见 = 证据.iter().find(|项| 项["url"] == "unique-thread").unwrap();
        assert_eq!(独立意见["rootCommentUnverified"], true);
        assert_eq!(独立意见["rootComments"][1]["url"], "fourth");
        assert_eq!(独立意见["sourceSeverity"], "unknown");
        assert_eq!(独立意见["severity"], "high");
    }

    #[test]
    fn 行内回复按所属线程核验解决和过期状态() {
        let 行内评论 = |编号, 节点: &str, 首评: Option<u64>| {
            json!({
                "id": 编号, "node_id": 节点, "in_reply_to_id": 首评, "html_url": 节点,
                "body": if 首评.is_some() {
                    "![high](severity_level-high-x)\n<!-- kody-codereview -->\n**同名意见**"
                } else {
                    "![low](severity_level-low-x)\n<!-- kody-codereview -->\n**同名意见**"
                },
                "path": "src/check.rs", "line": 17, "commit_id": "current",
                "user": {"id": BOT_ID, "login": BOT_LOGIN, "type": "Bot"}
            })
        };
        let 证据 = 汇总意见(
            &[
                行内评论(1_u64, "resolved-root", None),
                行内评论(2_u64, "resolved-reply", Some(1)),
                行内评论(3_u64, "uncorrelated-reply", Some(9)),
            ],
            &[],
            &[],
            &BTreeMap::from([(
                "resolved-root".into(),
                线程状态 {
                    已解决: true,
                    已过期: false,
                },
            )]),
        );
        let 已解决回复 = 证据
            .iter()
            .find(|意见| 意见["url"] == "resolved-reply")
            .unwrap();
        assert_eq!(已解决回复["resolution"], "resolved");
        assert_eq!(已解决回复["threadOutdated"], false);
        assert_eq!(已解决回复["severity"], "high");
        assert!(证据.iter().any(|意见| 意见["url"] == "resolved-root"));
        let 未能关联 = 证据
            .iter()
            .find(|意见| 意见["url"] == "uncorrelated-reply")
            .unwrap();
        assert_eq!(未能关联["resolution"], "unresolved");
        assert_eq!(未能关联["threadOutdated"], Value::Null);
    }

    #[test]
    fn 同名回复参与普通评论去重且保留每条原始证据() {
        let 行内 = |编号, 节点: &str, 首评: Option<u64>, 标题: &str| {
            json!({
                "id": 编号, "node_id": 节点, "in_reply_to_id": 首评, "html_url": 节点,
                "body": format!("<!-- kody-codereview -->\n**{标题}**"),
                "path": "src/check.rs", "line": 17, "commit_id": "current",
                "user": {"id": BOT_ID, "login": BOT_LOGIN, "type": "Bot"}
            })
        };
        let 普通 = json!({
            "id": 42, "html_url": "standalone",
            "body": "![high](severity_level-high-x)\n<!-- kody-codereview -->\n**同名意见**",
            "user": {"id": BOT_ID, "login": BOT_LOGIN, "type": "Bot"}
        });
        let 状态 = 线程状态 {
            已解决: true,
            已过期: false,
        };
        let 线程 = BTreeMap::from([("root-a".into(), 状态), ("root-b".into(), 状态)]);
        let 首评 = 行内(1, "root-a", None, "同名意见");
        let 同线程 = 行内(2, "reply-a", Some(1), "同名意见");
        let 另一首评 = 行内(3, "root-b", None, "另一意见");
        let 跨线程 = 行内(4, "reply-b", Some(3), "同名意见");
        let 未核实 = 行内(5, "untracked", Some(9), "同名意见");
        let 去重 = 汇总意见(
            &[同线程.clone(), 首评.clone()],
            &[],
            std::slice::from_ref(&普通),
            &线程,
        );
        assert_eq!(去重.len(), 2);
        assert_eq!(去重[0]["url"], "reply-a");
        assert_eq!(去重[1]["url"], "root-a");
        assert_eq!(去重[1]["rootCommentUrl"], "standalone");
        assert_eq!(去重[1]["rootCommentUnverified"], true);

        for 额外 in [跨线程, 未核实, 行内(6, "root-b", None, "同名意见")] {
            let 证据 = 汇总意见(
                &[首评.clone(), 同线程.clone(), 另一首评.clone(), 额外],
                &[],
                std::slice::from_ref(&普通),
                &线程,
            );
            assert_eq!(证据.len(), 5);
            assert!(证据.iter().all(|项| 项.get("rootCommentUrl").is_none()));
            assert_eq!(证据[4]["source"], "comment");
            assert_eq!(证据[4]["url"], "standalone");
        }
    }
}
