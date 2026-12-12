use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
enum Status {
    #[cfg(windows)]
    PrivateRulePresent,
    #[cfg(windows)]
    PrivateRuleMissing,
    #[cfg(windows)]
    PrivateNetworkRequired,
    #[cfg(windows)]
    InboundBlocked,
    #[cfg(windows)]
    FirewallDisabled,
    #[cfg(windows)]
    ServiceMissing,
    #[cfg(target_os = "linux")]
    Firewalld,
    Unverified,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct State {
    status: Status,
    settings_target: Option<SettingsTarget>,
    show_setup: bool,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SettingsTarget {
    #[cfg(windows)]
    Network,
    Firewall,
}

#[tauri::command]
pub async fn lan_firewall_state(window: tauri::WebviewWindow) -> Result<State, &'static str> {
    crate::attachments::check_window(&window)?;
    tauri::async_runtime::spawn_blocking(read)
        .await
        .map_err(|_| "firewall_unavailable")
}

#[tauri::command]
pub(crate) async fn open_lan_system_settings(
    window: tauri::WebviewWindow,
    target: SettingsTarget,
) -> Result<(), &'static str> {
    crate::attachments::check_window(&window)?;
    match target {
        #[cfg(windows)]
        SettingsTarget::Network => {
            use tauri_plugin_opener::OpenerExt;
            window
                .opener()
                .open_url("ms-settings:network-status", None::<&str>)
                .map_err(|_| "network_settings_unavailable")
        }
        SettingsTarget::Firewall => tauri::async_runtime::spawn_blocking(open_firewall)
            .await
            .map_err(|_| "firewall_unavailable")?,
    }
}

#[cfg(windows)]
const RULE_NAME: &str = "Twinny 局域网协作服务";

#[cfg(windows)]
fn read() -> State {
    let status = check_windows().unwrap_or(Status::Unverified);
    State {
        show_setup: matches!(status, Status::PrivateRuleMissing),
        status,
        settings_target: match status {
            Status::PrivateNetworkRequired => Some(SettingsTarget::Network),
            Status::ServiceMissing => None,
            _ => Some(SettingsTarget::Firewall),
        },
    }
}

#[cfg(windows)]
fn check_windows() -> Option<Status> {
    use windows::Win32::{
        NetworkManagement::WindowsFirewall::{
            INetFwPolicy2, NET_FW_ACTION_ALLOW, NET_FW_IP_PROTOCOL_UDP, NET_FW_PROFILE2_PRIVATE,
            NET_FW_RULE_DIR_IN, NetFwPolicy2,
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
    };
    use windows::core::BSTR;

    let service = std::env::current_exe()
        .ok()?
        .with_file_name("twinny-agent-link.exe");
    if !service.is_file() {
        return Some(Status::ServiceMissing);
    }

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // This worker owns the successful initialization call.
            unsafe { CoUninitialize() }
        }
    }
    // COM interfaces stay on this blocking worker and drop before its apartment.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let _apartment = Apartment;
        let policy: INetFwPolicy2 =
            CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER).ok()?;
        let private = NET_FW_PROFILE2_PRIVATE;
        if policy.CurrentProfileTypes().ok()? & private.0 == 0 {
            return Some(Status::PrivateNetworkRequired);
        }
        if !policy.get_FirewallEnabled(private).ok()?.as_bool() {
            return Some(Status::FirewallDisabled);
        }
        if policy.get_BlockAllInboundTraffic(private).ok()?.as_bool() {
            return Some(Status::InboundBlocked);
        }
        let rules = policy.Rules().ok()?;
        let rule = match rules.Item(&BSTR::from(RULE_NAME)) {
            Ok(rule) => rule,
            Err(error) if error.code().0 == 0x8007_0002u32 as i32 => {
                return Some(Status::PrivateRuleMissing);
            }
            Err(_) => return None,
        };
        let recorded = std::path::PathBuf::from(rule.ApplicationName().ok()?.to_string());
        let matches_path = matches!((service.canonicalize(), recorded.canonicalize()), (Ok(expected), Ok(recorded)) if expected == recorded);
        if matches_path
            && rule.Enabled().ok()?.as_bool()
            && rule.Direction().ok()? == NET_FW_RULE_DIR_IN
            && rule.Profiles().ok()? == private.0
            && rule.Protocol().ok()? == NET_FW_IP_PROTOCOL_UDP.0
            && rule.Action().ok()? == NET_FW_ACTION_ALLOW
            && rule
                .RemoteAddresses()
                .ok()?
                .to_string()
                .eq_ignore_ascii_case("LocalSubnet")
        {
            Some(Status::PrivateRulePresent)
        } else {
            Some(Status::Unverified)
        }
    }
}

#[cfg(windows)]
fn open_firewall() -> Result<(), &'static str> {
    use std::os::windows::process::CommandExt;
    let system = std::env::var_os("SystemRoot").ok_or("firewall_settings_unavailable")?;
    let control = std::path::PathBuf::from(system)
        .join("System32")
        .join("control.exe");
    std::process::Command::new(control)
        .args([
            "/name",
            "Microsoft.WindowsFirewall",
            "/page",
            "pageConfigureApps",
        ])
        .creation_flags(0x0800_0000)
        .spawn()
        .map(|_| ())
        .map_err(|_| "firewall_settings_unavailable")
}

#[cfg(target_os = "linux")]
fn read() -> State {
    use std::time::Duration;
    let active = dbus::blocking::Connection::new_system()
        .ok()
        .and_then(|connection| {
            let proxy = connection.with_proxy(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                Duration::from_millis(750),
            );
            let reply: Result<(bool,), _> = proxy.method_call(
                "org.freedesktop.DBus",
                "NameHasOwner",
                ("org.fedoraproject.FirewallD1",),
            );
            reply.ok().map(|(active,)| active)
        })
        .unwrap_or(false);
    State {
        status: if active {
            Status::Firewalld
        } else {
            Status::Unverified
        },
        settings_target: firewall_config().map(|_| SettingsTarget::Firewall),
        show_setup: false,
    }
}

#[cfg(target_os = "linux")]
fn firewall_config() -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|path| path.is_absolute())
        .filter_map(|path| path.join("firewall-config").canonicalize().ok())
        .find(|path| path.is_file())
}

#[cfg(target_os = "linux")]
fn open_firewall() -> Result<(), &'static str> {
    std::process::Command::new(firewall_config().ok_or("firewall_settings_unavailable")?)
        .spawn()
        .map(|_| ())
        .map_err(|_| "firewall_settings_unavailable")
}

#[cfg(not(any(windows, target_os = "linux")))]
fn read() -> State {
    State {
        status: Status::Unverified,
        settings_target: None,
        show_setup: false,
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn open_firewall() -> Result<(), &'static str> {
    Err("firewall_settings_unavailable")
}
