#![forbid(unsafe_code)]

use icu_locale_core::Locale;
use std::collections::{BTreeMap, BTreeSet};

const EN_US_RESOURCE: &str = include_str!("../../../locales/en-US.json");
const ZH_CN_RESOURCE: &str = include_str!("../../../locales/zh-CN.json");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LocaleCode {
    ZhCn,
    ZhSg,
    ZhMy,
    ZhTw,
    ZhHk,
    ZhMo,
    EnUs,
    EnGb,
    EnCa,
    EnAu,
    EnNz,
    EnSg,
    EnIn,
    JaJp,
    KoKr,
}

impl LocaleCode {
    pub const fn code(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::ZhSg => "zh-SG",
            Self::ZhMy => "zh-MY",
            Self::ZhTw => "zh-TW",
            Self::ZhHk => "zh-HK",
            Self::ZhMo => "zh-MO",
            Self::EnUs => "en-US",
            Self::EnGb => "en-GB",
            Self::EnCa => "en-CA",
            Self::EnAu => "en-AU",
            Self::EnNz => "en-NZ",
            Self::EnSg => "en-SG",
            Self::EnIn => "en-IN",
            Self::JaJp => "ja-JP",
            Self::KoKr => "ko-KR",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::ZhCn => "简体中文（中国大陆）",
            Self::ZhSg => "简体中文（新加坡）",
            Self::ZhMy => "简体中文（马来西亚）",
            Self::ZhTw => "繁體中文（台灣）",
            Self::ZhHk => "繁體中文（香港）",
            Self::ZhMo => "繁體中文（澳門）",
            Self::EnUs => "English (United States)",
            Self::EnGb => "English (United Kingdom)",
            Self::EnCa => "English (Canada)",
            Self::EnAu => "English (Australia)",
            Self::EnNz => "English (New Zealand)",
            Self::EnSg => "English (Singapore)",
            Self::EnIn => "English (India)",
            Self::JaJp => "日本語（日本）",
            Self::KoKr => "한국어(대한민국)",
        }
    }

    pub const fn language_settings_title(self) -> &'static str {
        match self {
            Self::ZhCn | Self::ZhSg | Self::ZhMy => "语言 / Languages",
            Self::ZhTw | Self::ZhHk | Self::ZhMo => "語言 / Languages",
            Self::JaJp => "言語 / Languages",
            Self::KoKr => "언어 / Languages",
            Self::EnUs
            | Self::EnGb
            | Self::EnCa
            | Self::EnAu
            | Self::EnNz
            | Self::EnSg
            | Self::EnIn => "Languages",
        }
    }

    pub const fn is_fully_translated(self) -> bool {
        matches!(self, Self::ZhCn | Self::EnUs)
    }

    pub const fn resource_code(self) -> &'static str {
        match self {
            Self::ZhCn | Self::ZhSg | Self::ZhMy => "zh-CN",
            Self::EnUs
            | Self::EnGb
            | Self::EnCa
            | Self::EnAu
            | Self::EnNz
            | Self::EnSg
            | Self::EnIn => "en-US",
            Self::ZhTw | Self::ZhHk | Self::ZhMo | Self::JaJp | Self::KoKr => "en-US",
        }
    }

    pub fn resource_json(self) -> &'static str {
        match self.resource_code() {
            "zh-CN" => ZH_CN_RESOURCE,
            _ => EN_US_RESOURCE,
        }
    }
}

pub const ALL_LOCALE_OPTIONS: &[LocaleCode] = &[
    LocaleCode::ZhCn,
    LocaleCode::ZhSg,
    LocaleCode::ZhMy,
    LocaleCode::ZhTw,
    LocaleCode::ZhHk,
    LocaleCode::ZhMo,
    LocaleCode::EnUs,
    LocaleCode::EnGb,
    LocaleCode::EnCa,
    LocaleCode::EnAu,
    LocaleCode::EnNz,
    LocaleCode::EnSg,
    LocaleCode::EnIn,
    LocaleCode::JaJp,
    LocaleCode::KoKr,
];

