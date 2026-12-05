#![forbid(unsafe_code)]

use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{cmp::Ordering, fs, path::Path};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum 发行错误 {
    #[error("无效发行版本：{0}")]
    无效版本(String),
    #[error("归档 SHA-256 校验失败")]
    摘要不匹配,
    #[error("稳定版候选必须高于现有稳定版")]
    稳定版未升级,
    #[error("GitHub 发行身份或状态无效：{0}")]
    发行身份(String),
    #[error("GitHub 发行资产无效：{0}")]
    资产(String),
    #[error("GitHub 发行操作失败：{0}")]
    远端(String),
    #[error(transparent)]
    文件(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum 发行渠道 {
    稳定版,
    Alpha,
    Rc,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHub资产 {
    pub name: String,
    pub state: String,
    pub digest: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHub发行 {
    pub id: u64,
    pub tag_name: String,
    pub draft: bool,
    pub prerelease: bool,
    pub body: Option<String>,
    pub assets: Vec<GitHub资产>,
}

/// 写入前调用；已公开发行只允许进行只读校验。
pub fn 校验发行<'a>(
    发行: &GitHub发行,
    编号: u64,
    版本: &str,
    运行标识: &str,
    文件: &'a [(String, Vec<u8>)],
) -> Result<Vec<&'a str>, 发行错误> {
    let (_, 渠道) = 解析发行版本(版本)?;
    if 编号 == 0
        || 发行.id != 编号
        || 发行.tag_name != 版本
        || 发行.prerelease != (渠道 != 发行渠道::稳定版)
    {
        return Err(发行错误::发行身份("编号、标签或渠道不匹配".into()));
    }
    if 发行.draft {
        if 运行标识.is_empty()
            || 运行标识.starts_with('0')
            || !运行标识.bytes().all(|c| c.is_ascii_digit())
        {
            return Err(发行错误::发行身份("工作流运行标识无效".into()));
        }
        let 标记 = format!("<!-- twinny-release-run:{运行标识} -->");
        if !发行
            .body
            .as_deref()
            .unwrap_or_default()
            .lines()
            .any(|行| 行 == 标记)
        {
            return Err(发行错误::发行身份("草稿属于其他工作流运行".into()));
        }
    }
    let mut 缺失 = Vec::new();
    for (名称, 内容) in 文件 {
        let 匹配: Vec<_> = 发行
            .assets
            .iter()
            .filter(|资产| 资产.name == *名称)
            .collect();
        match 匹配.as_slice() {
            [] => 缺失.push(名称.as_str()),
            [资产]
                if 资产.state == "uploaded"
                    && 资产.digest.as_deref()
                        == Some(format!("sha256:{:x}", Sha256::digest(内容)).as_str()) => {}
            _ => return Err(发行错误::资产(名称.clone())),
        }
    }
    Ok(缺失)
}

pub trait 发行服务 {
    fn 读取(&mut self) -> Result<Option<GitHub发行>, 发行错误>;
    fn 等待新草稿(&mut self, 编号: u64) -> Result<GitHub发行, 发行错误>;
    fn 校验顺序(&mut self, 版本: &str) -> Result<(), 发行错误>;
    fn 创建草稿(&mut self, 版本: &str) -> Result<u64, 发行错误>;
    fn 上传(&mut self, 编号: u64, 名称: &str, 内容: &[u8]) -> Result<(), 发行错误>;
    fn 公开(&mut self, 编号: u64, 最新版: bool) -> Result<(), 发行错误>;
}

pub fn 对齐发行(
    服务: &mut impl 发行服务,
    版本: &str,
    运行标识: &str,
    文件: &[(String, Vec<u8>)],
) -> Result<(), 发行错误> {
    let (_, 渠道) = 解析发行版本(版本)?;
    if 运行标识.is_empty()
        || 运行标识.starts_with('0')
        || !运行标识.bytes().all(|c| c.is_ascii_digit())
    {
        return Err(发行错误::发行身份("工作流运行标识无效".into()));
    }
    let 发行 = match 服务.读取()? {
        Some(发行) => 发行,
        None => {
            服务.校验顺序(版本)?;
            let 编号 = 服务.创建草稿(版本)?;
            let 草稿 = 服务.等待新草稿(编号)?;
            if 草稿.id != 编号 || !草稿.draft {
                return Err(发行错误::发行身份("新草稿身份或状态改变".into()));
            }
            草稿
        }
    };
    let 编号 = 发行.id;
    let 缺失 = 校验发行(&发行, 编号, 版本, 运行标识, 文件)?;
    if !发行.draft {
        return if 缺失.is_empty() {
            Ok(())
        } else {
            Err(发行错误::资产("已公开发行缺少资产".into()))
        };
    }
    for (名称, 内容) in 文件 {
        let 当前 = 服务
            .读取()?
            .ok_or_else(|| 发行错误::发行身份("草稿不存在".into()))?;
        if !当前.draft {
            return Err(发行错误::发行身份("草稿状态改变".into()));
        }
        if !校验发行(&当前, 编号, 版本, 运行标识, 文件)?.contains(&名称.as_str())
        {
            continue;
        }
        服务.校验顺序(版本)?;
        let 上传前 = 服务
            .读取()?
            .ok_or_else(|| 发行错误::发行身份("草稿不存在".into()))?;
        if !上传前.draft {
            return Err(发行错误::发行身份("草稿状态改变".into()));
        }
        if 校验发行(&上传前, 编号, 版本, 运行标识, 文件)?.contains(&名称.as_str())
        {
            服务.上传(编号, 名称, 内容)?;
        }
    }
    let 当前 = 服务
        .读取()?
        .ok_or_else(|| 发行错误::发行身份("草稿不存在".into()))?;
    if !当前.draft || !校验发行(&当前, 编号, 版本, 运行标识, 文件)?.is_empty() {
        return Err(发行错误::发行身份("草稿状态改变或资产缺失".into()));
    }
    服务.校验顺序(版本)?;
    let 发布前 = 服务
        .读取()?
        .ok_or_else(|| 发行错误::发行身份("草稿不存在".into()))?;
    if !发布前.draft || !校验发行(&发布前, 编号, 版本, 运行标识, 文件)?.is_empty()
    {
        return Err(发行错误::发行身份("草稿状态改变或资产缺失".into()));
    }
    服务.公开(编号, 渠道 == 发行渠道::稳定版)?;
    let 已发布 = 服务
        .读取()?
        .ok_or_else(|| 发行错误::发行身份("已公开发行不存在".into()))?;
    if 已发布.draft || !校验发行(&已发布, 编号, 版本, 运行标识, 文件)?.is_empty()
    {
        return Err(发行错误::发行身份("发行公开后校验失败".into()));
    }
    Ok(())
}

pub fn 解析发行版本(文本: &str) -> Result<(Version, 发行渠道), 发行错误> {
    let 版本 = Version::parse(文本).map_err(|_| 发行错误::无效版本(文本.into()))?;
    if !版本.build.is_empty() {
        return Err(发行错误::无效版本(文本.into()));
    }
    let 片段: Vec<_> = 版本.pre.as_str().split('.').collect();
    let 正整数 =
        |s: &str| !s.is_empty() && !s.starts_with('0') && s.bytes().all(|c| c.is_ascii_digit());
    let 渠道 = match 片段.as_slice() {
        [""] => 发行渠道::稳定版,
        ["alpha", n] if 正整数(n) => 发行渠道::Alpha,
        ["alpha", n, m] if 正整数(n) && 正整数(m) => 发行渠道::Alpha,
        ["rc", n] if 正整数(n) => 发行渠道::Rc,
        _ => return Err(发行错误::无效版本(文本.into())),
    };
    Ok((版本, 渠道))
}

pub fn 比较版本(左侧: &str, 右侧: &str) -> Result<Ordering, 发行错误> {
    let 左 = Version::parse(左侧).map_err(|_| 发行错误::无效版本(左侧.into()))?;
    let 右 = Version::parse(右侧).map_err(|_| 发行错误::无效版本(右侧.into()))?;
    Ok(左.cmp_precedence(&右))
}

pub fn 验证稳定版升级(之前: &str, 候选: &str) -> Result<(), 发行错误> {
    let (旧版, 旧渠道) = 解析发行版本(之前)?;
    let (新版, 新渠道) = 解析发行版本(候选)?;
    if 旧渠道 != 发行渠道::稳定版
        || 新渠道 != 发行渠道::稳定版
        || 新版.cmp_precedence(&旧版) != Ordering::Greater
    {
        return Err(发行错误::稳定版未升级);
    }
    Ok(())
}

pub fn 校验归档(版本: &str, 目录: &Path) -> Result<(), 发行错误> {
    解析发行版本(版本)?;
    let 名称 = format!("codex-twinny-bridge-{版本}.tgz");
    let 归档 = fs::read(目录.join(&名称))?;
    let 校验文件 = fs::read(目录.join("SHA256SUMS"))?;
    let 摘要 = format!("{:x}  {名称}\n", Sha256::digest(&归档));
    if 校验文件 != 摘要.as_bytes() {
        return Err(发行错误::摘要不匹配);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 发行渠道严格校验并保留历史双段_alpha() {
        for 文本 in ["1.0.0", "1.0.0-alpha.1", "1.0.0-alpha.1.2", "1.0.0-rc.4"] {
            assert!(解析发行版本(文本).is_ok(), "{文本}");
        }
        for 文本 in [
            "1.0.0-alpha.0",
            "1.0.0-alpha.01",
            "1.0.0-beta.1",
            "1.0.0+build",
            "v1.0.0",
        ] {
            assert!(解析发行版本(文本).is_err(), "{文本}");
        }
    }

    #[test]
    fn 版本优先级与稳定版升级() {
        assert_eq!(比较版本("1.0.0+one", "1.0.0+two").unwrap(), Ordering::Equal);
        assert_eq!(
            比较版本("1.0.0-alpha.2", "1.0.0-alpha.10").unwrap(),
            Ordering::Less
        );
        assert!(验证稳定版升级("1.0.0", "1.0.1").is_ok());
        assert!(验证稳定版升级("1.0.0", "1.0.0").is_err());
        assert!(验证稳定版升级("1.0.0", "2.0.0-rc.1").is_err());
    }

    #[test]
    fn 草稿归属和资产摘要必须匹配() {
        let 文件 = vec![("one".into(), b"data".to_vec())];
        let mut 发行 = GitHub发行 {
            id: 42,
            tag_name: "1.0.0-alpha.1".into(),
            draft: true,
            prerelease: true,
            body: Some("<!-- twinny-release-run:123 -->".into()),
            assets: vec![],
        };
        assert_eq!(
            校验发行(&发行, 42, "1.0.0-alpha.1", "123", &文件).unwrap(),
            vec!["one"]
        );
        assert!(校验发行(&发行, 42, "1.0.0-alpha.1", "124", &文件).is_err());
        发行.assets.push(GitHub资产 {
            name: "one".into(),
            state: "uploaded".into(),
            digest: Some(format!("sha256:{:x}", Sha256::digest(b"data"))),
        });
        assert!(
            校验发行(&发行, 42, "1.0.0-alpha.1", "123", &文件)
                .unwrap()
                .is_empty()
        );
        发行.assets.push(GitHub资产 {
            name: "one".into(),
            state: "starter".into(),
            digest: None,
        });
        assert!(校验发行(&发行, 42, "1.0.0-alpha.1", "123", &文件).is_err());
    }

    struct 模拟发行服务 {
        发行: GitHub发行,
        顺序检查: usize,
        失败于: Option<usize>,
        公开次数: usize,
        最新版: bool,
    }

    impl 发行服务 for 模拟发行服务 {
        fn 读取(&mut self) -> Result<Option<GitHub发行>, 发行错误> {
            Ok(Some(self.发行.clone()))
        }
        fn 等待新草稿(&mut self, _: u64) -> Result<GitHub发行, 发行错误> {
            unreachable!()
        }
        fn 校验顺序(&mut self, _: &str) -> Result<(), 发行错误> {
            self.顺序检查 += 1;
            if self.失败于 == Some(self.顺序检查) {
                return Err(发行错误::远端("存在更新版本".into()));
            }
            Ok(())
        }
        fn 创建草稿(&mut self, _: &str) -> Result<u64, 发行错误> {
            unreachable!()
        }
        fn 上传(&mut self, _: u64, 名称: &str, 内容: &[u8]) -> Result<(), 发行错误> {
            self.发行.assets.push(GitHub资产 {
                name: 名称.into(),
                state: "uploaded".into(),
                digest: Some(format!("sha256:{:x}", Sha256::digest(内容))),
            });
            Ok(())
        }
        fn 公开(&mut self, _: u64, 最新版: bool) -> Result<(), 发行错误> {
            self.公开次数 += 1;
            self.最新版 = 最新版;
            self.发行.draft = false;
            Ok(())
        }
    }

    fn 草稿服务() -> 模拟发行服务 {
        模拟发行服务 {
            发行: GitHub发行 {
                id: 42,
                tag_name: "1.0.0-alpha.1".into(),
                draft: true,
                prerelease: true,
                body: Some("<!-- twinny-release-run:123 -->".into()),
                assets: vec![],
            },
            顺序检查: 0,
            失败于: None,
            公开次数: 0,
            最新版: false,
        }
    }

    #[test]
    fn 多资产上传中发现新版本停止写入和公开() {
        let mut 服务 = 草稿服务();
        服务.失败于 = Some(2);
        let 文件 = vec![
            ("one".into(), b"one".to_vec()),
            ("two".into(), b"two".to_vec()),
        ];
        assert!(对齐发行(&mut 服务, "1.0.0-alpha.1", "123", &文件).is_err());
        assert_eq!(服务.发行.assets.len(), 1);
        assert_eq!(服务.公开次数, 0);
        服务.失败于 = None;
        对齐发行(&mut 服务, "1.0.0-alpha.1", "123", &文件).unwrap();
        assert_eq!(服务.发行.assets.len(), 2);
        assert_eq!(服务.公开次数, 1);
        assert!(!服务.最新版);
        对齐发行(&mut 服务, "1.0.0-alpha.1", "123", &文件).unwrap();
        assert_eq!(服务.公开次数, 1);
    }
}
