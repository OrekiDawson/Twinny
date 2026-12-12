#![forbid(unsafe_code)]

#[allow(non_snake_case)]
#[path = "Kody服务.rs"]
pub mod Kody服务;
#[cfg(all(any(unix, windows), feature = "agent-link-lan"))]
mod agent_creation_receipts;
#[cfg(all(any(unix, windows), feature = "agent-link-lan"))]
pub mod agent_device_identity;
#[cfg(feature = "agent-link-lan")]
mod agent_lan_activity;
#[cfg(feature = "agent-link-lan")]
pub use agent_lan_activity::{本机活动读取, 读取本机活动};
#[cfg(all(feature = "agent-link-lan", any(windows, unix)))]
pub mod agent_lan_client;
#[cfg(feature = "agent-link-lan")]
pub mod agent_lan_discovery;
#[cfg(feature = "agent-link-lan")]
pub mod agent_lan_pairing;
#[cfg(feature = "agent-link-lan")]
pub mod agent_lan_query;
#[cfg(feature = "agent-link-lan")]
mod agent_lan_turn;
pub mod agent_link;
pub mod agent_pairing;
pub mod agent_trust;
pub mod codex;
pub mod command_router;
#[path = "数据目录.rs"]
pub mod data_directory;
#[path = "网络代理.rs"]
pub mod network_proxy;
#[path = "Kody门禁.rs"]
pub mod pr_review_gate;
pub mod process;
#[cfg(windows)]
#[path = "Shell运行时.rs"]
mod shell_runtime;
pub mod source_control;
pub mod workspace_file;

#[path = "Kody外观设置.rs"]
pub mod kody_appearance;
#[path = "供应商目录.rs"]
pub mod provider_catalog;

#[path = "个人助理目录.rs"]
pub mod personal_workspace;

#[path = "项目目录.rs"]
pub mod project_directory;

#[cfg(windows)]
pub use twinny_win_process::{启动入口, 持久发布新文件, 用户启动通道};

pub use twinny_i18n as i18n;

#[cfg(test)]
mod tests {
    use super::i18n::{
        LocaleCode,
        linux_locale::{
            AutoLocaleInput, HostPlatform, LinuxGraphicalSession, LocaleDecisionReason,
            resolve_auto_locale,
        },
    };

    #[test]
    fn rust_core_exposes_unified_linux_auto_locale_decision() {
        let decision = resolve_auto_locale(&AutoLocaleInput {
            platform: HostPlatform::Linux,
            explicit_locale: None,
            linux_session: LinuxGraphicalSession::ActiveWaylandOrX11,
            linux_host_locale: Some("zh_CN.UTF-8"),
            platform_system_locale: None,
        });
        assert_eq!(decision.locale, LocaleCode::ZhCn);
        assert_eq!(
            decision.reason,
            LocaleDecisionReason::LinuxActiveGraphicalSession
        );
    }
}
