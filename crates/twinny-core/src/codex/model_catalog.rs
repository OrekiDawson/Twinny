use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::app_server::{AppServerError, AppServerProcess};

const MAX_PAGES: usize = 8;
const PAGE_SIZE: usize = 100;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelChoice {
    pub provider: Option<String>,
    pub model: String,
    pub effort: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelOption {
    pub model: String,
    pub display_name: String,
    pub default_reasoning_effort: Option<String>,
    pub supported_reasoning_efforts: Vec<ReasoningOption>,
    #[serde(default, skip_serializing)]
    hidden: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningOption {
    pub reasoning_effort: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCatalog {
    pub provider: Option<String>,
    pub configured_model: Option<String>,
    pub configured_effort: Option<String>,
    pub catalog_unconfirmed: bool,
    pub models: Vec<ModelOption>,
}

#[derive(Debug, thiserror::Error)]
pub enum ModelCatalogError {
    #[error("model catalog is unavailable")]
    Unavailable,
    #[error("model catalog response is invalid")]
    Invalid,
    #[error("model catalog query failed")]
    Request(#[from] AppServerError),
}

impl ModelCatalog {
    pub fn supports(&self, choice: &ModelChoice) -> bool {
        if choice.provider != self.provider {
            return false;
        }
        if self.catalog_unconfirmed {
            return self.configured_model.as_deref() == Some(choice.model.as_str())
                && self.configured_effort == choice.effort;
        }
        self.models.iter().any(|option| {
            option.model == choice.model
                && choice.effort.as_ref().is_none_or(|effort| {
                    option
                        .supported_reasoning_efforts
                        .iter()
                        .any(|option| &option.reasoning_effort == effort)
                })
        })
    }
}

impl ModelChoice {
    pub fn matches(&self, model: Option<&str>, effort: Option<&str>) -> bool {
        model == Some(&self.model)
            && self
                .effort
                .as_deref()
                .is_none_or(|expected| effort == Some(expected))
    }

    pub fn apply_to_thread(&self, params: &mut Value) -> Result<(), ModelCatalogError> {
        if params.is_null() {
            *params = json!({});
        }
        let params = params.as_object_mut().ok_or(ModelCatalogError::Invalid)?;
        if let Some(effort) = &self.effort {
            let config = params.entry("config").or_insert(Value::Null);
            if config.is_null() {
                *config = json!({});
            }
            let config = config.as_object_mut().ok_or(ModelCatalogError::Invalid)?;
            config.insert("model_reasoning_effort".to_owned(), json!(effort));
        }
        params.insert("model".to_owned(), json!(self.model));
        if let Some(provider) = &self.provider {
            params.insert("modelProvider".to_owned(), json!(provider));
        }
        Ok(())
    }

    pub fn apply_to_turn(&self, params: &mut Value) {
        params["model"] = json!(self.model);
        if let Some(effort) = &self.effort {
            params["effort"] = json!(effort);
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelPage {
    data: Vec<ModelOption>,
    next_cursor: Option<String>,
}

/// A model query owns its App Server. Cancelling a timed-out RPC cannot
/// terminate or consume notifications from an existing conversation.
pub async fn read(
    program: &Path,
    directory: &Path,
    codex_home: Option<&Path>,
    bound: Option<&ModelChoice>,
) -> Result<ModelCatalog, ModelCatalogError> {
    let directory = std::path::absolute(directory).map_err(|_| ModelCatalogError::Invalid)?;
    let cwd = directory.to_str().ok_or(ModelCatalogError::Invalid)?;
    let mut process = AppServerProcess::spawn(program, &directory, codex_home).await?;
    let result = tokio::time::timeout(Duration::from_secs(12), async {
        process.initialize(1, json!({
            "clientInfo": {"name":"twinny-model-catalog","version":env!("CARGO_PKG_VERSION")},
            "capabilities": null
        })).await?;
        query(&mut process, bound, cwd).await
    })
    .await
    .unwrap_or(Err(ModelCatalogError::Unavailable));
    process
        .terminate_and_wait()
        .await
        .map_err(|_| ModelCatalogError::Unavailable)?;
    result
}

async fn query(
    process: &mut AppServerProcess,
    bound: Option<&ModelChoice>,
    cwd: &str,
) -> Result<ModelCatalog, ModelCatalogError> {
    let next_id = &mut 2_u64;
    let response = process
        .request(take_id(next_id)?, "config/read", json!({"cwd": cwd}))
        .await?;
    let config = response
        .pointer("/result/config")
        .and_then(Value::as_object)
        .ok_or(ModelCatalogError::Invalid)?;
    let 读取非空配置字符串 = |配置键| {
        config
            .get(配置键)
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned)
    };
    let configured_provider =
        读取非空配置字符串("model_provider").unwrap_or_else(|| "openai".to_owned());
    let provider = bound.map_or_else(
        || Some(configured_provider.clone()),
        |bound| bound.provider.clone(),
    );
    let 配置适用 = provider.as_deref() == Some(configured_provider.as_str());
    let configured_model = 配置适用.then(|| 读取非空配置字符串("model")).flatten();
    let configured_effort = 配置适用
        .then(|| 读取非空配置字符串("model_reasoning_effort"))
        .flatten();
    let mut catalog = ModelCatalog {
        provider,
        configured_model,
        configured_effort,
        models: Vec::new(),
        catalog_unconfirmed: false,
    };
    // Some compatible providers receive Codex's stock catalog. Require
    // the active custom provider's configured catalog before offering
    // overrides, while retaining its existing model for inherited sends.
    let stock_provider = catalog.provider.as_deref() == Some("openai");
    if catalog.provider.as_deref() != Some(configured_provider.as_str())
        || (!stock_provider
            && (读取非空配置字符串("model_catalog_json").is_none()
                || catalog.configured_model.is_none()))
    {
        catalog.catalog_unconfirmed = true;
        return Ok(catalog);
    }
    let mut cursor = None::<String>;
    let mut seen_cursors = HashSet::new();
    let mut seen_models = HashSet::new();

    for _ in 0..MAX_PAGES {
        let mut params = json!({"includeHidden": false, "limit": PAGE_SIZE, "cursor": cursor});
        if let Some(provider) = &catalog.provider {
            params["modelProvider"] = json!(provider);
        }
        let response = process
            .request(take_id(next_id)?, "model/list", params)
            .await?;
        let page: ModelPage = serde_json::from_value(response["result"].clone())
            .map_err(|_| ModelCatalogError::Invalid)?;
        if page.data.len() > PAGE_SIZE {
            return Err(ModelCatalogError::Invalid);
        }
        for mut model in page.data {
            if model.hidden
                || model.model.trim().is_empty()
                || !seen_models.insert(model.model.clone())
            {
                continue;
            }
            if model.display_name.trim().is_empty() {
                model.display_name.clone_from(&model.model);
            }
            let mut efforts = HashSet::new();
            model.supported_reasoning_efforts.retain(|option| {
                !option.reasoning_effort.trim().is_empty()
                    && efforts.insert(option.reasoning_effort.clone())
            });
            catalog.models.push(model);
        }
        let Some(next) = page.next_cursor else {
            if !stock_provider
                && !catalog
                    .models
                    .iter()
                    .any(|model| Some(model.model.as_str()) == catalog.configured_model.as_deref())
            {
                catalog.models.clear();
                catalog.catalog_unconfirmed = true;
            }
            return Ok(catalog);
        };
        if next.is_empty() || !seen_cursors.insert(next.clone()) {
            return Err(ModelCatalogError::Invalid);
        }
        cursor = Some(next);
    }
    Err(ModelCatalogError::Invalid)
}

fn take_id(next_id: &mut u64) -> Result<u64, ModelCatalogError> {
    let id = *next_id;
    *next_id = id.checked_add(1).ok_or(ModelCatalogError::Invalid)?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 无目录时仅接受同一供应商显式配置的模型和档位() {
        let 目录 = ModelCatalog {
            provider: Some("custom".into()),
            configured_model: Some("configured".into()),
            configured_effort: Some("xhigh".into()),
            catalog_unconfirmed: true,
            models: Vec::new(),
        };
        let mut 选择 = ModelChoice {
            provider: 目录.provider.clone(),
            model: "configured".into(),
            effort: Some("xhigh".into()),
        };
        assert!(目录.supports(&选择));
        选择.effort = None;
        assert!(!目录.supports(&选择));
        选择.effort.clone_from(&目录.configured_effort);
        选择.provider = Some("other".into());
        assert!(!目录.supports(&选择));
    }

    #[test]
    fn requires_the_reported_provider_and_a_supported_effort() {
        let catalog =
            ModelCatalog {
                provider: Some("test".into()),
                configured_model: None,
                configured_effort: None,
                catalog_unconfirmed: false,
                models: vec![serde_json::from_value(json!({
                "model": "alpha", "displayName": "Alpha", "defaultReasoningEffort": "medium",
                "supportedReasoningEfforts": [{"reasoningEffort": "medium"}]
            })).unwrap()],
            };
        let mut choice = ModelChoice {
            provider: Some("elsewhere".into()),
            model: "alpha".into(),
            effort: Some("medium".into()),
        };
        assert!(!catalog.supports(&choice));
        choice.provider = catalog.provider.clone();
        assert!(catalog.supports(&choice));
        let mut thread = json!({"approvalPolicy":"never"});
        choice.apply_to_thread(&mut thread).unwrap();
        assert_eq!(
            thread,
            json!({"approvalPolicy":"never", "model":"alpha", "modelProvider":"test", "config":{"model_reasoning_effort":"medium"}})
        );
        let mut turn = json!({"threadId":"test"});
        choice.apply_to_turn(&mut turn);
        assert_eq!(
            turn,
            json!({"threadId":"test","model":"alpha","effort":"medium"})
        );
        choice.effort = Some("max".into());
        assert!(!catalog.supports(&choice));
        assert!(!choice.matches(Some("alpha"), Some("medium")));
        let mut invalid = json!({"config":"invalid"});
        assert!(matches!(
            choice.apply_to_thread(&mut invalid),
            Err(ModelCatalogError::Invalid)
        ));
        assert_eq!(invalid, json!({"config":"invalid"}));
        let mut default = Value::default();
        choice.apply_to_thread(&mut default).unwrap();
        assert_eq!(default["config"]["model_reasoning_effort"], "max");
    }
}
