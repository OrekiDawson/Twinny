use std::{path::Path, time::Duration};

use crate::codex::app_server::AppServerProcess;

use serde::Serialize;
use serde_json::{Value, json};

/// 共享目录供各入口消费。能力证据只说明当前核验层次。
pub const 内置供应商目录: &str = include_str!("../../../configs/providers/catalog.json");

#[derive(Serialize)]
pub struct 已配置供应商 {
    pub id: String,
    pub name: String,
    pub protocol: &'static str,
}

/// 读取官方生效配置。仅返还展示字段，连接地址、请求头及凭据留在运行时。
pub async fn 读取已配置供应商(
    程序: impl AsRef<Path>,
    工作目录: &Path,
    配置域: &Path,
) -> Result<Vec<已配置供应商>, &'static str> {
    let cwd = 工作目录.to_str().ok_or("working_directory_unavailable")?;
    let mut 进程 = AppServerProcess::spawn(程序, 工作目录, Some(配置域))
        .await
        .map_err(|_| "engine_unavailable")?;
    let 结果 = tokio::time::timeout(Duration::from_secs(10), async {
        进程.initialize(1, json!({
            "clientInfo":{"name":"twinny-provider-settings","version":env!("CARGO_PKG_VERSION")},
            "capabilities":null
        })).await.map_err(|_| "engine_unavailable")?;
        let 响应 = 进程
            .request(2, "config/read", json!({"cwd":cwd}))
            .await
            .map_err(|_| "configured_providers_unavailable")?;
        解析已配置供应商(&响应)
    })
    .await
    .unwrap_or(Err("configured_providers_unavailable"));
    进程
        .terminate_and_wait()
        .await
        .map_err(|_| "cleanup_failed")?;
    结果
}

fn 解析已配置供应商(响应: &Value) -> Result<Vec<已配置供应商>, &'static str> {
    let 配置 = 响应
        .pointer("/result/config")
        .and_then(Value::as_object)
        .ok_or("configured_providers_unavailable")?;
    let 目录 = 配置.get("model_providers").and_then(Value::as_object);
    Ok(目录
        .into_iter()
        .flatten()
        .filter_map(|(id, 条目)| {
            let name = 条目["name"].as_str()?.trim();
            if name.is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
                return None;
            }
            let protocol = match 条目["wire_api"].as_str() {
                Some("responses") => "responses",
                Some("chat") => "chat",
                _ => "unknown",
            };
            Some(已配置供应商 {
                id: id.clone(),
                name: name.into(),
                protocol,
            })
        })
        .collect())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Provider配置预览 {
    pub name: String,
    pub profile: String,
}

