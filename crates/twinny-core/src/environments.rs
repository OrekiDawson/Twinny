use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::providers::CodexAuthenticationMethod;

#[derive(Debug, Error)]
pub enum EnvironmentError {
    #[error("environment store I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("environment store JSON is invalid: {0}")]
    Json(#[from] serde_json::Error),
    #[error("environment store is inconsistent")]
    InvalidStore,
    #[error("environment name and id must not be empty")]
    EmptyName,
    #[error("environment id already exists")]
    DuplicateId,
    #[error("environment id was not found")]
    NotFound,
    #[error("environment CODEX_HOME is already registered")]
    DuplicateHome,
}

/// Non-secret environment selection metadata. Codex continues to own credential storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexEnvironment {
    pub id: String,
    pub name: String,
    pub codex_binary: PathBuf,
    pub codex_home: PathBuf,
    #[serde(default)]
    pub authentication: CodexAuthenticationMethod,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentStoreData {
    pub version: u32,
    pub active_environment_id: String,
    pub environments: Vec<CodexEnvironment>,
}

pub struct EnvironmentStore {
    file: PathBuf,
    data: EnvironmentStoreData,
}

impl EnvironmentStore {
    pub fn open(
        file: impl Into<PathBuf>,
        initial: CodexEnvironment,
    ) -> Result<Self, EnvironmentError> {
        let file = file.into();
        recover_interrupted_write(&file)?;
        if file.exists() {
            let data: EnvironmentStoreData = serde_json::from_slice(&fs::read(&file)?)?;
            validate_store(&data)?;
            Ok(Self { file, data })
        } else {
            validate_environment(&initial)?;
            fs::create_dir_all(&initial.codex_home)?;
            let data = EnvironmentStoreData {
                version: 1,
                active_environment_id: initial.id.clone(),
                environments: vec![initial],
            };
            let mut store = Self { file, data };
            store.save()?;
            Ok(store)
        }
    }

    pub fn data(&self) -> &EnvironmentStoreData {
        &self.data
    }

    /// Adds an independent CODEX_HOME without importing or overwriting any credentials.
    pub fn create(&mut self, environment: CodexEnvironment) -> Result<(), EnvironmentError> {
        validate_environment(&environment)?;
        if self
            .data
            .environments
            .iter()
            .any(|item| item.id == environment.id)
        {
            return Err(EnvironmentError::DuplicateId);
        }
        if self
            .data
            .environments
            .iter()
            .any(|item| same_path(&item.codex_home, &environment.codex_home))
        {
            return Err(EnvironmentError::DuplicateHome);
        }
        fs::create_dir_all(&environment.codex_home)?;
        self.data.environments.push(environment);
        if let Err(error) = self.save() {
            self.data.environments.pop();
            return Err(error);
        }
        Ok(())
    }

    /// Changes the environment used by future sessions; existing sessions keep their paths.
    pub fn select_for_new_sessions(&mut self, id: &str) -> Result<(), EnvironmentError> {
        if !self.data.environments.iter().any(|item| item.id == id) {
            return Err(EnvironmentError::NotFound);
        }
        let previous = std::mem::replace(&mut self.data.active_environment_id, id.to_owned());
        if let Err(error) = self.save() {
            self.data.active_environment_id = previous;
            return Err(error);
        }
        Ok(())
    }

    pub fn active_for_new_sessions(&self) -> Result<&CodexEnvironment, EnvironmentError> {
        self.data
            .environments
            .iter()
            .find(|item| item.id == self.data.active_environment_id)
            .ok_or(EnvironmentError::NotFound)
    }

