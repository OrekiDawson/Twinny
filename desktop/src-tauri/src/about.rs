use std::time::Duration;

use semver::Version;
use serde::{Deserialize, Serialize};
use tauri::{Manager, WebviewWindow};
use tauri_plugin_clipboard_manager::ClipboardExt;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct 构建信息 {
    version: String,
    commit: Option<&'static str>,
    profile: &'static str,
    os: &'static str,
    arch: &'static str,
    tauri: &'static str,
    codex: Option<String>,
}

#[tauri::command]
pub async fn about_info(window: WebviewWindow) -> Result<构建信息, &'static str> {
    crate::attachments::check_window(&window)?;
    let 引擎 = window.state::<crate::运行域>().引擎程序().ok();
    let codex = match 引擎 {
        Some(引擎) => codex版本(引擎).await,
        None => None,
    };
    Ok(构建信息 {
        version: window.app_handle().package_info().version.to_string(),
        commit: option_env!("TWINNY_EMBEDDED_COMMIT"),
        profile: env!("TWINNY_BUILD_PROFILE"),
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        tauri: tauri::VERSION,
        codex,
    })
}

async fn codex版本(引擎: std::path::PathBuf) -> Option<String> {
    let mut 命令 = tokio::process::Command::new(引擎);
    命令.arg("--version").kill_on_drop(true);
    #[cfg(windows)]
    命令.creation_flags(0x0800_0000);
    tokio::time::timeout(Duration::from_secs(2), 命令.output())
        .await
        .ok()
        .and_then(Result::ok)
        .filter(|结果| 结果.status.success())
        .and_then(|结果| String::from_utf8(结果.stdout).ok())
        .and_then(|文本| {
            文本
                .trim()
                .strip_prefix("codex-cli ")
                .and_then(|值| 值.parse::<Version>().ok())
        })
        .map(|版本| 版本.to_string())
}

#[tauri::command]
pub fn copy_build_diagnostics(window: WebviewWindow, report: String) -> Result<(), &'static str> {
    crate::attachments::check_window(&window)?;
    if report.len() > 4096 || !report.starts_with("Twinny\n") {
        return Err("invalid_diagnostics");
    }
    window
        .clipboard()
        .write_text(report)
        .map_err(|_| "clipboard_unavailable")
}

#[derive(Deserialize)]
struct 发布资产 {
    name: String,
}

#[derive(Deserialize)]
struct 发布项 {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<发布资产>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase", tag = "status")]
pub enum 更新检查 {
    #[serde(rename = "available")]
    可用 {
        version: String,
        url: String,
        prerelease: bool,
    },
    #[serde(rename = "current")]
    当前 { version: String },
    #[serde(rename = "noDesktopRelease")]
    无桌面发行,
}

fn 发布结果(
    列表: Vec<发布项>, 当前: &Version, 系统: &str, 架构: &str
) -> 更新检查 {
    let 目标资产 = |文件名: &str| {
        let 名称 = 文件名.to_ascii_lowercase();
        let 架构匹配 = match (系统, 架构) {
            ("windows" | "linux", "x86_64") => ["x64", "amd64", "x86_64"]
                .iter()
                .any(|项| 名称.contains(项)),
            ("macos", "aarch64") => ["arm64", "aarch64"].iter().any(|项| 名称.contains(项)),
            _ => false,
        };
        let 平台匹配 = match 系统 {
            "windows" => 名称.ends_with(".msix"),
            "macos" => 名称.ends_with(".dmg"),
            "linux" => [".appimage", ".deb", ".rpm"]
                .iter()
                .any(|项| 名称.ends_with(项)),
            _ => false,
        };
        平台匹配 && 架构匹配 && !名称.contains("universal")
    };
    let 候选 = 列表
        .into_iter()
        .filter(|项| !项.draft && (!项.prerelease || !当前.pre.is_empty()))
        .filter(|项| 项.assets.iter().any(|资产| 目标资产(&资产.name)))
        .filter_map(|项| {
            let 版本 = 项
                .tag_name
                .trim_start_matches('v')
                .parse::<Version>()
                .ok()?;
            Some((版本, 项))
        })
        .max_by(|(左, _), (右, _)| 左.cmp_precedence(右));
    match 候选 {
        Some((版本, 项)) if 版本.cmp_precedence(当前).is_gt() => 更新检查::可用 {
            version: 版本.to_string(),
            url: format!(
                "https://github.com/OrekiDawson/Twinny/releases/tag/{}",
                项.tag_name
            ),
            prerelease: 项.prerelease,
        },
        Some((版本, _)) => 更新检查::当前 {
            version: 版本.to_string(),
        },
        None => 更新检查::无桌面发行,
    }
}

#[tauri::command]
pub async fn check_desktop_update(window: WebviewWindow) -> Result<更新检查, &'static str> {
    crate::attachments::check_window(&window)?;
    let 当前 = window.app_handle().package_info().version.clone();
    let 设置 = crate::网络设置::network_proxy_settings(window)
        .await
        .map_err(|_| "update_check_unavailable")?;
    let 客户端 = crate::网络设置::客户端(reqwest::Client::builder(), 设置.updates())
        .map_err(|_| "update_check_unavailable")?
        .timeout(Duration::from_secs(10))
        .user_agent(format!("Twinny/{当前}"))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "update_check_unavailable")?;
    let 发布 = tokio::time::timeout(Duration::from_secs(12), async {
        let mut 全部 = Vec::new();
        for 页码 in 1..=5 {
            let 地址 = format!(
                "https://api.github.com/repos/OrekiDawson/Twinny/releases?per_page=30&page={页码}"
            );
            let mut 响应 = 客户端
                .get(地址)
                .header("Accept", "application/vnd.github+json")
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(|_| "update_check_unavailable")?;
            let 有后页 = 响应
                .headers()
                .get(reqwest::header::LINK)
                .and_then(|值| 值.to_str().ok())
                .is_some_and(|值| 值.contains("rel=\"next\""));
            let mut 正文 = Vec::new();
            while let Some(数据) = 响应.chunk().await.map_err(|_| "update_check_unavailable")? {
                if 正文.len() + 数据.len() > 2 * 1024 * 1024 {
                    return Err("update_check_unavailable");
                }
                正文.extend_from_slice(&数据);
            }
            let 页: Vec<发布项> =
                serde_json::from_slice(&正文).map_err(|_| "update_check_unavailable")?;
            全部.extend(页);
            if !有后页 {
                break;
            }
        }
        Ok(全部)
    })
    .await
    .map_err(|_| "update_check_unavailable")??;
    Ok(发布结果(
        发布,
        &当前,
        std::env::consts::OS,
        std::env::consts::ARCH,
    ))
}

