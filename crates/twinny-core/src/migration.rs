use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use toml::{Table, Value};

#[derive(Debug, Error)]
pub enum MigrationError {
    #[error("migration I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("Codex config TOML is invalid: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("merged Codex config could not be serialized: {0}")]
    TomlSerialize(#[from] toml::ser::Error),
    #[error("cannot determine a safe migration target for {0}")]
    UnsafePath(PathBuf),
    #[error("a conflict choice is required for {0}")]
    ConflictChoiceRequired(String),
    #[error("unsupported migration conflict: {0}")]
    Conflict(String),
    #[error("migration source and target must be different")]
    SameEnvironment,
    #[error("migration source changed after inspection; inspect it again before applying")]
    StalePlan,
    #[error(
        "migration failed: {cause}; rollback also failed: {rollback_errors:?}; backups remain at {backup_directory}"
    )]
    RollbackFailed {
        cause: String,
        rollback_errors: Vec<String>,
        backup_directory: PathBuf,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictResolution {
    Skip,
    Replace,
    KeepBoth,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MigrationItemKind {
    Skill,
    GlobalInstructions,
    McpServer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationItem {
    pub key: String,
    pub kind: MigrationItemKind,
    pub source: PathBuf,
    pub destination: PathBuf,
    pub conflict: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationPlan {
    pub items: Vec<MigrationItem>,
    source_config_fingerprint: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct MigrationChoices {
    /// Keys are plan item keys. MCP entries use `mcp:<server-id>`.
    pub conflicts: HashMap<String, ConflictResolution>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationReport {
    pub copied: Vec<String>,
    pub skipped: Vec<String>,
    pub warnings: Vec<String>,
}

impl MigrationPlan {
    /// Builds a read-only summary. No source contents or credentials are modified.
    pub fn inspect(
        user_home: &Path,
        source_codex_home: &Path,
        target_codex_home: &Path,
    ) -> Result<Self, MigrationError> {
        if same_path(source_codex_home, target_codex_home) {
            return Err(MigrationError::SameEnvironment);
        }
        let mut items = Vec::new();
        // Codex currently discovers both CODEX_HOME/skills (legacy/profile scope) and
        // the shared user-level ~/.agents/skills root. Copy both roots into the new
        // CODEX_HOME/skills so the destination environment remains independently portable.
        let target_skills = target_codex_home.join("skills");
        let skill_roots = [
            source_codex_home.join("skills"),
            user_home.join(".agents").join("skills"),
        ];
        let mut planned_skill_names = std::collections::HashSet::new();
        for (root_index, source_skills) in skill_roots.iter().enumerate() {
            if !source_skills.is_dir() {
                continue;
            }
            for entry in fs::read_dir(source_skills)? {
                let entry = entry?;
                let source = entry.path();
                let name = entry.file_name();
                if name == ".system" {
                    continue;
                }
                let destination = target_skills.join(&name);
                let skill_name = name.to_string_lossy().to_string();
                let key = format!("skill:{root_index}:{skill_name}");
                let mut warnings = Vec::new();
                scan_compatibility(&source, &mut warnings)?;
                let duplicate_in_plan = !planned_skill_names.insert(skill_name);
                items.push(MigrationItem {
                    key,
                    kind: MigrationItemKind::Skill,
                    source,
                    conflict: destination.exists() || duplicate_in_plan,
                    destination,
                    warnings,
                });
            }
        }
        let instructions = source_codex_home.join("AGENTS.md");
        if instructions.is_file() {
            let destination = target_codex_home.join("AGENTS.md");
            let mut warnings = Vec::new();
            scan_text_file(&instructions, &mut warnings)?;
            items.push(MigrationItem {
                key: "global-agents".to_owned(),
                kind: MigrationItemKind::GlobalInstructions,
                source: instructions,
                conflict: destination.exists(),
                destination,
                warnings,
            });
        }
        let source_config = source_codex_home.join("config.toml");
        let target_config = target_codex_home.join("config.toml");
        let mut source_config_fingerprint = None;
        if source_config.is_file() {
            let source_text = fs::read_to_string(&source_config)?;
            let source: Value = toml::from_str(&source_text)?;
            let source_servers = source.get("mcp_servers").and_then(Value::as_table);
            if let Some(servers) = source_servers {
                if !servers.is_empty() {
                    source_config_fingerprint = Some(crate::codex_config::content_revision(
                        source_text.as_bytes(),
                    ));
                }
                let target_servers = if target_config.is_file() {
                    let target_text = fs::read_to_string(&target_config)?;
                    let target: Value = toml::from_str(&target_text)?;
                    target
                        .get("mcp_servers")
                        .and_then(Value::as_table)
                        .cloned()
                        .unwrap_or_default()
                } else {
                    Table::new()
                };
                for (name, server) in servers {
                    let mut warnings = Vec::new();
                    if server_contains_url_credentials(server) {
                        warnings.push(
                            "MCP URL 中包含疑似凭据；为避免迁移凭据，该服务器不会自动导入。请在目标环境重新配置。"
                                .to_owned(),
                        );
                    } else if server_contains_secret(server) {
                        warnings.push(
                            "MCP 中包含疑似凭据字段；导入时会剔除，需在目标环境重新配置。"
                                .to_owned(),
                        );
                    }
                    scan_value_compatibility(server, &mut warnings);
                    items.push(MigrationItem {
                        key: format!("mcp:{name}"),
                        kind: MigrationItemKind::McpServer,
                        source: source_config.clone(),
                        destination: target_config.clone(),
                        conflict: target_servers.contains_key(name),
                        warnings,
                    });
                }
            }
        }
        Ok(Self {
            items,
            source_config_fingerprint,
        })
    }

    pub fn warning_count(&self) -> usize {
        self.items.iter().map(|item| item.warnings.len()).sum()
    }
}

/// Imports MCP entries into target `config.toml`, preserving unrelated target settings.
/// Secret-bearing keys and literal environment values are removed before serialization.
pub fn merge_mcp_config(
    source_toml: &str,
    target_toml: &str,
    choices: &HashMap<String, ConflictResolution>,
) -> Result<(String, Vec<String>, Vec<String>), MigrationError> {
    let source: Value = toml::from_str(source_toml)?;
    let mut target: Value = if target_toml.trim().is_empty() {
        Value::Table(Table::new())
    } else {
        toml::from_str(target_toml)?
    };
    let source_servers = source
        .get("mcp_servers")
        .and_then(Value::as_table)
        .cloned()
        .unwrap_or_default();
    let target_root = target
        .as_table_mut()
        .ok_or_else(|| MigrationError::Conflict("根配置必须是 TOML 表".to_owned()))?;
    let target_servers = target_root
        .entry("mcp_servers")
        .or_insert_with(|| Value::Table(Table::new()));
    let target_servers = target_servers
        .as_table_mut()
        .ok_or_else(|| MigrationError::Conflict("目标 mcp_servers 必须是 TOML 表".to_owned()))?;
    let mut imported = Vec::new();
    let mut skipped = Vec::new();
    for (mut name, mut server) in source_servers {
        let original_name = name.clone();
        let key = format!("mcp:{name}");
        if choices.get(&key) == Some(&ConflictResolution::Skip) {
            skipped.push(key);
            continue;
        }
        if server_contains_url_credentials(&server) {
            skipped.push(key);
            continue;
        }
        if target_servers.contains_key(&name) {
            match choices
                .get(&key)
                .copied()
                .ok_or_else(|| MigrationError::ConflictChoiceRequired(key.clone()))?
            {
                ConflictResolution::Skip => {
                    skipped.push(key);
                    continue;
                }
                ConflictResolution::Replace => {}
                ConflictResolution::KeepBoth => {
                    name = unique_table_key(&name, target_servers);
                }
            }
        }
        scrub_secrets(&mut server);
        target_servers.insert(name.clone(), server);
        imported.push(format!("mcp:{original_name}->{name}"));
    }
    Ok((toml::to_string_pretty(&target)?, imported, skipped))
}

/// Applies the approved copy plan. Replaced targets are backed up and restored on failure.
pub fn apply_migration(
    plan: &MigrationPlan,
    choices: &MigrationChoices,
) -> Result<MigrationReport, MigrationError> {
    let config_item = plan
        .items
        .iter()
        .find(|item| item.kind == MigrationItemKind::McpServer);
    let _config_lock = config_item
        .map(|item| crate::codex_config::acquire_config_file_lock(&item.destination))
        .transpose()?;
    let source_config_text = if let Some(source) = config_item {
        let current = fs::read_to_string(&source.source)?;
        if plan.source_config_fingerprint.is_some_and(|expected| {
            crate::codex_config::content_revision(current.as_bytes()) != expected
        }) {
            return Err(MigrationError::StalePlan);
        }
        Some(current)
    } else {
        None
    };
    let mut report = MigrationReport::default();
    let mut operations = Vec::new();
    let mut reserved_keep_both = std::collections::HashSet::new();
    for item in &plan.items {
        report.warnings.extend(
            item.warnings
                .iter()
                .map(|warning| format!("{}: {warning}", item.key)),
        );
        if item.conflict && !choices.conflicts.contains_key(&item.key) {
            return Err(MigrationError::ConflictChoiceRequired(item.key.clone()));
        }
        let resolution = choices
            .conflicts
            .get(&item.key)
            .copied()
            .unwrap_or(ConflictResolution::Replace);
        if resolution == ConflictResolution::Skip {
            report.skipped.push(item.key.clone());
        } else if item.kind != MigrationItemKind::McpServer {
            let destination = if resolution == ConflictResolution::KeepBoth && item.conflict {
                unique_path_reserved(&item.destination, &mut reserved_keep_both)
            } else {
                item.destination.clone()
            };
            operations.push(WriteOperation::Copy {
                source: item.source.clone(),
                destination,
                key: item.key.clone(),
            });
        }
    }
    let config_items: Vec<_> = plan
        .items
        .iter()
        .filter(|item| item.kind == MigrationItemKind::McpServer)
        .collect();
    if let Some(first) = config_items.first() {
        let source = source_config_text
            .as_deref()
            .ok_or(MigrationError::StalePlan)?;
        let destination = &first.destination;
        let target = if destination.exists() {
            fs::read_to_string(destination)?
        } else {
            String::new()
        };
        let approved_names: std::collections::HashSet<&str> = config_items
            .iter()
            .filter_map(|item| item.key.strip_prefix("mcp:"))
            .collect();
        let approved_source = filter_mcp_config(source, &approved_names)?;
        let (merged, imported, skipped) =
            merge_mcp_config(&approved_source, &target, &choices.conflicts)?;
        report.skipped.extend(skipped);
        if !imported.is_empty() {
            operations.push(WriteOperation::Bytes {
                destination: destination.clone(),
                bytes: merged.into_bytes(),
                key: "mcp-config".to_owned(),
            });
        }
    }
    run_transaction(operations, &mut report)?;
    Ok(report)
}

enum WriteOperation {
    Copy {
        source: PathBuf,
        destination: PathBuf,
        key: String,
    },
    Bytes {
        destination: PathBuf,
        bytes: Vec<u8>,
        key: String,
    },
}

fn run_transaction(
    operations: Vec<WriteOperation>,
    report: &mut MigrationReport,
) -> Result<(), MigrationError> {
    let staging_parent = operations
        .iter()
        .find_map(|operation| match operation {
            WriteOperation::Copy { destination, .. }
            | WriteOperation::Bytes { destination, .. } => {
                destination.parent().map(Path::to_path_buf)
            }
        })
        .unwrap_or_else(std::env::temp_dir);
    fs::create_dir_all(&staging_parent)?;
    let staging = staging_parent.join(staging_name());
    fs::create_dir(&staging)?;
    let mut backups: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut created: Vec<PathBuf> = Vec::new();
    let outcome = (|| -> Result<(), MigrationError> {
        for (index, operation) in operations.into_iter().enumerate() {
            let (destination, key) = match &operation {
                WriteOperation::Copy {
                    destination, key, ..
                }
                | WriteOperation::Bytes {
                    destination, key, ..
                } => (destination.clone(), key.clone()),
            };
            if destination.exists() {
                let backup = staging.join(format!("backup-{index}"));
                copy_path(&destination, &backup)?;
                backups.push((destination.clone(), backup));
                remove_path(&destination)?;
            }
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent)?;
            }
            // Register before copying so a partially-created directory is removed on failure.
            created.push(destination.clone());
            match operation {
                WriteOperation::Copy { source, .. } => copy_path(&source, &destination)?,
                WriteOperation::Bytes { bytes, .. } => atomic_write(&destination, &bytes)?,
            }
            report.copied.push(key);
        }
        Ok(())
    })();
    if let Err(error) = outcome {
        let mut rollback_errors = Vec::new();
        for destination in created.iter().rev() {
            if let Err(rollback_error) = remove_path(destination) {
                rollback_errors.push(format!(
                    "remove {}: {rollback_error}",
                    destination.display()
                ));
            }
        }
        for (destination, backup) in backups.iter().rev() {
            if let Err(rollback_error) = remove_path(destination) {
                rollback_errors.push(format!(
                    "remove {}: {rollback_error}",
                    destination.display()
                ));
                continue;
            }
            if let Err(rollback_error) = copy_path(backup, destination) {
                rollback_errors.push(format!(
                    "restore {} from {}: {rollback_error}",
                    destination.display(),
                    backup.display()
                ));
            }
        }
        if rollback_errors.is_empty() {
            let _ = fs::remove_dir_all(&staging);
        } else {
            return Err(MigrationError::RollbackFailed {
                cause: error.to_string(),
                rollback_errors,
                backup_directory: staging,
            });
        }
        return Err(error);
    }
    fs::remove_dir_all(staging)?;
    Ok(())
}

fn atomic_write(destination: &Path, bytes: &[u8]) -> Result<(), MigrationError> {
    let parent = destination
        .parent()
        .ok_or_else(|| MigrationError::UnsafePath(destination.to_path_buf()))?;
    fs::create_dir_all(parent)?;
    let permissions = fs::metadata(destination)
        .ok()
        .map(|metadata| metadata.permissions());
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    if let Some(permissions) = permissions {
        temporary.as_file().set_permissions(permissions)?;
    }
    temporary
        .persist(destination)
        .map_err(|error| MigrationError::Io(error.error))?;
    Ok(())
}

fn filter_mcp_config(
    source_toml: &str,
    approved_names: &std::collections::HashSet<&str>,
) -> Result<String, MigrationError> {
    let mut source: Value = toml::from_str(source_toml)?;
    let root = source
        .as_table_mut()
        .ok_or_else(|| MigrationError::Conflict("根配置必须是 TOML 表".to_owned()))?;
    let servers = root
        .entry("mcp_servers")
        .or_insert_with(|| Value::Table(Table::new()));
    let servers = servers
        .as_table_mut()
        .ok_or_else(|| MigrationError::Conflict("源 mcp_servers 必须是 TOML 表".to_owned()))?;
    servers.retain(|name, _| approved_names.contains(name));
    Ok(toml::to_string_pretty(&source)?)
}

fn copy_path(source: &Path, destination: &Path) -> Result<(), MigrationError> {
    let metadata = fs::symlink_metadata(source)?;
    if metadata.file_type().is_symlink() {
        return Err(MigrationError::UnsafePath(source.to_path_buf()));
    }
    if metadata.is_dir() {
        fs::create_dir_all(destination)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_path(&entry.path(), &destination.join(entry.file_name()))?;
        }
    } else {
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(source, destination)?;
    }
    Ok(())
}

fn remove_path(path: &Path) -> Result<(), std::io::Error> {
    if !path.exists() {
        return Ok(());
    }
    if fs::symlink_metadata(path)?.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

fn unique_path_reserved(path: &Path, reserved: &mut std::collections::HashSet<PathBuf>) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let extension = path.extension().map(|value| value.to_string_lossy());
    for index in 1.. {
        let name = match &extension {
            Some(extension) => format!("{stem} (imported {index}).{extension}"),
            None => format!("{stem} (imported {index})"),
        };
        let candidate = parent.join(name);
        if !candidate.exists() && reserved.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!()
}
fn scan_compatibility(path: &Path, warnings: &mut Vec<String>) -> Result<(), std::io::Error> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        warnings.push("包含符号链接；出于安全考虑迁移时不会跟随链接。".to_owned());
        return Ok(());
    }
    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            scan_compatibility(&entry?.path(), warnings)?;
        }
    } else {
        scan_text_file(path, warnings)?;
    }
    Ok(())
}