/// Parses a platform locale and maps it to a supported two-part language-region tag.
/// Explicit Chinese script subtags take precedence over region defaults.
pub fn normalize_locale(tag: &str) -> LocaleCode {
    let Ok(locale) = Locale::try_from_str(tag) else {
        return LocaleCode::EnUs;
    };
    let language = locale.id.language.as_str();
    let region = locale.id.region.as_ref().map(|value| value.as_str());
    let script = locale.id.script.as_ref().map(|value| value.as_str());

    match language {
        "zh" => normalize_chinese(region, script),
        "en" => english_locale(region),
        "ja" if region == Some("JP") => LocaleCode::JaJp,
        "ko" if region == Some("KR") => LocaleCode::KoKr,
        _ => LocaleCode::EnUs,
    }
}

fn normalize_chinese(region: Option<&str>, script: Option<&str>) -> LocaleCode {
    match script {
        Some("Hans") => simplified_locale(region),
        Some("Hant") => traditional_locale(region),
        Some(_) => LocaleCode::EnUs,
        None => match region {
            Some("TW") => LocaleCode::ZhTw,
            Some("HK") => LocaleCode::ZhHk,
            Some("MO") => LocaleCode::ZhMo,
            Some("SG") => LocaleCode::ZhSg,
            Some("MY") => LocaleCode::ZhMy,
            Some("CN") | None => LocaleCode::ZhCn,
            Some(_) => LocaleCode::ZhCn,
        },
    }
}

fn simplified_locale(region: Option<&str>) -> LocaleCode {
    match region {
        Some("SG") => LocaleCode::ZhSg,
        Some("MY") => LocaleCode::ZhMy,
        _ => LocaleCode::ZhCn,
    }
}

fn traditional_locale(region: Option<&str>) -> LocaleCode {
    match region {
        Some("HK") => LocaleCode::ZhHk,
        Some("MO") => LocaleCode::ZhMo,
        _ => LocaleCode::ZhTw,
    }
}

fn english_locale(region: Option<&str>) -> LocaleCode {
    match region {
        Some("GB") => LocaleCode::EnGb,
        Some("CA") => LocaleCode::EnCa,
        Some("AU") => LocaleCode::EnAu,
        Some("NZ") => LocaleCode::EnNz,
        Some("SG") => LocaleCode::EnSg,
        Some("IN") => LocaleCode::EnIn,
        _ => LocaleCode::EnUs,
    }
}

/// Validates the canonical shared resource files for key and interpolation parity.
pub fn validate_resources() -> Result<(), String> {
    let english = flatten_resource(EN_US_RESOURCE)?;
    let simplified_chinese = flatten_resource(ZH_CN_RESOURCE)?;

    let english_keys: BTreeSet<_> = english.keys().collect();
    let chinese_keys: BTreeSet<_> = simplified_chinese.keys().collect();
    if english_keys != chinese_keys {
        return Err(format!(
            "translation key mismatch: en-US only {:?}; zh-CN only {:?}",
            english_keys.difference(&chinese_keys).collect::<Vec<_>>(),
            chinese_keys.difference(&english_keys).collect::<Vec<_>>()
        ));
    }

    for key in english.keys() {
        let english_placeholders = placeholders(&english[key])?;
        let chinese_placeholders = placeholders(&simplified_chinese[key])?;
        if english_placeholders != chinese_placeholders {
            return Err(format!(
                "translation placeholders mismatch for {key}: en-US {english_placeholders:?}; zh-CN {chinese_placeholders:?}"
            ));
        }
    }

    Ok(())
}

fn flatten_resource(source: &str) -> Result<BTreeMap<String, String>, String> {
    let value: serde_json::Value = serde_json::from_str(source)
        .map_err(|error| format!("invalid translation resource JSON: {error}"))?;
    let mut entries = BTreeMap::new();
    flatten_value(&value, "", &mut entries)?;
    Ok(entries)
}

