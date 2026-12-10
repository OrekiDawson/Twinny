use crate::codex::app_server::AppServerProcess;
use serde::Serialize;
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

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
    程序: &str,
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
            let 主机 = 路径.split('/').next().unwrap_or_default();
            !主机.is_empty()
                && 主机.contains('.')
                && 主机
                    .bytes()
                    .all(|值| 值.is_ascii_alphanumeric() || matches!(值, b'.' | b'-' | b':'))
        })
        || 地址.bytes().any(|值| {
            值.is_ascii_whitespace()
                || 值.is_ascii_control()
                || matches!(值, b'@' | b'?' | b'#' | b'\\')
        })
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
    fn 已配置列表只返还展示字段且保留协议区别() {
        let 响应 = json!({"result":{"config":{"model_providers":{
            "native":{"name":"Native","wire_api":"responses","experimental_bearer_token":"private"},
            "proxy":{"name":"Proxy","wire_api":"chat","base_url":"https://internal.example"},
            "legacy":{"name":"Legacy","env_key":"PRIVATE_KEY"},
        }}}});
        assert_eq!(
            json!(解析已配置供应商(&响应).unwrap()),
            json!([
                {"id":"legacy","name":"Legacy","protocol":"unknown"},
                {"id":"native","name":"Native","protocol":"responses"},
                {"id":"proxy","name":"Proxy","protocol":"chat"}
            ])
        );
    }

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
    }
}