fn scan_text_file(path: &Path, warnings: &mut Vec<String>) -> Result<(), std::io::Error> {
    let bytes = fs::read(path)?;
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Ok(());
    };
    if text.contains("${")
        || text.contains("%PATH%")
        || text.contains("$HOME")
        || text.contains("${HOME}")
        || text.contains("${CODEX_HOME}")
    {
        warnings.push(format!(
            "{} 引用了外部环境变量，请确认目标环境已定义。",
            path.display()
        ));
    }
    if text.contains("/usr/")
        || text.contains("/home/")
        || text.contains("C:\\")
        || text.contains("\\\\")
    {
        warnings.push(format!(
            "{} 可能包含绝对路径，请确认目标系统路径兼容。",
            path.display()
        ));
    }
    Ok(())
}

fn scan_value_compatibility(value: &Value, warnings: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            if text.contains("${") || text.contains("%PATH%") || text.contains("$HOME") {
                warnings.push("MCP 配置引用外部环境变量，请确认目标环境已定义。".to_owned());
            }
            if Path::new(text).is_absolute() || text.contains("C:\\") {
                warnings.push("MCP 配置含绝对路径，请确认目标系统路径兼容。".to_owned());
            }
        }
        Value::Array(values) => {
            for item in values {
                scan_value_compatibility(item, warnings);
            }
        }
        Value::Table(table) => {
            for item in table.values() {
                scan_value_compatibility(item, warnings);
            }
        }
        _ => {}
    }
}