/// 预览独立 Codex profile，调用方不得自动启用或写回用户配置。
pub fn 生成供应商预览(
    供应商: &str,
    地址: &str,
    模型: Option<&str>,
    推理强度: Option<&str>,
) -> Result<Provider配置预览, &'static str> {
    let 目录: Value = serde_json::from_str(内置供应商目录).map_err(|_| "catalog_unavailable")?;
    let 条目 = 目录["providers"]
        .as_array()
        .and_then(|条目| 条目.iter().find(|条目| 条目["id"].as_str() == Some(供应商)))
        .ok_or("provider_unavailable")?;
    let 名称 = 条目["name"].as_str().ok_or("catalog_unavailable")?;
    let 默认地址 = 条目["codexBaseUrl"].as_str().ok_or("catalog_unavailable")?;
    let 密钥变量 = 条目["keyEnvironmentVariable"]
        .as_str()
        .ok_or("catalog_unavailable")?;
    let 地址 = if 地址.is_empty() {
        默认地址
    } else {
        地址
    };
    if 地址.len() > 2048
        || !地址.strip_prefix("https://").is_some_and(|路径| {
            let 权威部分 = 路径.split('/').next().unwrap_or_default();
            let (主机, 端口有效) = match 权威部分.split_once(':') {
                Some((主机, 端口)) => (
                    主机,
                    端口.bytes().all(|值| 值.is_ascii_digit())
                        && 端口.parse::<u16>().is_ok_and(|值| 值 != 0),
                ),
                None => (权威部分, true),
            };
            let 有域名分隔符 = 主机.contains('.');
            let 主机 = 主机.strip_suffix('.').unwrap_or(主机);
            let 尾标签 = 主机.rsplit('.').next().unwrap_or_default();
            // HTTPS 客户端可能把数字尾标签解释为 IPv4。只接受标准点分十进制地址。
            let 数字主机 = 尾标签.bytes().all(|值| 值.is_ascii_digit())
                || 尾标签
                    .get(..2)
                    .is_some_and(|前缀| 前缀.eq_ignore_ascii_case("0x"))
                    && 尾标签[2..].bytes().all(|值| 值.is_ascii_hexdigit());
            端口有效
                && 有域名分隔符
                && 主机.len() <= 253
                && (!数字主机 || 主机.parse::<std::net::Ipv4Addr>().is_ok())
                && 主机.split('.').all(|标签| {
                    !标签.is_empty()
                        && 标签.len() <= 63
                        && !标签.starts_with('-')
                        && !标签.ends_with('-')
                        && 标签
                            .bytes()
                            .all(|值| 值.is_ascii_alphanumeric() || 值 == b'-')
                })
        })
        || 地址.bytes().any(|值| {
            值.is_ascii_whitespace()
                || 值.is_ascii_control()
                || matches!(值, b'@' | b'?' | b'#' | b'\\')
        })
        // 标准 URL 解析还会校验 ASCII 形式的国际化域名标签。
        || url::Url::parse(地址).is_err()
    {
        return Err("invalid_base_url");
    }
    if 模型.is_some_and(|名| 名.is_empty() || 名.len() > 256 || 名.chars().any(char::is_control))
    {
        return Err("invalid_model");
    }
    if 推理强度.is_some_and(|值| !matches!(值, "minimal" | "low" | "medium" | "high" | "xhigh"))
    {
        return Err("invalid_reasoning_effort");
    }

    let mut 内容 = format!("model_provider = {}\n", json!(供应商));
    if let Some(模型) = 模型 {
        内容.push_str(&format!("model = {}\n", json!(模型)));
    }
    if let Some(推理强度) = 推理强度 {
        内容.push_str(&format!("model_reasoning_effort = {}\n", json!(推理强度)));
    }
    内容.push_str(&format!(
        "\n[model_providers.{供应商}]\nname = {}\nbase_url = {}\nenv_key = {}\nwire_api = \"responses\"\nrequires_openai_auth = false\n",
        json!(名称), json!(地址), json!(密钥变量),
    ));
    Ok(Provider配置预览 {
        name: 名称.into(),
        profile: 内容,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 默认使用公开端点且不会指定模型或凭据() {
        let 候选 = 生成供应商预览("kimiarena", "", None, None).unwrap();
        assert_eq!(候选.name, "kimi的赛车小铺");
        assert!(
            候选
                .profile
                .contains("base_url = \"https://kimiarena.com/v1\"")
        );
        assert!(候选.profile.contains("wire_api = \"responses\""));
        assert!(!候选.profile.contains("model = "));
        assert!(!候选.profile.contains("experimental_bearer_token"));
        let 配置 = 生成供应商预览(
            "kimiarena",
            "https://gateway.example/v2",
            Some("chosen-model"),
            Some("high"),
        )
        .unwrap();
        assert!(配置.profile.contains("model = \"chosen-model\""));
        assert!(
            配置
                .profile
                .contains("base_url = \"https://gateway.example/v2\"")
        );
        assert!(生成供应商预览("kimiarena", "https://secret@example.org/v1", None, None).is_err());
        assert!(生成供应商预览("kimiarena", "https://192.168.1.25:8443/v1", None, None).is_ok());
        for 地址 in [
            "https://gateway/v2",
            "https://gateway../v2",
            "https://127./v2",
            "https://gateway.example:abc/v2",
            "https://gateway.example:65536/v2",
            "https://gateway.example:0/v2",
            "https://gateway.example:/v2",
            "https://gateway..example/v2",
            "https://gateway.example../v2",
            "https://192.168.1.256/v2",
            "https://192.168.1.001/v2",
            "https://192.168.1/v2",
            "https://example.127/v2",
            "https://192.168.1.0xFF/v2",
            "https://xn--a./v2",
        ] {
            assert!(
                生成供应商预览("kimiarena", 地址, None, None).is_err(),
                "{地址}"
            );
        }
        assert!(生成供应商预览("kimiarena", "https://gateway./v2", None, None).is_ok());
        assert!(
            生成供应商预览("kimiarena", "https://xn--bcher-kva.example/v2", None, None).is_ok()
        );
        assert!(生成供应商预览("kimiarena", "https://gateway.example:8443/v2", None, None).is_ok());
    }

    #[test]
    fn 供应商地址遵守域名和标签的字节上限() {
        let 标签 = "a".repeat(63);
        let 前缀 = [标签.as_str(); 3].join(".");
        for (主机, 合法) in [
            (format!("{标签}.example"), true),
            (format!("{标签}a.example"), false),
            (format!("{前缀}.{}.", "b".repeat(61)), true),
            (format!("{前缀}.{}.", "b".repeat(62)), false),
        ] {
            assert_eq!(
                生成供应商预览("kimiarena", &format!("https://{主机}/v2"), None, None).is_ok(),
                合法
            );
        }
    }
}
