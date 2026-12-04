use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use toml_edit::{DocumentMut, Item, Table, value};

use crate::environments::{detect_codex_cli, resolve_codex_home};

const RESPONSES_WIRE_API: &str = "responses";

#[derive(Debug, Error)]
pub enum CodexConfigError {
    #[error("Codex configuration I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("Codex config.toml is invalid: {0}")]
    Toml(#[from] toml_edit::TomlError),
    #[error("Codex configuration changed outside Twinny; reload it before applying changes")]
    ExternalModification,
    #[error("provider id and name must not be empty")]
    InvalidProvider,
    #[error("provider id was not found")]
    ProviderNotFound,
    #[error("the active provider cannot be deleted; switch providers first")]
    ActiveProvider,
    #[error("Codex provider does not use the supported Responses API")]
    UnsupportedProtocol,
    #[error("Codex auth.json is not valid JSON")]
    InvalidAuth,
    #[error("Codex configuration operation lock was poisoned")]
    LockPoisoned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodexLoginStatus {
    NotConfigured,
    ChatGptAccount,
    ApiKey,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexProviderConfig {
    pub id: String,
    pub name: String,
    pub base_url: Option<String>,
    /// Name of a user-managed environment variable. Secret values never enter this type.
    pub env_key: Option<String>,
    pub requires_openai_auth: bool,
    pub wire_api: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexConfigSnapshot {
    pub codex_home: PathBuf,
    pub config_path: PathBuf,
    pub revision: u64,
    pub codex_cli: Option<PathBuf>,
    pub codex_cli_version: Option<String>,
    pub login_status: CodexLoginStatus,
    pub active_provider: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub providers: Vec<CodexProviderConfig>,
    pub mcp_servers: Vec<String>,
    pub profiles: Vec<String>,
    pub skills: Vec<String>,
    pub has_global_agents: bool,
    pub has_session_data: bool,
}

/// Manages the official Codex config format directly. Credential values remain owned by Codex.
pub struct CodexConfigManager {
    codex_home: PathBuf,
    operation_lock: Mutex<()>,
}

impl CodexConfigManager {
    pub fn new(codex_home: impl Into<PathBuf>) -> Self {
        Self {
            codex_home: codex_home.into(),
            operation_lock: Mutex::new(()),
        }
    }

    pub fn from_environment(env: &HashMap<String, String>) -> Option<Self> {
        resolve_codex_home(env).map(Self::new)
    }

    pub fn inspect(
        &self,
        path_value: Option<&std::ffi::OsStr>,
    ) -> Result<CodexConfigSnapshot, CodexConfigError> {
        let _guard = self
            .operation_lock
            .lock()
            .map_err(|_| CodexConfigError::LockPoisoned)?;
        let config_path = self.config_path();
        let source = read_optional(&config_path)?;
        let doc = parse_document(&source)?;
        let codex_cli = detect_codex_cli(path_value);
        Ok(CodexConfigSnapshot {
            codex_home: self.codex_home.clone(),
            config_path,
            revision: content_revision(&source),
            codex_cli_version: codex_cli.as_deref().and_then(read_codex_cli_version),
            codex_cli,
            login_status: inspect_login_status(&self.codex_home.join("auth.json"))?,
            active_provider: string_value(&doc, "model_provider"),
            model: string_value(&doc, "model"),
            reasoning_effort: string_value(&doc, "model_reasoning_effort"),
            providers: read_providers(&doc),
            mcp_servers: table_keys(&doc, "mcp_servers"),
            profiles: table_keys(&doc, "profiles"),
            skills: directory_names(&self.codex_home.join("skills"))?,
            has_global_agents: self.codex_home.join("AGENTS.md").is_file(),
            has_session_data: ["sessions", "archived_sessions"]
                .iter()
                .any(|name| self.codex_home.join(name).is_dir()),
        })
    }

    pub fn upsert_provider(
        &self,
        expected_revision: u64,
        provider: &CodexProviderConfig,
    ) -> Result<u64, CodexConfigError> {
        let _guard = self
            .operation_lock
            .lock()
            .map_err(|_| CodexConfigError::LockPoisoned)?;
        if provider.id.trim().is_empty() || provider.name.trim().is_empty() {
            return Err(CodexConfigError::InvalidProvider);
        }
        if provider.wire_api.trim() != RESPONSES_WIRE_API {
            return Err(CodexConfigError::UnsupportedProtocol);
        }
        if provider.base_url.as_deref().is_some_and(|url| {
            let url = url.trim();
            !(url.starts_with("https://") || url.starts_with("http://"))
        }) {
            return Err(CodexConfigError::InvalidProvider);
        }

        let (source, mut doc) = self.load_expected(expected_revision)?;
        let providers = doc
            .entry("model_providers")
            .or_insert(Item::Table(Table::new()))
            .as_table_like_mut()
            .ok_or(CodexConfigError::InvalidProvider)?;
        let provider_table = providers
            .entry(&provider.id)
            .or_insert(Item::Table(Table::new()))
            .as_table_like_mut()
            .ok_or(CodexConfigError::InvalidProvider)?;
        provider_table.insert("name", value(provider.name.trim()));
        if let Some(url) = provider.base_url.as_deref() {
            provider_table.insert("base_url", value(url.trim()));
        } else {
            provider_table.remove("base_url");
        }
        if let Some(env_key) = provider.env_key.as_deref() {
            if env_key.trim().is_empty() {
                return Err(CodexConfigError::InvalidProvider);
            }
            provider_table.insert("env_key", value(env_key.trim()));
        } else {
            provider_table.remove("env_key");
        }
        provider_table.insert("wire_api", value(RESPONSES_WIRE_API));
        provider_table.insert("requires_openai_auth", value(provider.requires_openai_auth));
        self.commit(&source, &doc.to_string())
    }

    pub fn switch_provider(
        &self,
        expected_revision: u64,
        provider_id: &str,
        model: Option<&str>,
        reasoning_effort: Option<&str>,
    ) -> Result<u64, CodexConfigError> {
        let _guard = self
            .operation_lock
            .lock()
            .map_err(|_| CodexConfigError::LockPoisoned)?;
        let (source, mut doc) = self.load_expected(expected_revision)?;
        let exists = doc
            .get("model_providers")
            .and_then(Item::as_table_like)
            .and_then(|providers| providers.get(provider_id))
            .is_some();
        if !exists {
            return Err(CodexConfigError::ProviderNotFound);
        }
        let wire_api = doc
            .get("model_providers")
            .and_then(Item::as_table_like)
            .and_then(|providers| providers.get(provider_id))
            .and_then(Item::as_table_like)
            .and_then(|provider| provider.get("wire_api"))
            .and_then(Item::as_str)
            .unwrap_or(RESPONSES_WIRE_API);
        if wire_api.trim() != RESPONSES_WIRE_API {
            return Err(CodexConfigError::UnsupportedProtocol);
        }
        doc["model_provider"] = value(provider_id);
        if let Some(model) = model.filter(|value| !value.trim().is_empty()) {
            doc["model"] = value(model.trim());
        }
        if let Some(effort) = reasoning_effort.filter(|value| !value.trim().is_empty()) {
            doc["model_reasoning_effort"] = value(effort.trim());
        }
        self.commit(&source, &doc.to_string())
    }

    pub fn switch_to_official_account(
        &self,
        expected_revision: u64,
    ) -> Result<u64, CodexConfigError> {
        let _guard = self
            .operation_lock
            .lock()
            .map_err(|_| CodexConfigError::LockPoisoned)?;
        let (source, mut doc) = self.load_expected(expected_revision)?;
        doc.remove("model_provider");
        self.commit(&source, &doc.to_string())
    }

    pub fn delete_provider(
        &self,
        expected_revision: u64,
        provider_id: &str,
    ) -> Result<u64, CodexConfigError> {
        let _guard = self
            .operation_lock
            .lock()
            .map_err(|_| CodexConfigError::LockPoisoned)?;
        let (source, mut doc) = self.load_expected(expected_revision)?;
        if string_value(&doc, "model_provider").as_deref() == Some(provider_id) {
            return Err(CodexConfigError::ActiveProvider);
        }
        let removed = doc
            .get_mut("model_providers")
            .and_then(Item::as_table_like_mut)
            .and_then(|providers| providers.remove(provider_id));
        if removed.is_none() {
            return Err(CodexConfigError::ProviderNotFound);
        }
        self.commit(&source, &doc.to_string())
    }

    fn config_path(&self) -> PathBuf {
        self.codex_home.join("config.toml")
    }

    fn load_expected(
        &self,
        expected_revision: u64,
    ) -> Result<(Vec<u8>, DocumentMut), CodexConfigError> {
        let source = read_optional(&self.config_path())?;
        if content_revision(&source) != expected_revision {
            return Err(CodexConfigError::ExternalModification);
        }
        let doc = parse_document(&source)?;
        Ok((source, doc))
    }

    fn commit(&self, expected: &[u8], updated: &str) -> Result<u64, CodexConfigError> {
        let path = self.config_path();
        let _file_lock = acquire_config_file_lock(&path)?;
        let current = read_optional(&path)?;
        if current != expected {
            return Err(CodexConfigError::ExternalModification);
        }
        parse_document(updated.as_bytes())?;
        write_config_with_backup(
            &path,
            updated.as_bytes(),
            expected,
            (!expected.is_empty()).then_some(expected),
        )?;
        Ok(content_revision(updated.as_bytes()))
    }
}

pub(crate) fn acquire_config_file_lock(path: &Path) -> Result<fs::File, std::io::Error> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let lock_path = path.with_file_name("config.toml.twinny.lock");
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let lock = options.open(lock_path)?;
    lock.lock()?;
    Ok(lock)
}

fn read_optional(path: &Path) -> Result<Vec<u8>, std::io::Error> {
    match fs::read(path) {
        Ok(bytes) => Ok(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

fn parse_document(source: &[u8]) -> Result<DocumentMut, CodexConfigError> {
    if source.is_empty() {
        return Ok(DocumentMut::new());
    }
    Ok(std::str::from_utf8(source)
        .map_err(|_| CodexConfigError::InvalidProvider)?
        .parse()?)
}

fn string_value(doc: &DocumentMut, key: &str) -> Option<String> {
    doc.get(key).and_then(Item::as_str).map(str::to_owned)
}

fn table_keys(doc: &DocumentMut, key: &str) -> Vec<String> {
    doc.get(key)
        .and_then(Item::as_table_like)
        .map(|table| table.iter().map(|(name, _)| name.to_owned()).collect())
        .unwrap_or_default()
}

fn read_providers(doc: &DocumentMut) -> Vec<CodexProviderConfig> {
    let Some(providers) = doc.get("model_providers").and_then(Item::as_table_like) else {
        return Vec::new();
    };
    providers
        .iter()
        .filter_map(|(id, item)| {
            let fields = item.as_table_like()?;
            let name = fields.get("name")?.as_str()?.to_owned();
            Some(CodexProviderConfig {
                id: id.to_owned(),
                name,
                base_url: fields
                    .get("base_url")
                    .and_then(Item::as_str)
                    .map(str::to_owned),
                env_key: fields
                    .get("env_key")
                    .and_then(Item::as_str)
                    .map(str::to_owned),
                requires_openai_auth: fields
                    .get("requires_openai_auth")
                    .and_then(Item::as_bool)
                    .unwrap_or(true),
                wire_api: fields
                    .get("wire_api")
                    .and_then(Item::as_str)
                    .unwrap_or(RESPONSES_WIRE_API)
                    .to_owned(),
            })
        })
        .collect()
}

fn directory_names(path: &Path) -> Result<Vec<String>, std::io::Error> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_dir())
        .map(|entry| Ok(entry.file_name().to_string_lossy().into_owned()))
        .collect()
}

fn inspect_login_status(auth_path: &Path) -> Result<CodexLoginStatus, CodexConfigError> {
    let bytes = match fs::read(auth_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CodexLoginStatus::NotConfigured);
        }
        Err(error) => return Err(error.into()),
    };
    let auth: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| CodexConfigError::InvalidAuth)?;
    if auth
        .pointer("/tokens/access_token")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|value| !value.trim().is_empty())
    {
        return Ok(CodexLoginStatus::ChatGptAccount);
    }
    if auth
        .get("OPENAI_API_KEY")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|value| !value.trim().is_empty())
    {
        return Ok(CodexLoginStatus::ApiKey);
    }
    Ok(CodexLoginStatus::Unknown)
}

