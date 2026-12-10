use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use twinny_core::codex::app_server::AppServerProcess;
use twinny_core::codex::connection::Codex连接;
use twinny_core::codex::重试配置::{
    Codex重试配置, 原生最大重试次数, 重试类别, 重试配置修改
};
use twinny_core::codex::重试默认值::重试默认值存储;
use twinny_core::provider_catalog::{self, 已配置供应商};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RetryField {
    Request,
    Stream,
}

impl From<RetryField> for 重试类别 {
    fn from(field: RetryField) -> Self {
        match field {
            RetryField::Request => Self::请求,
            RetryField::Stream => Self::流重连,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum RetryOperation {
    ReadDefaults,
    ResetDefaults,
    SetDefault {
        field: RetryField,
        count: Option<u64>,
    },
    ReadProvider {
        provider: String,
    },
    SetProvider {
        provider: String,
        field: RetryField,
        count: u64,
        version: String,
    },
    ResetProvider {
        provider: String,
        field: Option<RetryField>,
        version: String,
    },
}

fn desktop_domain() -> Result<PathBuf, &'static str> {
    let domain = match std::env::var_os("CODEX_HOME") {
        Some(path) => PathBuf::from(path),
        None => std::env::home_dir()
            .ok_or("domain_unavailable")?
            .join(".codex"),
    };
    if !domain.is_absolute() {
        return Err("domain_unavailable");
    }
    domain.canonicalize().map_err(|_| "domain_unavailable")
}

#[tauri::command]
pub async fn retry_settings(operation: RetryOperation) -> Result<Value, &'static str> {
    let domain = desktop_domain()?;
    let cwd = std::env::current_dir().map_err(|_| "working_directory_unavailable")?;
    execute_retry_settings(operation, domain, cwd).await
}

#[tauri::command]
pub async fn configured_providers() -> Result<Vec<已配置供应商>, &'static str> {
    let domain = desktop_domain()?;
    let cwd = std::env::current_dir().map_err(|_| "working_directory_unavailable")?;
    provider_catalog::读取已配置供应商(
        if cfg!(windows) { "codex.exe" } else { "codex" },
        &cwd,
        &domain,
    ).await
}