#[cfg(test)]
mod 测试 {
    use super::*;

    #[test]
    fn 桥接发布和其他平台安装包不作为桌面更新() {
        let 列表 = serde_json::from_str(r#"[
            {"tag_name":"v3.0.0","draft":false,"prerelease":false,"assets":[{"name":"codex-twinny-bridge.tgz"}]},
            {"tag_name":"v2.0.0","draft":false,"prerelease":false,"assets":[{"name":"Twinny-x64.dmg"}]},
            {"tag_name":"v1.3.0","draft":false,"prerelease":false,"assets":[{"name":"Twinny-x64.msixbundle"}]},
            {"tag_name":"v1.2.0","draft":false,"prerelease":false,"assets":[{"name":"Twinny-arm64.msix"}]},
            {"tag_name":"v1.1.0","draft":false,"prerelease":false,"assets":[{"name":"Twinny-x64.msix"}]}
        ]"#).unwrap();
        assert!(
            matches!(发布结果(列表, &Version::new(1, 0, 0), "windows", "x86_64"),
            更新检查::可用 { version: 版本, .. } if 版本 == "1.1.0")
        );
    }

    #[test]
    fn 只向受支持的桌面架构提供对应更新() {
        let 发行记录 = r#"[
            {"tag_name":"v3.0.0","draft":false,"prerelease":false,"assets":[{"name":"Twinny-arm64-universal.dmg"}]},
            {"tag_name":"v2.0.0","draft":false,"prerelease":false,"assets":[{"name":"Twinny-arm64.dmg"},{"name":"Twinny-amd64.deb"}]},
            {"tag_name":"v1.1.0","draft":false,"prerelease":false,"assets":[{"name":"Twinny-x64.dmg"},{"name":"Twinny-arm64.deb"}]}
        ]"#;
        let 当前版本 = Version::new(1, 0, 0);
        for (系统, 架构) in [("macos", "aarch64"), ("linux", "x86_64")] {
            let 列表 = serde_json::from_str(发行记录).unwrap();
            assert!(
                matches!(发布结果(列表, &当前版本, 系统, 架构), 更新检查::可用 { version: 版本, .. } if 版本 == "2.0.0")
            );
        }
        for (系统, 架构) in [("macos", "x86_64"), ("linux", "aarch64")] {
            let 列表 = serde_json::from_str(发行记录).unwrap();
            assert!(matches!(
                发布结果(列表, &当前版本, 系统, 架构),
                更新检查::无桌面发行
            ));
        }
    }
}