pub(crate) fn content_revision(bytes: &[u8]) -> u64 {
    // Stable non-cryptographic revision token for stale-view detection, not a credential hash API.
    bytes.iter().fold(0xcbf29ce484222325_u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}

fn read_codex_cli_version(binary: &Path) -> Option<String> {
    let mut command = Command::new(binary);
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout)
        .ok()?
        .lines()
        .next()
        .map(str::trim)
        .filter(|version| !version.is_empty())
        .map(str::to_owned)
}

fn write_config_with_backup(
    path: &Path,
    contents: &[u8],
    expected_current: &[u8],
    backup_existing: Option<&[u8]>,
) -> Result<(), CodexConfigError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    if let Some(previous) = backup_existing {
        let backup = backup_path(path);
        let mut output = private_create_new(&backup)?;
        output.write_all(previous)?;
        output.sync_all()?;
    }

    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    set_private_permissions(temp.path())?;
    temp.write_all(contents)?;
    temp.as_file().sync_all()?;
    if read_optional(path)? != expected_current {
        return Err(CodexConfigError::ExternalModification);
    }
    temp.persist(path).map_err(|error| error.error)?;
    sync_directory(parent)?;
    Ok(())
}

fn backup_path(path: &Path) -> PathBuf {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    path.with_file_name(format!(
        "config.toml.twinny-backup-{}-{timestamp}",
        std::process::id()
    ))
}