async fn execute_retry_settings(
    operation: RetryOperation,
    domain: PathBuf,
    cwd: PathBuf,
) -> Result<Value, &'static str> {
    let path = domain.to_str().ok_or("domain_unavailable")?.to_owned();
    let (provider, edit) = match operation {
        RetryOperation::ReadDefaults
        | RetryOperation::ResetDefaults
        | RetryOperation::SetDefault { .. } => {
            return tokio::task::spawn_blocking(move || {
                let storage = 重试默认值存储::打开(&domain).map_err(|_| "domain_unavailable")?;
                let defaults = match operation {
                    RetryOperation::SetDefault { field, count } => {
                        storage.设置(field.into(), count)
                    }
                    RetryOperation::ResetDefaults => storage.恢复默认(),
                    _ => storage.读取(),
                }
                .map_err(|_| "defaults_unavailable")?;
                Ok(json!({
                    "domain": path,
                    "defaults": defaults.展示(),
                    "atDefault": {"request": defaults.请求.is_none(), "stream": defaults.流重连.is_none()},
                    "limit": 原生最大重试次数
                }))
            })
            .await
            .map_err(|_| "defaults_unavailable")?;
        }
        RetryOperation::ReadProvider { provider } => (provider, None),
        RetryOperation::SetProvider {
            provider,
            field,
            count,
            version,
        } => {
            let edit = 重试配置修改::Provider次数 {
                类别: field.into(),
                次数: count,
            };
            (provider, Some((edit, version)))
        }
        RetryOperation::ResetProvider {
            provider,
            field,
            version,
        } => {
            let edit = 重试配置修改::恢复Provider默认 {
                类别: field.map(Into::into),
            };
            (provider, Some((edit, version)))
        }
    };

    let mut process = AppServerProcess::spawn(
        if cfg!(windows) { "codex.exe" } else { "codex" },
        &cwd,
        Some(&domain),
    )
    .await
    .map_err(|_| "engine_unavailable")?;
    let initialized = tokio::time::timeout(
        Duration::from_secs(10),
        process.initialize(
            1,
            json!({"clientInfo":{"name":"twinny-desktop","version":env!("CARGO_PKG_VERSION")},"capabilities":null}),
        ),
    )
    .await;
    if !matches!(initialized, Ok(Ok(_))) {
        process
            .terminate_and_wait()
            .await
            .map_err(|_| "cleanup_failed")?;
        return Err("engine_unavailable");
    }

    let (connection, mut events) = Codex连接::启动(process);
    let drain = tokio::spawn(async move { while events.recv().await.is_some() {} });
    let result = async {
        let service =
            Codex重试配置::新建(&connection, &domain, &cwd).map_err(|_| "domain_unavailable")?;
        let (config, unconfirmed) = match edit {
            Some((edit, version)) => {
                let update = service
                    .设置(&provider, edit, &version)
                    .await
                    .map_err(|_| "provider_write_unconfirmed")?;
                (update.配置, update.请求值未确认)
            }
            None => (
                service
                    .读取(&provider)
                    .await
                    .map_err(|_| "provider_unavailable")?,
                false,
            ),
        };
        if unconfirmed {
            return Err("provider_write_unconfirmed");
        }
        Ok(json!({
            "domain": path,
            "provider": config.供应商,
            "request": config.请求,
            "stream": config.流重连,
            "version": config.用户配置版本,
            "limit": 原生最大重试次数,
            "atDefault": {
                "request": config.已继承(重试类别::请求),
                "stream": config.已继承(重试类别::流重连),
            },
        }))
    }
    .await;
    let closed = tokio::time::timeout(Duration::from_secs(10), connection.关闭()).await;
    drain.abort();
    if !matches!(closed, Ok(Ok(()))) {
        return Err("cleanup_failed");
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "需要 Windows 或 WSL2 原生官方 Codex App Server"]
    async fn 桌面重试命令写回配置且不会影响另一配置域() {
        let 根 = std::env::temp_dir().join(format!(
            "twinny-desktop-retry-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let 主域 = 根.join("desktop");
        let 隔离域 = 根.join("other");
        let 配置 = r#"model_provider = "desktop_probe"
model = "retry-probe"
[model_providers.desktop_probe]
name = "Desktop probe"
base_url = "http://127.0.0.1:9/v1"
wire_api = "responses"
request_max_retries = 2
stream_max_retries = 4
"#;
        for 域 in [&主域, &隔离域] {
            std::fs::create_dir_all(域).unwrap();
            std::fs::write(域.join("config.toml"), 配置).unwrap();
        }

        let 执行 = |域: &PathBuf, 消息: Value| {
            execute_retry_settings(
                serde_json::from_value(消息).unwrap(),
                域.clone(),
                根.clone(),
            )
        };
        let 当前 = 执行(
            &主域,
            json!({"action":"readProvider","provider":"desktop_probe"}),
        )
        .await
        .unwrap();
        let 旧版本 = &当前["version"];
        assert_eq!(当前["request"], 2);
        let 写入 = 执行(
            &主域,
            json!({
                "action":"setProvider", "provider":"desktop_probe",
                "field":"request", "count":0, "version":旧版本,
            }),
        )
        .await
        .unwrap();
        assert_eq!(写入["request"], 0);
        let 拒绝 = 执行(
            &主域,
            json!({
                "action":"setProvider", "provider":"desktop_probe",
                "field":"request", "count":4, "version":旧版本,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(拒绝, "provider_write_unconfirmed");
        assert_eq!(写入["atDefault"], json!({"request":false,"stream":false}));
        let 单项 = 执行(
            &主域,
            json!({"action":"resetProvider","provider":"desktop_probe","field":"request","version":写入["version"]}),
        )
        .await
        .unwrap();
        assert!(单项["request"].is_null());
        assert_eq!(单项["stream"], 4);
        assert_eq!(单项["atDefault"], json!({"request":true,"stream":false}));
        let 整组 = 执行(
            &主域,
            json!({"action":"resetProvider","provider":"desktop_probe","version":单项["version"]}),
        )
        .await
        .unwrap();
        assert_eq!(整组["atDefault"], json!({"request":true,"stream":true}));
        let 持久化 = std::fs::read_to_string(主域.join("config.toml")).unwrap();
        assert!(!持久化.contains("max_retries"));
        assert!(持久化.contains("wire_api"));
        let 隔离 = 执行(
            &隔离域,
            json!({"action":"readProvider","provider":"desktop_probe"}),
        )
        .await
        .unwrap();
        assert_eq!(隔离["request"], 2);
        assert_eq!(隔离["stream"], 4);

        执行(
            &主域,
            json!({"action":"setDefault","field":"stream","count":0}),
        )
        .await
        .unwrap();
        let 保存 = 执行(&主域, json!({"action":"readDefaults"})).await.unwrap();
        assert_eq!(保存["defaults"]["streamMaxRetries"], 0);
        let 继承 = 执行(
            &主域,
            json!({"action":"setDefault","field":"stream","count":null}),
        )
        .await
        .unwrap();
        assert!(继承["defaults"]["streamMaxRetries"].is_null());
        assert!(!隔离域.join("twinny-retry-defaults.json").exists());
        执行(
            &主域,
            json!({"action":"setDefault","field":"request","count":0}),
        )
        .await
        .unwrap();
        let 组合 = 执行(
            &主域,
            json!({"action":"setDefault","field":"stream","count":4}),
        )
        .await
        .unwrap();
        assert_eq!(组合["atDefault"], json!({"request":false,"stream":false}));
        执行(
            &隔离域,
            json!({"action":"setDefault","field":"request","count":7}),
        )
        .await
        .unwrap();
        let 恢复 = 执行(&主域, json!({"action":"resetDefaults"}))
            .await
            .unwrap();
        assert_eq!(恢复["atDefault"], json!({"request":true,"stream":true}));
        let 保留 = 执行(&隔离域, json!({"action":"readDefaults"}))
            .await
            .unwrap();
        assert_eq!(保留["defaults"]["requestMaxRetries"], 7);

        std::fs::remove_dir_all(根).unwrap();
    }
}
