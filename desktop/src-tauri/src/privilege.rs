#[tauri::command]
pub async fn unix_elevation_tools_available(
    window: tauri::WebviewWindow,
) -> Result<bool, &'static str> {
    crate::attachments::check_window(&window)?;
    tauri::async_runtime::spawn_blocking(|| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let 工具: &[&str] = if cfg!(target_os = "macos") {
                &["sudo"]
            } else {
                &["pkexec", "sudo"]
            };
            std::env::var_os("PATH").is_some_and(|路径| {
                std::env::split_paths(&路径)
                    .filter(|目录| 目录.is_absolute())
                    .any(|目录| {
                        工具.iter().any(|程序| {
                            目录.join(程序).metadata().is_ok_and(|属性| {
                                属性.is_file() && 属性.permissions().mode() & 0o111 != 0
                            })
                        })
                    })
            })
        }
        #[cfg(not(unix))]
        {
            false
        }
    })
    .await
    .map_err(|_| "elevation_detection_failed")
}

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
    use winreg::{
        RegKey,
        enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY},
    };

    let Some(program) = native_program() else {
        return NativeSudo::Unknown;
    };
    match program.metadata() {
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
fn native_program() -> Option<std::path::PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    let mut path = [0; 1024];
    // The system directory comes from Windows, including when inherited environment variables differ.
    let length = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    (0 < length && length < path.len())
        .then(|| std::path::PathBuf::from(OsString::from_wide(&path[..length])).join("sudo.exe"))
}

#[cfg(windows)]
#[tauri::command]
pub async fn configure_windows_sudo(
    window: tauri::WebviewWindow,
) -> Result<NativeSudo, &'static str> {
    crate::attachments::check_window(&window)?;
    tauri::async_runtime::spawn_blocking(configure_inline)
        .await
        .map_err(|_| "sudo_configuration_failed")?
}

#[cfg(windows)]
fn configure_inline() -> Result<NativeSudo, &'static str> {
    use std::{mem::size_of, os::windows::ffi::OsStrExt};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_CANCELLED, WAIT_OBJECT_0},
        System::Threading::{GetExitCodeProcess, WaitForSingleObject},
        UI::Shell::{
            SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
        },
    };

    static CONFIGURATION: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _exclusive = CONFIGURATION
        .try_lock()
        .map_err(|_| "sudo_configuration_pending")?;
    match read_native_sudo() {
        NativeSudo::Inline => return Ok(NativeSudo::Inline),
        NativeSudo::Disabled | NativeSudo::NewWindow | NativeSudo::InputDisabled => {}
        _ => return Err("sudo_configuration_unavailable"),
    }
    let program = native_program().ok_or("sudo_configuration_unavailable")?;
    let file: Vec<_> = program.as_os_str().encode_wide().chain([0]).collect();
    let directory: Vec<_> = program
        .parent()
        .ok_or("sudo_configuration_unavailable")?
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: windows::core::w!("runas").as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: windows::core::w!("config --enable normal").as_ptr(),
        lpDirectory: directory.as_ptr(),
        nShow: 0,
        ..Default::default()
    };
    // Run the one fixed configuration action through UAC. No caller-supplied command,
    // credentials or working directory cross the system authorization boundary.
    unsafe {
        if ShellExecuteExW(&mut info) == 0 {
            return Err(
                if std::io::Error::last_os_error().raw_os_error() == Some(ERROR_CANCELLED as i32) {
                    "sudo_authorization_denied"
                } else {
                    "sudo_configuration_failed"
                },
            );
        }
        if info.hProcess.is_null() {
            return Err("sudo_configuration_unconfirmed");
        }
        let wait = WaitForSingleObject(info.hProcess, 30_000);
        let mut exit_code = 1;
        let exited =
            wait == WAIT_OBJECT_0 && GetExitCodeProcess(info.hProcess, &mut exit_code) != 0;
        CloseHandle(info.hProcess);
        if !exited {
            return Err("sudo_configuration_unconfirmed");
        }
        if exit_code != 0 {
            return Err("sudo_configuration_failed");
        }
    }
    let effective = read_native_sudo();
    if effective == NativeSudo::Inline {
        Ok(effective)
    } else {
        Err("sudo_configuration_unconfirmed")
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
