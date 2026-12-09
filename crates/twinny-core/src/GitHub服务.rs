//! GitHub 认证请求和仓库核验，供已授权的业务入口共用。

use std::time::Duration;

use octocrab::{Error, Octocrab, models::Repository};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum GitHub错误 {
    #[error("GitHub 凭据无效或已失效")]
    凭据失效,
    #[error("GitHub 拒绝访问，请检查令牌权限和组织策略")]
    拒绝访问,
    #[error("GitHub 仓库不存在或当前账号不可访问")]
    仓库不可访问,
    #[error("GitHub 请求受限，请在允许后重试")]
    请求受限 { 恢复时刻: Option<u64> },
    #[error("GitHub 返回的身份或仓库信息无法确认")]
    身份未确认,
    #[error("使用私有仓库作为备份目标")]
    需要私有仓库,
    #[error("GitHub 未确认此账号可向备份仓库写入")]
    仓库不可写,
    #[error("GitHub 请求超时")]
    请求超时,
    #[error("GitHub 服务暂不可用")]
    服务不可用,
}

pub struct GitHub服务 {
    客户端: Octocrab,
}

#[derive(Debug, PartialEq, Eq)]
pub struct GitHub账号 {
    pub 编号: u64,
    pub 用户名: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct GitHub备份仓库 {
    pub 编号: u64,
    pub 完整名称: String,
}

impl GitHub服务 {
    /// 调用方从已授权的凭据存储取得令牌。服务本身不持久化凭据。
    pub fn 使用令牌(令牌: String) -> Result<Self, GitHub错误> {
        if 令牌.is_empty() || !令牌.bytes().all(|字节| (0x21..=0x7e).contains(&字节)) {
            return Err(GitHub错误::凭据失效);
        }
        let 传输 = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(25))
            .build()
            .map_err(|_| GitHub错误::服务不可用)?;
        let 客户端 = Octocrab::builder()
            .personal_token(令牌)
            .add_header(
                "x-github-api-version".parse().expect("固定请求头"),
                "2026-03-10".into(),
            )
            .build_with_reqwest(传输)
            .map_err(|_| GitHub错误::服务不可用)?;
        Ok(Self { 客户端 })
    }

    pub async fn 核对账号(&self) -> Result<GitHub账号, GitHub错误> {
        let 账号 = self.客户端.current().user().await.map_err(归类)?;
        if 账号.id.0 == 0 || 账号.login.is_empty() {
            return Err(GitHub错误::身份未确认);
        }
        Ok(GitHub账号 {
            编号: 账号.id.0,
            用户名: 账号.login,
        })
    }

    /// 核验私有属性与仓库身份。仓库级权限只是必要条件，实际写入仍由 GitHub 校验。
    pub async fn 核对备份仓库(
        &self,
        完整名称: &str,
        已绑定编号: Option<u64>,
    ) -> Result<GitHub备份仓库, GitHub错误> {
        let (所有者, 仓库名) = 拆分仓库名称(完整名称)?;
        let 仓库 = self
            .客户端
            .repos(所有者, 仓库名)
            .get()
            .await
            .map_err(归类)?;
        验证备份仓库(仓库, 完整名称, 已绑定编号)
    }
}

fn 拆分仓库名称(完整名称: &str) -> Result<(&str, &str), GitHub错误> {
    let (所有者, 仓库) = 完整名称.split_once('/').ok_or(GitHub错误::身份未确认)?;
    if 所有者.is_empty()
        || !所有者
            .bytes()
            .all(|字节| 字节.is_ascii_alphanumeric() || 字节 == b'-')
        || 仓库.is_empty()
        || matches!(仓库, "." | "..")
        || !仓库
            .bytes()
            .all(|字节| 字节.is_ascii_alphanumeric() || matches!(字节, b'-' | b'_' | b'.'))
    {
        return Err(GitHub错误::身份未确认);
    }
    Ok((所有者, 仓库))
}

