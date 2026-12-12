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

async fn 审查线程(
    gh: &Path,
    目录: &Path,
    仓库: &str,
    编号: u64,
    头: &str,
    基线: &str,
) -> Result<BTreeMap<String, bool>, &'static str> {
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
            let 解决 = 项["isResolved"].as_bool().ok_or("incomplete_evidence")?;
            if let Some(标识) = 项.pointer("/comments/nodes/0/id").and_then(Value::as_str) {
                线程.insert(标识.to_owned(), 解决);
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
        || 最新["comments"].as_u64() != Some(普通.len() as u64)
        || 最新["review_comments"].as_u64() != Some(行内.len() as u64)
        || 最新["comments"] != 快照["comments"]
        || 最新["review_comments"] != 快照["review_comments"]
    {
        return Err("changed_diff");
    }
    let mut 问题集 = BTreeMap::<(String, String), Value>::new();
    for (类别, 列表) in [("inline", &行内), ("review", &审查), ("comment", &普通)] {
        for 条目 in 列表.iter().filter(|项| 官方审查机器人(项)) {
            let Some((标题, 严重度)) = 条目["body"].as_str().and_then(问题) else {
                continue;
            };
            let 键 = (
                标题.to_owned(),
                条目["path"].as_str().unwrap_or("").to_owned(),
            );
            let 已解决 = 类别 == "inline"
                && 条目["node_id"]
                    .as_str()
                    .is_some_and(|id| 线程.get(id) == Some(&true));
            let 新项 = json!({"title":标题,"severity":严重度,"source":类别,"url":条目["html_url"],
                "headSha":条目["commit_id"],"resolution":if 已解决 {"resolved"} else {"unresolved"}});
            if 类别 == "comment" {
                let mut 同名 = 问题集.iter_mut().filter(|((名称, _), _)| 名称 == 标题);
                if let Some((_, 对应)) = 同名.next()
                    && 同名.next().is_none()
                {
                    对应["rootCommentUrl"] = 新项["url"].clone();
                    // Resolving a GitHub thread does not resolve the separate root comment.
                    对应["rootCommentUnverified"] = json!(true);
                    对应["severity"] = json!(严重度);
                    continue;
                }
            }
            问题集
                .entry(键)
                .and_modify(|已有: &mut Value| {
                    if 已有["resolution"] == "resolved" && 新项["resolution"] == "unresolved" {
                        *已有 = 新项.clone();
                    }
                })
                .or_insert(新项);
        }
    }
    let 意见: Vec<_> = 问题集.into_values().collect();
    let 审查检查: Vec<_> = 检查.iter().filter(|项| 项["app"]["id"] == APP_ID).collect();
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
    let 官方状态 = 状态.iter().find(|项| {
        项["creator"]["id"] == BOT_ID
            && 项["creator"]["type"] == "Bot"
            && 项["context"] == "Kody Code Review"
            && 项["sha"] == 头
    });
    let 运行中 = 官方状态.is_some_and(|项| 项["state"] == "pending")
        || 审查检查
            .iter()
            .any(|项| matches!(项["status"].as_str(), Some("queued" | "in_progress")));
    let 有问题 = 官方状态
        .is_some_and(|项| matches!(项["state"].as_str(), Some("error" | "failure")))
        || 未解决.is_some_and(|值| 值 > 0)
        || 意见
            .iter()
            .any(|项| 项["resolution"] != "resolved" && 项["headSha"] == 头)
        || 审查检查.iter().any(|项| {
            matches!(
                项["conclusion"].as_str(),
                Some("failure" | "action_required")
            )
        });
    let 有待归属 = 意见.iter().any(|项| {
        项["rootCommentUnverified"] == true
            || (项["source"] == "comment" && 项["headSha"].is_null())
    });
    let 已审 = !审查检查.is_empty()
        || 轮次
            .as_ref()
            .and_then(|值| 值["runs"].as_array())
            .is_some_and(|值| !值.is_empty());
    let 审查实际成功 = 当前轮次.is_some_and(|项| {
        项.pointer("/automationExecution/status")
            .and_then(Value::as_str)
            == Some("success")
            && 项["codeReviewTimeline"].as_array().is_some_and(|阶段| {
                !阶段.is_empty() && 阶段.iter().all(|阶段| 阶段["status"] == "success")
            })
    });
    // A ref-based compare URL can drift after the review. Only immutable SHA pairs attest its diff.
    let 已审差异 = format!("https://github.com/{仓库}/compare/{基线}...{头}");
    let 审查通过 = 审查实际成功
        && 未解决 == Some(0)
        && !有问题
        && !有待归属
        && !运行中
        && 当前轮次.is_some_and(|项| 项["compareUrl"] == 已审差异)
        && 审查检查
            .iter()
            .any(|项| 项["head_sha"] == 头 && 项["conclusion"] == "success");
    let 审查状态 = if 轮次.is_none() {
        "unknown"
    } else if 有问题 {
        "findings"
    } else if 运行中 {
        "running"
    } else if 审查通过 {
        "passed"
    } else if 当前轮次.is_none() && 已审 {
        "stale"
    } else if 有待归属 || 当前轮次.is_some() {
        "awaitingReReview"
    } else {
        "notReviewed"
    };
    Ok(
        json!({"repository":仓库,"number":编号,"headSha":头,"baseSha":基线,"state":审查状态,
        "kodyGatePassed":审查通过,"knownUnresolved":未解决,"findings":意见,
        "reason":轮次缺失原因,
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
}
