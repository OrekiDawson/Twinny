use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtocolCompatibility {
    Supported,
    Unverified,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderOrigin {
    OpenAiOfficial,
    OpenHub,
    UserDefined,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPreset {
    pub id: String,
    pub name: String,
    pub icon_id: Option<String>,
    pub website_url: Option<String>,
    pub base_url: Option<String>,
    pub origin: ProviderOrigin,
    pub chat_completions: ProtocolCompatibility,
    pub responses: ProtocolCompatibility,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodexAuthenticationMethod {
    #[default]
    ChatGptAccount,
    OpenAiApiKey,
    OpenAiCompatible,
}

/// Returns the non-third-party entries that must remain available independently of OpenHub.
/// Third-party entries are added only from a committed OpenHub source registry snapshot.
pub fn built_in_provider_presets() -> Vec<ProviderPreset> {
    vec![
        ProviderPreset {
            id: "openai".to_owned(),
            name: "OpenAI".to_owned(),
            icon_id: None,
            website_url: Some("https://openai.com/".to_owned()),
            base_url: Some("https://api.openai.com/v1".to_owned()),
            origin: ProviderOrigin::OpenAiOfficial,
            chat_completions: ProtocolCompatibility::Unsupported,
            responses: ProtocolCompatibility::Supported,
        },
        ProviderPreset {
            id: "custom".to_owned(),
            name: "Custom OpenAI Compatible".to_owned(),
            icon_id: None,
            website_url: None,
            base_url: None,
            origin: ProviderOrigin::UserDefined,
            chat_completions: ProtocolCompatibility::Unsupported,
            responses: ProtocolCompatibility::Unverified,
        },
    ]
}

/// OpenHub has not yet committed an AI provider registry in its current main source.
/// Keep this empty until an exact source snapshot can be imported and reviewed.
pub fn openhub_provider_presets() -> &'static [ProviderPreset] {
    &[]
}

#[cfg(test)]
mod tests {
    use super::{
        CodexAuthenticationMethod, ProtocolCompatibility, ProviderOrigin, built_in_provider_presets,
    };

    #[test]
    fn chatgpt_login_is_the_default_authentication_method() {
        assert_eq!(
            CodexAuthenticationMethod::default(),
            CodexAuthenticationMethod::ChatGptAccount
        );
    }

    #[test]
    fn preserves_official_and_custom_entries_without_fabricating_third_party_presets() {
        let presets = built_in_provider_presets();
        assert_eq!(presets.len(), 2);
        assert_eq!(presets[0].origin, ProviderOrigin::OpenAiOfficial);
        assert_eq!(presets[0].responses, ProtocolCompatibility::Supported);
        assert_eq!(
            presets[0].chat_completions,
            ProtocolCompatibility::Unsupported
        );
        assert_eq!(presets[1].origin, ProviderOrigin::UserDefined);
        assert_eq!(presets[1].responses, ProtocolCompatibility::Unverified);
    }
}
