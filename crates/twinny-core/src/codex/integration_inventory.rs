use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use thiserror::Error;

use super::app_server::AppServerProcess;

#[derive(Debug, Error)]
pub enum 能力目录错误 {
    #[error("需要可访问的独立配置目录和项目目录")]
    无效范围,
    #[error("无法使用所选 Codex 运行时查询能力")]
    运行时不可用,
    #[error("所选 Codex 运行时未返回可用的 {0} 目录")]
    响应无效(&'static str),
}

/// 只读查询指定配置域。MCP 在此阶段只列配置，连接与工具发现由使用者另行发起。
pub async fn 读取能力目录(
    引擎: &Path,
    配置域: &Path,
    项目: &Path,
) -> Result<Value, 能力目录错误> {
    let 目录 = |路径: &Path| {
        路径
            .canonicalize()
            .ok()
            .filter(|路径| 路径.is_dir())
            .ok_or(能力目录错误::无效范围)
    };
    let 配置域 = 目录(配置域)?;
    let 项目 = 目录(项目)?;
    let 工作目录 = 项目.to_str().ok_or(能力目录错误::无效范围)?;
    let mut 进程 = AppServerProcess::spawn(引擎, &项目, Some(&配置域))
        .await
        .map_err(|_| 能力目录错误::运行时不可用)?;
    let 查询 = tokio::time::timeout(Duration::from_secs(15), async {
        进程.initialize(1, json!({
            "clientInfo": {"name": "twinny-integrations", "version": env!("CARGO_PKG_VERSION")},
            "capabilities": {"experimentalApi": true}
        })).await.map_err(|_| 能力目录错误::运行时不可用)?;
        let 技能 = 进程
            .request(2, "skills/list", json!({"cwds": [工作目录]}))
            .await
            .map_err(|_| 能力目录错误::响应无效("Skills"))?;
        let 配置 = 进程
            .request(
                3,
                "config/read",
                json!({"cwd": 工作目录, "includeLayers": false}),
            )
            .await
            .map_err(|_| 能力目录错误::响应无效("MCP"))?;
        投影目录(&技能, &配置)
    })
    .await;
    let 清理 = tokio::time::timeout(Duration::from_secs(5), 进程.terminate_and_wait()).await;
    if !matches!(清理, Ok(Ok(_))) {
        return Err(能力目录错误::运行时不可用);
    }
    查询.map_err(|_| 能力目录错误::运行时不可用)?
}

fn 投影目录(技能: &Value, 配置: &Value) -> Result<Value, 能力目录错误> {
    let 数据 = 技能
        .pointer("/result/data")
        .and_then(Value::as_array)
        .ok_or(能力目录错误::响应无效("Skills"))?;
    let mut 列表 = Vec::new();
    let mut 技能异常数 = 0;
    for 项目 in 数据 {
        let 项目技能 = 项目
            .get("skills")
            .and_then(Value::as_array)
            .ok_or(能力目录错误::响应无效("Skills"))?;
        技能异常数 += 项目
            .get("errors")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        for 条目 in 项目技能 {
            let 名称 = 条目
                .get("name")
                .and_then(Value::as_str)
                .ok_or(能力目录错误::响应无效("Skills"))?;
            列表.push(json!({
                "name": 名称,
                "scope": 条目.get("scope").and_then(Value::as_str),
                "enabled": 条目.get("enabled").and_then(Value::as_bool),
                "plugin": 条目.get("pluginId").and_then(Value::as_str),
                "dependencyCount": 条目.pointer("/dependencies/tools").and_then(Value::as_array).map(Vec::len)
            }));
        }
    }
    let 配置对象 = 配置
        .pointer("/result/config")
        .and_then(Value::as_object)
        .ok_or(能力目录错误::响应无效("MCP"))?;
    let mut 服务列表 = Vec::new();
    match 配置对象.get("mcp_servers") {
        None | Some(Value::Null) => {}
        Some(Value::Object(服务)) => {
            for (名称, 条目) in 服务 {
                let 条目 = 条目.as_object().ok_or(能力目录错误::响应无效("MCP"))?;
                let 传输 = match (
                    条目.get("command").and_then(Value::as_str),
                    条目.get("url").and_then(Value::as_str),
                ) {
                    (Some(_), None) => "stdio",
                    (None, Some(_)) => "http",
                    _ => "unknown",
                };
                let 部署配置 = [
                    "env",
                    "env_vars",
                    "bearer_token_env_var",
                    "http_headers",
                    "env_http_headers",
                ]
                .iter()
                .any(|键| {
                    条目.get(*键).is_some_and(|值| match 值 {
                        Value::Null => false,
                        Value::Array(值) => !值.is_empty(),
                        Value::Object(值) => !值.is_empty(),
                        _ => true,
                    })
                });
                服务列表.push(json!({
                    "name": 名称,
                    "transport": 传输,
                    "enabledInConfig": 条目.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                    "hasEnvironmentOrAuthSettings": 部署配置,
                    "connectionStatus": "unverified"
                }));
            }
        }
        _ => return Err(能力目录错误::响应无效("MCP")),
    }
    Ok(json!({"skills": 列表, "skillDiagnosticCount": 技能异常数, "mcpServers": 服务列表}))
}

#[cfg(test)]
mod 测试 {
    use super::*;

    #[test]
    fn 目录仅投影元数据() {
        let 技能 = json!({"result":{"data":[{"skills":[{
            "name":"pdf","description":"不加入整段说明","scope":"user","enabled":true,"path":"/private/skill"
        }],"errors":[]}]}});
        let 配置 = json!({"result":{"config":{"mcp_servers":{"example":{
            "url":"https://example.test/token-value","http_headers":{"Authorization":"token-value"},"enabled":false
        }}}}});
        let 目录 = 投影目录(&技能, &配置).unwrap();
        assert_eq!(目录["mcpServers"][0]["connectionStatus"], "unverified");
        assert_eq!(目录["mcpServers"][0]["enabledInConfig"], false);
        assert_eq!(目录["skills"][0]["name"], "pdf");
        assert_eq!(目录["skills"][0]["enabled"], true);
        for 受限 in ["token-value", "/private/skill", "不加入整段说明"] {
            assert!(!目录.to_string().contains(受限));
        }
    }
}
