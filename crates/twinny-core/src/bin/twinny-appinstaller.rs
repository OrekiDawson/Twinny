use std::{
    fs::OpenOptions,
    io::{self, Read, Write},
    path::Path,
    process::ExitCode,
};

use serde::Deserialize;
use sha2::{Digest, Sha256};
use url::Url;

const 包名称: &str = "Twinny.Desktop.Candidate";

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct 安装包身份 {
    name: String,
    publisher: String,
    architecture: String,
    version: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct 现有描述 {
    sha256: String,
    uri: String,
    version: String,
    package: 安装包身份,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct 发布请求 {
    package: 安装包身份,
    signer_publisher: String,
    installer_uri: String,
    package_uri: String,
    previous: Option<现有描述>,
}

fn 解析版本(文本: &str) -> Result<[u16; 4], &'static str> {
    let mut 段 = 文本.split('.');
    let mut 结果 = [0; 4];
    for 值 in &mut 结果 {
        let 数字 = 段.next().ok_or("需要四段 Windows 版本号。")?;
        if !数字.bytes().all(|字节| 字节.is_ascii_digit()) {
            return Err("Windows 版本号只能包含十进制数字。");
        }
        *值 = 数字
            .parse()
            .map_err(|_| "Windows 版本号超出范围或缺少字段。")?;
    }
    if 段.next().is_some() {
        return Err("需要四段 Windows 版本号。");
    }
    Ok(结果)
}

fn 核验地址(值: &str, 后缀: &str) -> Result<(), &'static str> {
    let 地址 = Url::parse(值).map_err(|_| "更新地址无效。")?;
    if 地址.scheme() != "https"
        || 地址.host().is_none()
        || !地址.username().is_empty()
        || 地址.password().is_some()
        || 地址.fragment().is_some()
        || !地址.path().to_ascii_lowercase().ends_with(后缀)
    {
        return Err("更新入口及独立 MSIX 必须使用匹配的 HTTPS 地址。");
    }
    Ok(())
}

fn 转义属性(文本: &str) -> String {
    文本
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

impl 发布请求 {
    fn 生成(&self) -> Result<Option<String>, &'static str> {
        let 包 = &self.package;
        let 版本 = 解析版本(&包.version)?;
        if 包.name != 包名称
            || !包.architecture.eq_ignore_ascii_case("x64")
            || 包.publisher.trim().is_empty()
            || 包.publisher.chars().any(char::is_control)
            || 包.publisher != self.signer_publisher
        {
            return Err("MSIX 清单身份与 Twinny x64 签名安装包不匹配。");
        }
        核验地址(&self.installer_uri, ".appinstaller")?;
        核验地址(&self.package_uri, ".msix")?;
        let 更新地址 = 转义属性(&self.installer_uri);
        let 包地址 = 转义属性(&self.package_uri);
        let 发布者 = 转义属性(&包.publisher);
        let 版本文本 = &包.version;
        let 描述 = format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<AppInstaller xmlns="http://schemas.microsoft.com/appx/appinstaller/2018" Uri="{更新地址}" Version="{版本文本}">
  <MainPackage Name="{包名称}" Publisher="{发布者}" Version="{版本文本}" ProcessorArchitecture="x64" Uri="{包地址}" />
  <UpdateSettings><OnLaunch HoursBetweenUpdateChecks="12" /></UpdateSettings>
</AppInstaller>"#
        );
        if let Some(现有) = &self.previous {
            if 现有.sha256 == format!("{:x}", Sha256::digest(描述.as_bytes())) {
                return Ok(None);
            }
            if 现有.uri != self.installer_uri
                || 现有.package.name != 包.name
                || 现有.package.publisher != 包.publisher
                || !现有.package.architecture.eq_ignore_ascii_case("x64")
                || 版本 <= 解析版本(&现有.version)?
                || 版本 <= 解析版本(&现有.package.version)?
            {
                return Err("现有更新入口的身份、地址或版本与新包不兼容。");
            }
        }
        Ok(Some(描述))
    }
}

fn 执行(输出: &Path) -> Result<(), Box<dyn std::error::Error>> {
    const 输入上限: u64 = 1024 * 1024;
    let mut 内容 = Vec::new();
    io::stdin().take(输入上限 + 1).read_to_end(&mut 内容)?;
    if 内容.len() as u64 > 输入上限 {
        return Err("更新入口输入超过大小限制。".into());
    }
    let 请求: 发布请求 = serde_json::from_slice(&内容)?;
    if let Some(描述) = 请求.生成()? {
        let mut 文件 = OpenOptions::new().create_new(true).write(true).open(输出)?;
        文件.write_all(描述.as_bytes())?;
        文件.sync_all()?;
        println!("generated");
    } else {
        println!("unchanged");
    }
    Ok(())
}

fn main() -> ExitCode {
    let 参数: Vec<_> = std::env::args_os().skip(1).collect();
    if 参数.len() == 1 && 参数[0] == "--protocol-version" {
        println!("2");
        return ExitCode::SUCCESS;
    }
    let [输出] = 参数.as_slice() else {
        eprintln!("用法：twinny-appinstaller <暂存文件路径>");
        return ExitCode::FAILURE;
    };
    match 执行(Path::new(输出)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(错误) => {
            eprintln!("{错误}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn 请求() -> 发布请求 {
        let 数据 = serde_json::json!({
            "package": {"name": 包名称, "publisher": "CN=示例 & 发行", "architecture": "x64", "version": "2.0.0.0"},
            "signerPublisher": "CN=示例 & 发行",
            "installerUri": "https://example.test/twinny.appinstaller",
            "packageUri": "https://example.test/twinny.msix?a=1&b=2",
            "previous": null,
        });
        serde_json::from_value(数据).unwrap()
    }

    #[test]
    fn 独立核对根版本并允许原样重试() {
        let mut 请求 = 请求();
        let 描述 = 请求.生成().unwrap().unwrap();
        请求.previous = Some(现有描述 {
            sha256: format!("{:x}", Sha256::digest(描述.replace("2.0.0.0", "1.0.0.0"))),
            uri: 请求.installer_uri.clone(),
            version: "1.0.0.0".into(),
            package: 安装包身份 {
                version: "1.0.0.0".into(),
                ..self::请求().package
            },
        });
        assert_eq!(请求.生成().unwrap().as_deref(), Some(描述.as_str()));
        请求.previous.as_mut().unwrap().version = "3.0.0.0".into();
        assert!(请求.生成().is_err());
        let 现有 = 请求.previous.as_mut().unwrap();
        现有.version = "2.0.0.0".into();
        现有.package.version = "2.0.0.0".into();
        现有.sha256 = format!("{:x}", Sha256::digest(描述.as_bytes()));
        assert!(请求.生成().unwrap().is_none());
        请求.package_uri = "https://example.test/different.msix".into();
        assert!(请求.生成().is_err());
    }

    #[test]
    fn 核验签名身份和版本并转义属性() {
        let mut 请求 = 请求();
        let 描述 = 请求.生成().unwrap().unwrap();
        assert!(描述.contains("CN=示例 &amp; 发行"));
        assert!(描述.contains("a=1&amp;b=2"));
        请求.signer_publisher = "CN=另一证书".into();
        assert!(请求.生成().is_err());
        请求.signer_publisher = 请求.package.publisher.clone();
        请求.package.version = "2.0.65536.0".into();
        assert!(请求.生成().is_err());
        请求.package.version = "2.0.0.0".into();
        请求.package_uri = "https://user:secret@example.test/twinny.msix".into();
        assert!(请求.生成().is_err());
    }
}
