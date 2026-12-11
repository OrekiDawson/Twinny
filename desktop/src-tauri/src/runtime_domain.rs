use std::{
    fs, io,
    path::{Path, PathBuf},
};

use tauri::Manager;

pub(crate) struct RuntimeDomain {
    pub data: PathBuf,
    pub config: PathBuf,
    pub profile: PathBuf,
    pub legacy_appearance: Option<PathBuf>,
    pub codex: PathBuf,
    runtime: PathBuf,
    bundled: PathBuf,
    binary_override: Option<PathBuf>,
}

impl RuntimeDomain {
    pub fn open(app: &tauri::AppHandle) -> Result<Self, Box<dyn std::error::Error>> {
        let paths = app.path();
        let previous_data = paths.app_local_data_dir()?;
        let custom = std::env::var_os("TWINNY_DATA_DIR").map(PathBuf::from);
        let data = owned_dir(custom.clone().unwrap_or(product_directory(&previous_data)?))?;
        let choose = |name: &str, platform_path: PathBuf| {
            owned_dir(if custom.is_some() {
                data.join(name)
            } else {
                platform_path
            })
        };
        let config = choose("config", product_directory(&paths.app_config_dir()?)?)?;
        choose("cache", product_directory(&paths.app_cache_dir()?)?)?;
        #[cfg(target_os = "macos")]
        choose("logs", product_directory(&paths.app_log_dir()?)?)?;
        #[cfg(not(target_os = "macos"))]
        child_dir(&data, "logs")?;
        let profiles = child_dir(&data, "profiles")?;
        let profile = std::env::var("TWINNY_PROFILE").unwrap_or_else(|_| "default".into());
        if !valid_profile(&profile) {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "invalid Twinny profile").into(),
            );
        }
        let legacy_appearance = (profile == "default" && custom.is_none()).then_some(previous_data);
        let config = child_dir(&child_dir(&config, "profiles")?, &profile)?;
        let profile = child_dir(&profiles, &profile)?;
        let codex = child_dir(&profile, "codex")?;
        let runtime = child_dir(&data, "runtime")?;
        let bundled = paths.resource_dir()?.join("runtime");
        let binary_override = std::env::var_os("TWINNY_CODEX_BINARY")
            .map(PathBuf::from)
            .map(|path| {
                if path.is_absolute() {
                    Ok(path)
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "expected absolute Codex binary path",
                    ))
                }
            })
            .transpose()?;
        Ok(Self {
            data,
            config,
            profile,
            legacy_appearance,
            codex,
            runtime,
            bundled,
            binary_override,
        })
    }

    pub fn codex_binary(&self) -> Result<PathBuf, &'static str> {
        if let Some(override_path) = &self.binary_override {
            return override_path
                .is_file()
                .then(|| override_path.to_owned())
                .ok_or("engine_unavailable");
        }
        let file = if cfg!(windows) { "codex.exe" } else { "codex" };
        [
            self.bundled.join("bin").join(file),
            self.runtime.join("bin").join(file),
        ]
        .into_iter()
        .find(|path| path.is_file())
        .ok_or("engine_unavailable")
    }
}

fn product_directory(tauri_path: &Path) -> io::Result<PathBuf> {
    let name = if cfg!(target_os = "linux") {
        "twinny"
    } else {
        "Twinny"
    };
    Ok(tauri_path
        .parent()
        .ok_or_else(|| io::Error::other("Twinny system directory unavailable"))?
        .join(name))
}

fn owned_dir(path: PathBuf) -> io::Result<PathBuf> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected absolute Twinny directory",
        ));
    }
    validate_owned_ancestors(&path)?;
    if let Some(external) = std::env::var_os("CODEX_HOME")
        && let Ok(external) = PathBuf::from(external).canonicalize()
    {
        for candidate in path.ancestors() {
            if let Ok(ancestor) = candidate.canonicalize() {
                if ancestor.starts_with(&external)
                    || (candidate == path && external.starts_with(&ancestor))
                {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "external Codex directory",
                    ));
                }
                break;
            }
        }
    }
    fs::create_dir_all(&path)?;
    let canonical = path.canonicalize()?;
    validate_owned_ancestors(&canonical)?;
    Ok(canonical)
}

fn validate_owned_ancestors(path: &Path) -> io::Result<()> {
    if path.ancestors().any(|ancestor| {
        ancestor.file_name().is_some_and(|name| {
            name.eq_ignore_ascii_case(".codex") || name.eq_ignore_ascii_case(".codex-3rdparty")
        })
    }) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "external Codex directory",
        ));
    }
    for ancestor in path.ancestors().filter(|ancestor| ancestor.has_root()) {
        match fs::symlink_metadata(ancestor) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "redirected Twinny directory",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn child_dir(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let path = owned_dir(parent.join(name))?;
    if path.parent() != Some(parent) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "redirected Twinny child directory",
        ));
    }
    Ok(path)
}

fn valid_profile(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && name.bytes().any(|byte| byte.is_ascii_lowercase())
        && !matches!(name, "con" | "prn" | "aux" | "nul")
        && !(name.len() == 4
            && (name.starts_with("com") || name.starts_with("lpt"))
            && name.as_bytes()[3].is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_are_single_portable_components() {
        assert!(valid_profile("default"));
        assert!(valid_profile("wowtype-01"));
        for invalid in [
            "..",
            "upperCase",
            "foo/bar",
            "foo\\bar",
            "com1",
            "nul",
            "123",
            "",
        ] {
            assert!(!valid_profile(invalid));
        }
    }

    #[test]
    fn external_codex_paths_are_rejected_before_creating_directories() {
        let external = std::env::temp_dir().join(".codex").join("twinny-test");
        let error = owned_dir(external).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }
}
