#[cfg(windows)]
#[derive(serde::Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum NativeSudo {
    Unsupported,
    Disabled,
    NewWindow,
    InputDisabled,
    Inline,
    PolicyRestricted,
    Unknown,
}

#[cfg(windows)]
#[tauri::command]
pub async fn windows_sudo_status(window: tauri::WebviewWindow) -> Result<NativeSudo, &'static str> {
    crate::attachments::check_window(&window)?;
    tauri::async_runtime::spawn_blocking(read_native_sudo)
        .await
        .map_err(|_| "sudo_status_unavailable")
}

#[cfg(windows)]
fn read_native_sudo() -> NativeSudo {
    use std::io::ErrorKind;
    use std::path::PathBuf;
    use winreg::{
        RegKey,
        enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY},
    };

    let Some(root) = std::env::var_os("SystemRoot").map(PathBuf::from) else {
        return NativeSudo::Unknown;
    };
    match root.join("System32").join("sudo.exe").metadata() {
        Ok(metadata) if metadata.is_file() => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return NativeSudo::Unsupported,
        _ => return NativeSudo::Unknown,
    }

    let machine = RegKey::predef(HKEY_LOCAL_MACHINE);
    let enabled = |path| -> std::io::Result<Option<u32>> {
        match machine
            .open_subkey_with_flags(path, KEY_READ | KEY_WOW64_64KEY)
            .and_then(|key| key.get_value("Enabled"))
        {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    };
    let configured = enabled(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Sudo");
    let policy = enabled(r"SOFTWARE\Policies\Microsoft\Windows\Sudo");
    match (configured, policy) {
        (Ok(configured), Ok(policy)) => interpret(configured, policy),
        _ => NativeSudo::Unknown,
    }
}

#[cfg(windows)]
fn interpret(configured: Option<u32>, policy: Option<u32>) -> NativeSudo {
    if matches!(policy, Some(0..=2)) {
        return NativeSudo::PolicyRestricted;
    }
    if !matches!(policy, None | Some(3)) {
        return NativeSudo::Unknown;
    }
    match configured.unwrap_or_default() {
        0 => NativeSudo::Disabled,
        1 => NativeSudo::NewWindow,
        2 => NativeSudo::InputDisabled,
        3 => NativeSudo::Inline,
        _ => NativeSudo::Unknown,
    }
}

#[cfg(all(windows, test))]
mod tests {
    use super::*;

    #[test]
    fn native_sudo_detection_distinguishes_preference_and_policy() {
        assert_eq!(interpret(None, None), NativeSudo::Disabled);
        assert_eq!(interpret(Some(1), None), NativeSudo::NewWindow);
        assert_eq!(interpret(Some(2), None), NativeSudo::InputDisabled);
        assert_eq!(interpret(Some(3), Some(3)), NativeSudo::Inline);
        assert_eq!(interpret(Some(3), Some(2)), NativeSudo::PolicyRestricted);
        assert_eq!(interpret(Some(99), None), NativeSudo::Unknown);
    }
}
