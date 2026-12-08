#![forbid(unsafe_code)]

pub mod codex;
pub mod process;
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