fn flatten_value(
    value: &serde_json::Value,
    prefix: &str,
    entries: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    match value {
        serde_json::Value::Object(object) => {
            for (key, value) in object {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten_value(value, &path, entries)?;
            }
            Ok(())
        }
        serde_json::Value::String(message) => {
            entries.insert(prefix.to_owned(), message.clone());
            Ok(())
        }
        _ => Err(format!(
            "translation resource leaf {prefix} must be a string"
        )),
    }
}

fn placeholders(message: &str) -> Result<BTreeSet<String>, String> {
    let mut found = BTreeSet::new();
    let mut remaining = message;

    while let Some(start) = remaining.find("{{") {
        let after_open = &remaining[start + 2..];
        let Some(end) = after_open.find("}}") else {
            return Err(format!("unclosed interpolation placeholder in {message:?}"));
        };
        let name = after_open[..end].trim();
        if name.is_empty() {
            return Err(format!("empty interpolation placeholder in {message:?}"));
        }
        found.insert(name.to_owned());
        remaining = &after_open[end + 2..];
    }

    if remaining.contains("}}") {
        return Err(format!("unopened interpolation placeholder in {message:?}"));
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_supported_two_part_locales() {
        for locale in ALL_LOCALE_OPTIONS {
            assert_eq!(normalize_locale(locale.code()), *locale);
        }
    }

    #[test]
    fn normalizes_platform_tags_and_respects_explicit_chinese_script() {
        assert_eq!(normalize_locale("zh-Hans-CN"), LocaleCode::ZhCn);
        assert_eq!(normalize_locale("zh-Hans-SG"), LocaleCode::ZhSg);
        assert_eq!(normalize_locale("zh-Hant-HK"), LocaleCode::ZhHk);
        assert_eq!(normalize_locale("zh-Hant-MO"), LocaleCode::ZhMo);
        assert_eq!(normalize_locale("zh-Hans-HK"), LocaleCode::ZhCn);
        assert_eq!(normalize_locale("zh-Hant-CN"), LocaleCode::ZhTw);
        assert_eq!(normalize_locale("en-Latn-GB"), LocaleCode::EnGb);
    }

    #[test]
    fn unknown_languages_and_scripts_fall_back_to_english() {
        assert_eq!(normalize_locale("fr-FR"), LocaleCode::EnUs);
        assert_eq!(normalize_locale("zh-Latn-CN"), LocaleCode::EnUs);
        assert_eq!(normalize_locale("not a locale"), LocaleCode::EnUs);
    }

    #[test]
    fn language_names_are_self_named_and_titles_use_fixed_suffix() {
        assert_eq!(LocaleCode::ZhCn.display_name(), "简体中文（中国大陆）");
        assert_eq!(LocaleCode::ZhHk.display_name(), "繁體中文（香港）");
        assert_eq!(LocaleCode::EnGb.display_name(), "English (United Kingdom)");
        assert_eq!(LocaleCode::JaJp.display_name(), "日本語（日本）");
        assert_eq!(LocaleCode::KoKr.display_name(), "한국어(대한민국)");
        assert_eq!(
            LocaleCode::ZhCn.language_settings_title(),
            "语言 / Languages"
        );
        assert_eq!(
            LocaleCode::ZhTw.language_settings_title(),
            "語言 / Languages"
        );
        assert_eq!(
            LocaleCode::JaJp.language_settings_title(),
            "言語 / Languages"
        );
        assert_eq!(
            LocaleCode::KoKr.language_settings_title(),
            "언어 / Languages"
        );
        assert_eq!(LocaleCode::EnUs.language_settings_title(), "Languages");
    }

    #[test]
    fn unsupported_traditional_resources_fall_back_to_english_not_simplified_chinese() {
        assert_eq!(LocaleCode::ZhCn.resource_code(), "zh-CN");
        assert_eq!(LocaleCode::ZhSg.resource_code(), "zh-CN");
        assert_eq!(LocaleCode::ZhTw.resource_code(), "en-US");
        assert_eq!(LocaleCode::JaJp.resource_code(), "en-US");
    }

    #[test]
    fn shared_resources_have_matching_keys_and_placeholders() {
        validate_resources().expect("translation resources must remain in sync");
    }
}