fn server_contains_secret(value: &Value) -> bool {
    match value {
        Value::Table(table) => table
            .iter()
            .any(|(key, value)| is_secret_key(key) || server_contains_secret(value)),
        Value::Array(items) => items.iter().any(server_contains_secret),
        _ => false,
    }
}

fn server_contains_url_credentials(value: &Value) -> bool {
    match value {
        Value::String(text) => {
            let lower = text.to_ascii_lowercase();
            let authority_has_userinfo = lower
                .split_once("://")
                .and_then(|(_, rest)| rest.split(['/', '?', '#']).next())
                .is_some_and(|authority| authority.contains('@'));
            let query_has_secret = [
                "?token=",
                "&token=",
                "?api_key=",
                "&api_key=",
                "?apikey=",
                "&apikey=",
                "?key=",
                "&key=",
                "?secret=",
                "&secret=",
                "?password=",
                "&password=",
                "?authorization=",
                "&authorization=",
                "?access_token=",
                "&access_token=",
            ]
            .iter()
            .any(|marker| lower.contains(marker));
            authority_has_userinfo || query_has_secret
        }
        Value::Array(items) => items.iter().any(server_contains_url_credentials),
        Value::Table(table) => table.values().any(server_contains_url_credentials),
        _ => false,
    }
}