    fn save(&mut self) -> Result<(), EnvironmentError> {
        let parent = self.file.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        let nonce = unique_suffix();
        let temp = parent.join(format!(".twinny-environments-{nonce}.tmp"));
        let bytes = serde_json::to_vec_pretty(&self.data)?;
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        output.write_all(&bytes)?;
        output.sync_all()?;
        drop(output);
        replace_file_recoverably(&temp, &self.file)?;
        Ok(())
    }
}

pub fn validate_environment(environment: &CodexEnvironment) -> Result<(), EnvironmentError> {
    if environment.name.trim().is_empty() || environment.id.trim().is_empty() {
        return Err(EnvironmentError::EmptyName);
    }
    Ok(())
}

fn validate_store(data: &EnvironmentStoreData) -> Result<(), EnvironmentError> {
    if data.version != 1 || data.environments.is_empty() {
        return Err(EnvironmentError::InvalidStore);
    }
    let mut ids = std::collections::HashSet::new();
    let mut homes = std::collections::HashSet::new();
    for environment in &data.environments {
        validate_environment(environment)?;
        if !ids.insert(environment.id.as_str())
            || !homes.insert(normalized_path(&environment.codex_home))
        {
            return Err(EnvironmentError::InvalidStore);
        }
    }
    if !ids.contains(data.active_environment_id.as_str()) {
        return Err(EnvironmentError::InvalidStore);
    }
    Ok(())
}

/// Resolves the user's home from the host environment without hard-coded drive letters.
pub fn resolve_home_dir(env: &std::collections::HashMap<String, String>) -> Option<PathBuf> {
    if cfg!(windows) {
        env.get("USERPROFILE")
            .map(String::as_str)
            .map(str::trim)
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
    } else {
        env.get("HOME")
            .map(String::as_str)
            .map(str::trim)
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
    }
}

/// Uses the official Codex home by default and preserves an explicit CODEX_HOME.
pub fn resolve_codex_home(env: &std::collections::HashMap<String, String>) -> Option<PathBuf> {
    if let Some(configured) = env
        .get("CODEX_HOME")
        .map(String::as_str)
        .map(str::trim)
        .filter(|home| !home.is_empty())
    {
        if configured == "~" {
            return resolve_home_dir(env);
        }
        if let Some(relative) = configured
            .strip_prefix("~/")
            .or_else(|| configured.strip_prefix("~\\"))
        {
            return resolve_home_dir(env).map(|home| home.join(relative));
        }
        return Some(PathBuf::from(configured));
    }
    resolve_home_dir(env).map(|home| home.join(".codex"))
}

/// Finds an installed Codex CLI from PATH. The UI can combine this with an explicit picker.
pub fn detect_codex_cli(path_value: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let path_value = path_value?;
    for directory in std::env::split_paths(path_value) {
        #[cfg(windows)]
        let candidates = [
            directory.join("codex.exe"),
            directory.join("codex.cmd"),
            directory.join("codex"),
        ];
        #[cfg(not(windows))]
        let candidates = [directory.join("codex")];
        if let Some(found) = candidates.iter().find(|candidate| candidate.is_file()) {
            return Some(found.clone());
        }
    }
    None
}

fn same_path(left: &Path, right: &Path) -> bool {
    normalized_path(left) == normalized_path(right)
}

fn normalized_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text.into_owned()
    }
}

fn unique_suffix() -> String {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{}-{time}", std::process::id())
}

fn backup_path(destination: &Path) -> PathBuf {
    destination.with_extension("twinny-backup")
}

fn recover_interrupted_write(destination: &Path) -> Result<(), std::io::Error> {
    let backup = backup_path(destination);
    if !destination.exists() && backup.exists() {
        fs::rename(backup, destination)?;
    } else if destination.exists() && backup.exists() {
        fs::remove_file(backup)?;
    }
    Ok(())
}

