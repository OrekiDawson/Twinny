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
    let path = domain.to_str().ok_or("domain_unavailable")?.to_owned();
    let (provider, edit) = match operation {
        RetryOperation::ReadDefaults | RetryOperation::SetDefault { .. } => {
            return tokio::task::spawn_blocking(move || {
                let storage = 重试默认值存储::打开(&domain).map_err(|_| "domain_unavailable")?;
                let defaults = match operation {
                    RetryOperation::SetDefault { field, count } => {
                        storage.设置(field.into(), count)
                    }
                    _ => storage.读取(),
                }
                .map_err(|_| "defaults_unavailable")?;
                Ok(json!({"domain": path, "defaults": defaults.展示(), "limit": 原生最大重试次数}))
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
    };

    let cwd = std::env::current_dir().map_err(|_| "working_directory_unavailable")?;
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