fn private_create_new(path: &Path) -> Result<fs::File, std::io::Error> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn set_private_permissions(path: &Path) -> Result<(), std::io::Error> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn sync_directory(path: &Path) -> Result<(), std::io::Error> {
    #[cfg(unix)]
    fs::File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{CodexConfigError, CodexConfigManager, CodexLoginStatus, CodexProviderConfig};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_TEMP: AtomicUsize = AtomicUsize::new(0);

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("twinny-codex-config-{}-{id}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn provider(id: &str) -> CodexProviderConfig {
        CodexProviderConfig {
            id: id.to_owned(),
            name: format!("供应商 {id}"),
            base_url: Some("https://api.example.test/v1".to_owned()),
            env_key: Some("CODEX_TEST_API_KEY".to_owned()),
            requires_openai_auth: false,
            wire_api: "responses".to_owned(),
        }
    }

    #[test]
    fn defaults_to_empty_config_and_reports_only_authentication_kind() {
        let temp = TempDir::new();
        let manager = CodexConfigManager::new(&temp.0);
        let snapshot = manager.inspect(None).unwrap();
        assert_eq!(snapshot.login_status, CodexLoginStatus::NotConfigured);
        assert!(snapshot.providers.is_empty());

        std::fs::write(
            temp.0.join("auth.json"),
            r#"{"tokens":{"access_token":"secret-token"}}"#,
        )
        .unwrap();
        let snapshot = manager.inspect(None).unwrap();
        assert_eq!(snapshot.login_status, CodexLoginStatus::ChatGptAccount);
        assert!(
            !serde_json::to_string(&snapshot)
                .unwrap()
                .contains("secret-token")
        );
    }

    #[test]
    fn provider_changes_preserve_unknown_fields_and_mcp_entries() {
        let temp = TempDir::new();
        std::fs::write(
            temp.0.join("config.toml"),
            "# keep comment\nmodel = \"gpt-6.1-terra\"\nunknown_user_option = 17\n\n[mcp_servers.keep]\ncommand = \"server\"\nargs = [\"--safe\"]\n",
        )
        .unwrap();
        let manager = CodexConfigManager::new(&temp.0);
        let snapshot = manager.inspect(None).unwrap();
        let revision = manager
            .upsert_provider(snapshot.revision, &provider("deepseek"))
            .unwrap();
        manager
            .switch_provider(revision, "deepseek", Some("deepseek-flash"), Some("high"))
            .unwrap();

        let contents = std::fs::read_to_string(temp.0.join("config.toml")).unwrap();
        assert!(contents.contains("# keep comment"));
        assert!(contents.contains("unknown_user_option = 17"));
        assert!(contents.contains("[mcp_servers.keep]"));
        assert!(contents.contains("wire_api = \"responses\""));
        assert!(contents.contains("env_key = \"CODEX_TEST_API_KEY\""));
        assert!(!contents.contains("secret-token"));
        let backups = std::fs::read_dir(&temp.0)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .contains("twinny-backup")
            })
            .count();
        assert_eq!(backups, 2);
    }

    #[test]
    fn refuses_stale_changes_and_deleting_the_active_provider() {
        let temp = TempDir::new();
        std::fs::write(
            temp.0.join("config.toml"),
            "model_provider = \"deepseek\"\n[model_providers.deepseek]\nname = \"DeepSeek\"\nwire_api = \"responses\"\n",
        )
        .unwrap();
        let manager = CodexConfigManager::new(&temp.0);
        let snapshot = manager.inspect(None).unwrap();
        assert!(matches!(
            manager.delete_provider(snapshot.revision, "deepseek"),
            Err(CodexConfigError::ActiveProvider)
        ));

        std::fs::write(temp.0.join("config.toml"), "# externally edited\n").unwrap();
        assert!(matches!(
            manager.upsert_provider(snapshot.revision, &provider("other")),
            Err(CodexConfigError::ExternalModification)
        ));
    }

    #[test]
    fn config_file_lock_and_revision_protect_writes_from_other_manager_instances() {
        let temp = TempDir::new();
        let first = CodexConfigManager::new(&temp.0);
        let second = CodexConfigManager::new(&temp.0);
        let first_snapshot = first.inspect(None).unwrap();
        let second_snapshot = second.inspect(None).unwrap();
        assert_eq!(first_snapshot.revision, second_snapshot.revision);

        first
            .upsert_provider(first_snapshot.revision, &provider("first"))
            .unwrap();
        assert!(matches!(
            second.upsert_provider(second_snapshot.revision, &provider("second")),
            Err(CodexConfigError::ExternalModification)
        ));
        let contents = std::fs::read_to_string(temp.0.join("config.toml")).unwrap();
        assert!(contents.contains("[model_providers.first]"));
        assert!(!contents.contains("[model_providers.second]"));
    }

    #[test]
    fn refuses_chat_completions_only_providers() {
        let temp = TempDir::new();
        let manager = CodexConfigManager::new(&temp.0);
        let snapshot = manager.inspect(None).unwrap();
        let mut provider = provider("chat-only");
        provider.wire_api = "chat".to_owned();
        assert!(matches!(
            manager.upsert_provider(snapshot.revision, &provider),
            Err(CodexConfigError::UnsupportedProtocol)
        ));
    }
}