/// Uses a same-directory backup so a failed replacement can restore the last valid store.
fn replace_file_recoverably(temp: &Path, destination: &Path) -> Result<(), std::io::Error> {
    let backup = backup_path(destination);
    if destination.exists() {
        if backup.exists() {
            fs::remove_file(&backup)?;
        }
        fs::rename(destination, &backup)?;
    }
    match fs::rename(temp, destination) {
        Ok(()) => {
            if backup.exists() {
                fs::remove_file(backup)?;
            }
            Ok(())
        }
        Err(error) => {
            if backup.exists() {
                let _ = fs::rename(&backup, destination);
            }
            let _ = fs::remove_file(temp);
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CodexEnvironment, EnvironmentError, EnvironmentStore, detect_codex_cli, resolve_codex_home,
        resolve_home_dir,
    };
    use crate::providers::CodexAuthenticationMethod;
    use std::collections::HashMap;
    use std::ffi::OsStr;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_TEMP: AtomicUsize = AtomicUsize::new(0);

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("twinny-env-test-{}-{id}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn environment(id: &str, name: &str, home: PathBuf) -> CodexEnvironment {
        CodexEnvironment {
            id: id.to_owned(),
            name: name.to_owned(),
            codex_binary: PathBuf::from("C:/Program Files/Codex/codex.exe"),
            codex_home: home,
            authentication: CodexAuthenticationMethod::ChatGptAccount,
            provider_id: None,
            model: None,
            reasoning_effort: None,
        }
    }

    #[test]
    fn creates_independent_environment_and_switches_only_future_session_selection() {
        let temp = TempDir::new();
        let mut store = EnvironmentStore::open(
            temp.path().join("settings.json"),
            environment("default", "默认", temp.path().join("codex-default")),
        )
        .unwrap();
        store
            .create(environment("work", "工作", temp.path().join("codex-work")))
            .unwrap();
        store.select_for_new_sessions("work").unwrap();
        assert_eq!(store.active_for_new_sessions().unwrap().id, "work");
        assert_eq!(store.data().environments.len(), 2);
        assert!(temp.path().join("codex-work").exists());
    }

    #[test]
    fn rejects_duplicate_ids_and_homes() {
        let temp = TempDir::new();
        let mut store = EnvironmentStore::open(
            temp.path().join("settings.json"),
            environment("default", "默认", temp.path().join("codex-default")),
        )
        .unwrap();
        assert!(matches!(
            store.create(environment(
                "default",
                "duplicate",
                temp.path().join("codex-other")
            )),
            Err(EnvironmentError::DuplicateId)
        ));
        assert!(matches!(
            store.create(environment(
                "other",
                "duplicate home",
                temp.path().join("codex-default")
            )),
            Err(EnvironmentError::DuplicateHome)
        ));
    }

    #[test]
    fn resolves_platform_user_home_without_hard_coding() {
        let mut vars = HashMap::new();
        if cfg!(windows) {
            vars.insert("USERPROFILE".to_owned(), "C:/Users/用户 名".to_owned());
            assert_eq!(
                resolve_home_dir(&vars).unwrap(),
                PathBuf::from("C:/Users/用户 名")
            );
        } else {
            vars.insert("HOME".to_owned(), "/home/user name".to_owned());
            assert_eq!(
                resolve_home_dir(&vars).unwrap(),
                PathBuf::from("/home/user name")
            );
        }
    }

    #[test]
    fn defaults_codex_home_to_the_official_directory() {
        let mut vars = HashMap::new();
        if cfg!(windows) {
            vars.insert("USERPROFILE".to_owned(), "C:/Users/用户 名".to_owned());
            assert_eq!(
                resolve_codex_home(&vars).unwrap(),
                PathBuf::from("C:/Users/用户 名/.codex")
            );
        } else {
            vars.insert("HOME".to_owned(), "/home/user name".to_owned());
            assert_eq!(
                resolve_codex_home(&vars).unwrap(),
                PathBuf::from("/home/user name/.codex")
            );
        }
    }

    #[test]
    fn preserves_an_explicit_codex_home_and_expands_only_home_prefixes() {
        let mut vars = HashMap::new();
        if cfg!(windows) {
            vars.insert("USERPROFILE".to_owned(), "C:/Users/用户 名".to_owned());
            vars.insert("CODEX_HOME".to_owned(), "D:/Codex Existing".to_owned());
            assert_eq!(
                resolve_codex_home(&vars).unwrap(),
                PathBuf::from("D:/Codex Existing")
            );
            vars.insert("CODEX_HOME".to_owned(), "~\\.codex-3rdparty".to_owned());
            assert_eq!(
                resolve_codex_home(&vars).unwrap(),
                PathBuf::from("C:/Users/用户 名/.codex-3rdparty")
            );
        } else {
            vars.insert("HOME".to_owned(), "/home/user name".to_owned());
            vars.insert("CODEX_HOME".to_owned(), "/mnt/codex old".to_owned());
            assert_eq!(
                resolve_codex_home(&vars).unwrap(),
                PathBuf::from("/mnt/codex old")
            );
            vars.insert("CODEX_HOME".to_owned(), "~/codex old".to_owned());
            assert_eq!(
                resolve_codex_home(&vars).unwrap(),
                PathBuf::from("/home/user name/codex old")
            );
        }
    }

    #[test]
    fn detects_cli_from_path_with_unicode_and_spaces() {
        let temp = TempDir::new();
        let bin = temp.path().join("程序 Files");
        std::fs::create_dir_all(&bin).unwrap();
        #[cfg(windows)]
        let executable = bin.join("codex.exe");
        #[cfg(not(windows))]
        let executable = bin.join("codex");
        std::fs::write(&executable, b"fixture").unwrap();
        let path = std::env::join_paths([bin]).unwrap();
        assert_eq!(detect_codex_cli(Some(OsStr::new(&path))), Some(executable));
    }
}
