use std::collections::HashSet;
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
        choice.provider == self.provider
            && self.models.iter().any(|option| {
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

    pub fn apply_to_thread(&self, params: &mut Value) {
        params["model"] = json!(self.model);
        if let Some(provider) = &self.provider {
            params["modelProvider"] = json!(provider);
        }
        if let Some(effort) = &self.effort {
            params["config"]["model_reasoning_effort"] = json!(effort);
        }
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

/// Queries the same configured App Server that will create the thread. A bound
/// provider is supplied for an existing thread so the query cannot list models
/// under a different provider's current default.
pub async fn read(
    process: &mut AppServerProcess,
    next_id: &mut u64,
    bound: Option<&ModelChoice>,
    cwd: &str,
) -> Result<ModelCatalog, ModelCatalogError> {
    tokio::time::timeout(Duration::from_secs(12), async {
        let response = process
            .request(take_id(next_id)?, "config/read", json!({"cwd": cwd}))
            .await?;
        let config = response
            .pointer("/result/config")
            .and_then(Value::as_object)
            .ok_or(ModelCatalogError::Invalid)?;
        let read_string = |key| {
            config
                .get(key)
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned)
        };
        let configured_provider =
            read_string("model_provider").unwrap_or_else(|| "openai".to_owned());
        let (provider, configured_model, configured_effort) = if let Some(bound) = bound {
            (
                bound.provider.clone(),
                Some(bound.model.clone()),
                bound.effort.clone(),
            )
        } else {
            (
                Some(configured_provider.clone()),
                read_string("model"),
                read_string("model_reasoning_effort"),
            )
        };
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
        if !stock_provider
            && (catalog.provider.as_deref() != Some(configured_provider.as_str())
                || read_string("model_catalog_json").is_none()
                || catalog.configured_model.is_none())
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
                    && !catalog.models.iter().any(|model| {
                        Some(model.model.as_str()) == catalog.configured_model.as_deref()
                    })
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
    })
    .await
    .map_err(|_| ModelCatalogError::Unavailable)?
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
        choice.apply_to_thread(&mut thread);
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
    }
}