fn 验证备份仓库(
    仓库: Repository,
    预期名称: &str,
    已绑定编号: Option<u64>,
) -> Result<GitHub备份仓库, GitHub错误> {
    let 名称 = 仓库
        .full_name
        .filter(|名称| 名称.eq_ignore_ascii_case(预期名称))
        .ok_or(GitHub错误::身份未确认)?;
    if 仓库.id.0 == 0 || 已绑定编号.is_some_and(|编号| 编号 != 仓库.id.0) {
        return Err(GitHub错误::身份未确认);
    }
    if 仓库.private != Some(true) || 仓库.visibility.as_deref() != Some("private") {
        return Err(GitHub错误::需要私有仓库);
    }
    if 仓库.archived != Some(false)
        || 仓库.disabled != Some(false)
        || !仓库.permissions.is_some_and(|权限| 权限.push)
    {
        return Err(GitHub错误::仓库不可写);
    }
    Ok(GitHub备份仓库 {
        编号: 仓库.id.0,
        完整名称: 名称,
    })
}

fn 归类(错误: Error) -> GitHub错误 {
    match 错误 {
        Error::GitHub { source: 响应, .. } => match 响应.status_code.as_u16() {
            401 => GitHub错误::凭据失效,
            404 => GitHub错误::仓库不可访问,
            429 => GitHub错误::请求受限 {
                恢复时刻: 响应.rate_limit_reset,
            },
            403 if 响应.headers.as_ref().is_some_and(|头| {
                头.contains_key("retry-after")
                    || 头.get("x-ratelimit-remaining").is_some_and(|值| 值 == "0")
            }) =>
            {
                GitHub错误::请求受限 {
                    恢复时刻: 响应.rate_limit_reset,
                }
            }
            403 => GitHub错误::拒绝访问,
            _ => GitHub错误::服务不可用,
        },
        Error::Reqwest { source: 传输, .. } if 传输.is_timeout() => GitHub错误::请求超时,
        _ => GitHub错误::服务不可用,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn 缺失非私有或不匹配时拒绝备份() {
        let 仓库 = json!({
            "id": 24, "name": "Backup", "full_name": "Owner/Backup",
            "url": "https://api.github.com/repos/Owner/Backup",
            "private": true, "visibility": "private", "disabled": false, "archived": false,
            "permissions": {"admin": false, "pull": true, "push": true}
        });
        let 核对 = |数据, 编号| {
            验证备份仓库(serde_json::from_value(数据).unwrap(), "owner/backup", 编号)
        };
        assert_eq!(核对(仓库.clone(), Some(24)).unwrap().编号, 24);
        assert_eq!(核对(仓库.clone(), Some(25)), Err(GitHub错误::身份未确认));
        let mut 修改 = 仓库.clone();
        修改["visibility"] = json!("internal");
        assert_eq!(核对(修改, Some(24)), Err(GitHub错误::需要私有仓库));
        let mut 修改 = 仓库;
        修改["permissions"]["push"] = json!(false);
        assert_eq!(核对(修改, None), Err(GitHub错误::仓库不可写));
        assert!(拆分仓库名称("owner/../repo").is_err());
        assert!(拆分仓库名称("owner/repo?access_token=invalid").is_err());
    }

    #[tokio::test]
    #[ignore = "需要显式提供已授权 GitHub 令牌，只读取账号和指定仓库"]
    async fn 官方接口确认账号和仓库访问() {
        let 令牌 = std::env::var("TWINNY_TEST_GITHUB_TOKEN").expect("缺少测试凭据");
        let 服务 = GitHub服务::使用令牌(令牌).unwrap();
        assert!(服务.核对账号().await.is_ok());
        let 仓库 = std::env::var("TWINNY_TEST_GITHUB_PUBLIC_REPO").expect("缺少公开测试仓库");
        assert_eq!(
            服务.核对备份仓库(&仓库, None).await,
            Err(GitHub错误::需要私有仓库)
        );
    }
}