fn scrub_secrets(value: &mut Value) {
    match value {
        Value::Table(table) => {
            table.retain(|key, _| !is_secret_key(key) && key != "env");
            for (_, item) in table.iter_mut() {
                scrub_secrets(item);
            }
        }
        Value::Array(items) => {
            for item in items {
                scrub_secrets(item);
            }
        }
        _ => {}
    }
}

fn is_secret_key(key: &str) -> bool {
    let normalized = key.to_ascii_lowercase().replace(['-', '_'], "");
    [
        "apikey",
        "token",
        "secret",
        "password",
        "authorization",
        "credential",
        "privatekey",
    ]
    .iter()
    .any(|part| normalized.contains(part))
}

fn unique_table_key(base: &str, table: &Table) -> String {
    let mut index = 1;
    loop {
        let key = format!("{base} (imported {index})");
        if !table.contains_key(&key) {
            return key;
        }
        index += 1;
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    let left = left.to_string_lossy();
    let right = right.to_string_lossy();
    if cfg!(windows) {
        left.eq_ignore_ascii_case(&right)
    } else {
        left == right
    }
}

#[allow(dead_code)]
fn staging_name() -> String {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(".twinny-migration-{}-{time}", std::process::id())
}

#[cfg(test)]
mod tests {
    use super::{ConflictResolution, MigrationError, merge_mcp_config};
    use std::collections::HashMap;

    #[test]
    fn merges_mcp_entries_without_replacing_other_user_configuration_or_secrets() {
        let source = "model = 'deepseek-chat'\n[mcp_servers.docs]\ncommand = 'npx'\nargs = ['server']\napi_key = 'do-not-copy'\n[mcp_servers.docs.env]\nDEEPSEEK_API_KEY = 'hidden-value'\n";
        let target = "model = 'gpt-6.1-terra'\n[mcp_servers.local]\ncommand = 'local'\n";
        let (merged, imported, skipped) =
            merge_mcp_config(source, target, &HashMap::new()).unwrap();
        let value: toml::Value = toml::from_str(&merged).unwrap();
        assert_eq!(value["model"].as_str(), Some("gpt-6.1-terra"));
        assert_eq!(
            value["mcp_servers"]["docs"]["command"].as_str(),
            Some("npx")
        );
        assert_eq!(
            value["mcp_servers"]["local"]["command"].as_str(),
            Some("local")
        );
        assert!(value["mcp_servers"]["docs"].get("api_key").is_none());
        assert!(value["mcp_servers"]["docs"].get("env").is_none());
        assert_eq!(imported.len(), 1);
        assert!(skipped.is_empty());
    }

    #[test]
    fn requires_explicit_conflict_resolution_and_can_keep_both_entries() {
        let source = "[mcp_servers.docs]\ncommand = 'new'\n";
        let target = "[mcp_servers.docs]\ncommand = 'existing'\n";
        assert!(matches!(
            merge_mcp_config(source, target, &HashMap::new()),
            Err(MigrationError::ConflictChoiceRequired(_))
        ));
        let choices = HashMap::from([("mcp:docs".to_owned(), ConflictResolution::KeepBoth)]);
        let (merged, _, _) = merge_mcp_config(source, target, &choices).unwrap();
        let value: toml::Value = toml::from_str(&merged).unwrap();
        assert_eq!(
            value["mcp_servers"]["docs"]["command"].as_str(),
            Some("existing")
        );
        assert_eq!(
            value["mcp_servers"]["docs (imported 1)"]["command"].as_str(),
            Some("new")
        );
    }

    #[test]
    fn explicit_skip_is_respected_even_when_the_target_entry_disappeared() {
        let source = "[mcp_servers.docs]\ncommand = 'docs'\n";
        let choices = HashMap::from([("mcp:docs".to_owned(), ConflictResolution::Skip)]);
        let (merged, imported, skipped) = merge_mcp_config(source, "", &choices).unwrap();
        let value: toml::Value = toml::from_str(&merged).unwrap();
        assert!(value["mcp_servers"].get("docs").is_none());
        assert!(imported.is_empty());
        assert_eq!(skipped, vec!["mcp:docs"]);
    }

    #[test]
    fn refuses_to_import_mcp_urls_that_embed_credentials() {
        let source = "[mcp_servers.docs]\nurl = 'https://user:secret@example.test/mcp'\n";
        let (merged, imported, skipped) = merge_mcp_config(source, "", &HashMap::new()).unwrap();
        let value: toml::Value = toml::from_str(&merged).unwrap();
        assert!(value["mcp_servers"].get("docs").is_none());
        assert!(imported.is_empty());
        assert_eq!(skipped, vec!["mcp:docs"]);
        assert!(!merged.contains("secret"));
    }
}

#[cfg(test)]
mod apply_tests {
    use super::{MigrationChoices, MigrationError, MigrationPlan, apply_migration};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn copies_user_skills_and_agents_and_merges_only_mcp_config() {
        let root = std::env::temp_dir().join(format!(
            "twinny-migration-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let user = root.join("用户 空格");
        let source = root.join("source codex");
        let target = root.join("target codex");
        let skill = user.join(".agents/skills/demo");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(skill.join("SKILL.md"), "# demo").unwrap();
        std::fs::write(source.join("AGENTS.md"), "user global rules").unwrap();
        std::fs::write(
            source.join("config.toml"),
            "[mcp_servers.docs]\ncommand='docs'\n",
        )
        .unwrap();
        std::fs::write(
            target.join("config.toml"),
            "model='keep-this'\n[mcp_servers.local]\ncommand='local'\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                target.join("config.toml"),
                std::fs::Permissions::from_mode(0o600),
            )
            .unwrap();
        }

        let plan = MigrationPlan::inspect(&user, &source, &target).unwrap();
        let report = apply_migration(&plan, &MigrationChoices::default()).unwrap();
        assert!(target.join("skills/demo/SKILL.md").is_file());
        assert_eq!(
            std::fs::read_to_string(target.join("AGENTS.md")).unwrap(),
            "user global rules"
        );
        let config: toml::Value =
            toml::from_str(&std::fs::read_to_string(target.join("config.toml")).unwrap()).unwrap();
        assert_eq!(config["model"].as_str(), Some("keep-this"));
        assert_eq!(
            config["mcp_servers"]["local"]["command"].as_str(),
            Some("local")
        );
        assert_eq!(
            config["mcp_servers"]["docs"]["command"].as_str(),
            Some("docs")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(target.join("config.toml"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        assert_eq!(report.copied.len(), 3);
        assert_eq!(
            std::fs::read_to_string(source.join("AGENTS.md")).unwrap(),
            "user global rules"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_mcp_changes_after_the_user_reviews_the_migration_plan() {
        let root = std::env::temp_dir().join(format!(
            "twinny-migration-stale-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let user = root.join("user");
        let source = root.join("source");
        let target = root.join("target");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(
            source.join("config.toml"),
            "[mcp_servers.reviewed]\ncommand='old'\n",
        )
        .unwrap();

        let plan = MigrationPlan::inspect(&user, &source, &target).unwrap();
        std::fs::write(
            source.join("config.toml"),
            "[mcp_servers.unreviewed]\ncommand='new'\n",
        )
        .unwrap();

        assert!(matches!(
            apply_migration(&plan, &MigrationChoices::default()),
            Err(MigrationError::StalePlan)
        ));
        assert!(!target.join("config.toml").exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
