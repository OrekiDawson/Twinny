use crate::{LocaleCode, try_normalize_locale};
#[cfg(any(target_os = "linux", test))]
use std::path::Path;
#[cfg(target_os = "linux")]
use std::process::Command;
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
const 宿主探测时限: Duration = Duration::from_secs(1);

/// 宿主操作系统类别，用于统一决策各平台自动语言策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPlatform {
    Linux,
    Windows,
    MacOs,
}

impl HostPlatform {
    /// 返回当前编译目标对应的宿主平台。
    pub const fn current() -> Self {
        #[cfg(target_os = "linux")]
        {
            Self::Linux
        }
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        {
            Self::Linux
        }
    }
}

/// Linux 宿主的图形会话探测来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxSessionProbeSource {
    Logind,
    Unavailable,
}

/// 宿主当前有效 Wayland/X11 图形会话状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxGraphicalSession {
    ActiveWaylandOrX11,
    None,
    Unavailable,
}

/// 自动语言决策依据，便于诊断与真实平台验收核对（不暴露敏感环境值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocaleDecisionReason {
    ExplicitPreference,
    LinuxActiveGraphicalSession,
    LinuxNoGraphicalSession,
    LinuxHostLocaleUnavailable,
    PlatformSystemLocale,
}

/// 与平台探测解耦的自动语言输入，保证跨平台纯决策测试覆盖。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoLocaleInput<'a> {
    pub platform: HostPlatform,
    pub explicit_locale: Option<&'a str>,
    pub linux_session: LinuxGraphicalSession,
    pub linux_host_locale: Option<&'a str>,
    pub platform_system_locale: Option<&'a str>,
}

/// 自动语言统一决策结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoLocaleDecision {
    pub locale: LocaleCode,
    pub reason: LocaleDecisionReason,
    pub followed_system: bool,
}

/// 单条 logind 会话关键字段记录。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogindSessionRecord {
    pub session_type: Option<String>,
    pub state: Option<String>,
    pub active: Option<bool>,
    pub class: Option<String>,
    pub remote: Option<bool>,
}

impl LogindSessionRecord {
    /// 判断该记录是否代表本地宿主的活跃 Wayland/X11 用户会话。
    ///
    /// 远程会话（如 SSH 转发，REMOTE=1）、纯 TTY/无图形类型及非用户会话
    /// （如 greeter/lock-screen/background）均不计为本地有效用户图形会话。
    pub fn is_active_host_graphical_user_session(&self) -> bool {
        if self.remote != Some(false) {
            return false;
        }
        let is_graphical = matches!(self.session_type.as_deref(), Some("wayland" | "x11"));
        if !is_graphical {
            return false;
        }
        let is_user_class = matches!(
            self.class.as_deref(),
            Some("user" | "user-early" | "user-light" | "user-early-light")
        );
        if !is_user_class {
            return false;
        }
        self.active
            .unwrap_or(matches!(self.state.as_deref(), Some("active")))
    }
}

/// 将宿主系统 Locale 标签（支持 POSIX `zh_CN.UTF-8` 与 BCP 47）转换为受支持语言。
///
/// 对于 `C`、`C.UTF-8`、`POSIX` 或空值返回 `None`，以免被误当作可读区域设置。
pub fn parse_system_locale(raw: &str) -> Option<LocaleCode> {
    let trimmed = raw.trim().trim_matches(|ch| ch == '"' || ch == '\'');
    if trimmed.is_empty() {
        return None;
    }
    let without_modifier = trimmed.split('@').next().unwrap_or("");
    let without_encoding = without_modifier.split('.').next().unwrap_or("").trim();
    if without_encoding.is_empty()
        || without_encoding.eq_ignore_ascii_case("C")
        || without_encoding.eq_ignore_ascii_case("POSIX")
    {
        return None;
    }
    let normalized_tag = without_encoding.replace('_', "-");
    try_normalize_locale(&normalized_tag)
}

/// 解析用户显式语言配置；空值或 `auto` / `system` / `follow-system` 视为跟随系统。
pub fn parse_explicit_locale(raw: &str) -> Option<LocaleCode> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("auto")
        || trimmed.eq_ignore_ascii_case("system")
        || trimmed.eq_ignore_ascii_case("follow_system")
        || trimmed.eq_ignore_ascii_case("follow-system")
    {
        return None;
    }
    Some(parse_system_locale(trimmed).unwrap_or(LocaleCode::EnUs))
}

/// 按统一规则计算最终生效语言：
/// 1. 显式设置始终优先；
/// 2. Linux 下仅当宿主存在有效 Wayland/X11 图形会话且宿主系统语言可读时跟随系统，否则回退 en-US；
/// 3. Windows 与 macOS 保持既有跟随系统语言策略，未读取时回退 en-US。
pub fn resolve_auto_locale(input: &AutoLocaleInput<'_>) -> AutoLocaleDecision {
    if let Some(explicit) = input.explicit_locale.and_then(parse_explicit_locale) {
        return AutoLocaleDecision {
            locale: explicit,
            reason: LocaleDecisionReason::ExplicitPreference,
            followed_system: false,
        };
    }

    match input.platform {
        HostPlatform::Linux => {
            if input.linux_session != LinuxGraphicalSession::ActiveWaylandOrX11 {
                return AutoLocaleDecision {
                    locale: LocaleCode::EnUs,
                    reason: LocaleDecisionReason::LinuxNoGraphicalSession,
                    followed_system: false,
                };
            }
            if let Some(host_locale) = input.linux_host_locale.and_then(parse_system_locale) {
                return AutoLocaleDecision {
                    locale: host_locale,
                    reason: LocaleDecisionReason::LinuxActiveGraphicalSession,
                    followed_system: true,
                };
            }
            AutoLocaleDecision {
                locale: LocaleCode::EnUs,
                reason: LocaleDecisionReason::LinuxHostLocaleUnavailable,
                followed_system: false,
            }
        }
        HostPlatform::Windows | HostPlatform::MacOs => {
            let locale = input
                .platform_system_locale
                .and_then(parse_system_locale)
                .unwrap_or(LocaleCode::EnUs);
            AutoLocaleDecision {
                locale,
                reason: LocaleDecisionReason::PlatformSystemLocale,
                followed_system: true,
            }
        }
    }
}

/// 解析 `/run/systemd/sessions/<id>` 或 `loginctl show-session` 的键值行。
pub fn parse_logind_session_kv(content: &str) -> Option<LogindSessionRecord> {
    let mut record = LogindSessionRecord::default();
    let mut saw_any = false;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((raw_key, raw_value)) = line.split_once('=') else {
            continue;
        };
        let key = raw_key.trim().to_ascii_uppercase();
        let value = raw_value.trim().trim_matches(|ch| ch == '"' || ch == '\'');
        match key.as_str() {
            "TYPE" => {
                saw_any = true;
                record.session_type = Some(value.to_ascii_lowercase());
            }
            "STATE" => {
                saw_any = true;
                record.state = Some(value.to_ascii_lowercase());
            }
            "ACTIVE" => {
                saw_any = true;
                record.active = parse_bool_flag(value);
            }
            "CLASS" => {
                saw_any = true;
                record.class = Some(value.to_ascii_lowercase());
            }
            "REMOTE" => {
                saw_any = true;
                record.remote = parse_bool_flag(value);
            }
            _ => {}
        }
    }
    saw_any.then_some(record)
}

/// 根据全部 logind 会话记录判断宿主是否存在至少一个本地有效 Wayland/X11 用户会话。
pub fn classify_logind_sessions(sessions: &[LogindSessionRecord]) -> LinuxGraphicalSession {
    if sessions
        .iter()
        .any(LogindSessionRecord::is_active_host_graphical_user_session)
    {
        LinuxGraphicalSession::ActiveWaylandOrX11
    } else {
        LinuxGraphicalSession::None
    }
}

/// 从宿主系统级语言配置文件内容提取默认 Locale 字符串（LC_ALL > LC_MESSAGES > LANG）。
///
/// 不读取进程环境变量，避免受 SSH 转发 locale 或临时图形环境变量干扰。
pub fn parse_linux_locale_config(content: &str) -> Option<String> {
    linux_locale_assignment(content).filter(|value| parse_system_locale(value).is_some())
}

fn linux_locale_assignment(content: &str) -> Option<String> {
    let mut lc_all = None;
    let mut lc_messages = None;
    let mut lang = None;

    for raw_line in content.lines() {
        let mut line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(stripped) = line.strip_prefix("export ") {
            line = stripped.trim();
        }
        let Some((raw_key, raw_value)) = line.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        let value = raw_value.trim().trim_matches(|ch| ch == '"' || ch == '\'');
        if value.is_empty() {
            continue;
        }
        match key {
            "LC_ALL" => lc_all = Some(value.to_owned()),
            "LC_MESSAGES" => lc_messages = Some(value.to_owned()),
            "LANG" => lang = Some(value.to_owned()),
            _ => {}
        }
    }

    lc_all.or(lc_messages).or(lang)
}

fn parse_bool_flag(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "yes" | "true" => Some(true),
        "0" | "no" | "false" => Some(false),
        _ => None,
    }
}

/// 依据宿主当前真实状态判定生效语言；不启动 GUI、不修改系统 Locale。
pub fn detect_auto_locale(
    explicit_locale: Option<&str>,
    platform_system_locale: Option<&str>,
) -> AutoLocaleDecision {
    if let Some(locale) = explicit_locale.and_then(parse_explicit_locale) {
        return AutoLocaleDecision {
            locale,
            reason: LocaleDecisionReason::ExplicitPreference,
            followed_system: false,
        };
    }
    let platform = HostPlatform::current();
    let (linux_session, linux_host_locale) = match platform {
        HostPlatform::Linux => {
            let (session, _) = probe_linux_graphical_session();
            let host_locale = if session == LinuxGraphicalSession::ActiveWaylandOrX11 {
                read_linux_host_locale()
            } else {
                None
            };
            (session, host_locale)
        }
        HostPlatform::Windows | HostPlatform::MacOs => (LinuxGraphicalSession::Unavailable, None),
    };

    resolve_auto_locale(&AutoLocaleInput {
        platform,
        explicit_locale,
        linux_session,
        linux_host_locale: linux_host_locale.as_deref(),
        platform_system_locale,
    })
}

/// 在 Linux 上优先通过 logind 探测有效图形会话，并兼容无 systemd 环境。
pub fn probe_linux_graphical_session() -> (LinuxGraphicalSession, LinuxSessionProbeSource) {
    #[cfg(target_os = "linux")]
    {
        // loginctl 也支持 elogind；优先读取实时状态而非运行目录中的缓存。
        let 截止 = Instant::now() + 宿主探测时限;
        if let Some(session) = probe_logind_via_loginctl(截止) {
            return (session, LinuxSessionProbeSource::Logind);
        }
        for dir in ["/run/systemd/sessions", "/run/elogind/sessions"] {
            // 实时查询耗尽期限时，磁盘记录的活跃状态可能已过期。
            if Instant::now() >= 截止 {
                break;
            }
            if let Some(session) =
                期限内扫描会话(截止, || probe_logind_sessions_from_dir(Path::new(dir)))
            {
                return (session, LinuxSessionProbeSource::Logind);
            }
        }
        // 显示套接字本身不能证明存在活跃的本地用户图形会话。
        // 没有会话管理器证据时保守回退，不把残留套接字当作会话。
        (
            LinuxGraphicalSession::Unavailable,
            LinuxSessionProbeSource::Unavailable,
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        (
            LinuxGraphicalSession::Unavailable,
            LinuxSessionProbeSource::Unavailable,
        )
    }
}

#[cfg(target_os = "linux")]
fn 期限内扫描会话(
    截止: Instant,
    扫描: impl FnOnce() -> Option<LinuxGraphicalSession>,
) -> Option<LinuxGraphicalSession> {
    let 结果 = 扫描();
    (Instant::now() < 截止).then_some(结果).flatten()
}

#[cfg(any(target_os = "linux", test))]
fn probe_logind_sessions_from_dir(sessions_dir: &Path) -> Option<LinuxGraphicalSession> {
    let entries = std::fs::read_dir(sessions_dir).ok()?;
    let mut saw_unreadable_entry = false;
    for entry_result in entries {
        let Ok(entry) = entry_result else {
            saw_unreadable_entry = true;
            continue;
        };
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        if name.ends_with(".ref") {
            continue;
        }
        let Ok(文件类型) = entry.file_type() else {
            saw_unreadable_entry = true;
            continue;
        };
        if !文件类型.is_file() {
            continue;
        }
        match std::fs::read_to_string(entry.path()) {
            Ok(content) => {
                if parse_logind_session_kv(&content)
                    .is_some_and(|记录| 记录.is_active_host_graphical_user_session())
                {
                    return Some(LinuxGraphicalSession::ActiveWaylandOrX11);
                }
            }
            Err(_) => {
                saw_unreadable_entry = true;
            }
        }
    }
    (!saw_unreadable_entry).then_some(LinuxGraphicalSession::None)
}

#[cfg(target_os = "linux")]
fn probe_logind_via_loginctl(截止: Instant) -> Option<LinuxGraphicalSession> {
    let 登录工具 = 系统探测工具("loginctl")?;
    let 列表 = 执行系统探测(
        系统探测命令(&登录工具, &["--no-pager", "list-sessions", "--no-legend"]),
        截止,
    )?;
    let 列表 = std::str::from_utf8(&列表).ok()?;
    判定在线会话(列表, |会话编号| {
        let 详情 = 执行系统探测(
            系统探测命令(
                &登录工具,
                &[
                    "--no-pager",
                    "show-session",
                    "-p",
                    "Type",
                    "-p",
                    "State",
                    "-p",
                    "Active",
                    "-p",
                    "Class",
                    "-p",
                    "Remote",
                    "--",
                    会话编号,
                ],
            ),
            截止,
        )?;
        parse_logind_session_kv(std::str::from_utf8(&详情).ok()?)
    })
}

#[cfg(any(target_os = "linux", test))]
fn 判定在线会话(
    列表: &str,
    mut 查询详情: impl FnMut(&str) -> Option<LogindSessionRecord>,
) -> Option<LinuxGraphicalSession> {
    let mut 有缺失记录 = false;
    for 会话编号 in 列表.lines().filter_map(|行| 行.split_whitespace().next()) {
        let Some(记录) = 查询详情(会话编号) else {
            有缺失记录 = true;
            continue;
        };
        if 记录.is_active_host_graphical_user_session() {
            return Some(LinuxGraphicalSession::ActiveWaylandOrX11);
        }
        有缺失记录 |= 记录.remote.is_none()
            || 记录.session_type.is_none()
            || 记录.class.is_none()
            || (记录.active.is_none() && 记录.state.is_none());
    }
    (!有缺失记录).then_some(LinuxGraphicalSession::None)
}

#[cfg(target_os = "linux")]
fn 系统探测工具(名称: &str) -> Option<std::path::PathBuf> {
    [
        "/usr/bin",
        "/bin",
        "/run/current-system/sw/bin",
        "/run/current-system/profile/bin",
    ]
    .into_iter()
    .map(|目录| Path::new(目录).join(名称))
    .find(|路径| 路径.is_file())
}

#[cfg(target_os = "linux")]
fn 系统探测命令(工具: &Path, 参数: &[&str]) -> Command {
    let mut 命令 = Command::new(工具);
    命令.args(参数).env_clear().env("LC_ALL", "C");
    命令
}

#[cfg(target_os = "linux")]
fn 执行系统探测(mut 命令: Command, 截止: Instant) -> Option<Vec<u8>> {
    use std::io::{ErrorKind, Read};
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::process::Stdio;

    if Instant::now() >= 截止 {
        return None;
    }
    let (mut 读取端, 写入端) = UnixStream::pair().ok()?;
    读取端.set_nonblocking(true).ok()?;
    let mut 子进程 = 命令
        .stdin(Stdio::null())
        .stdout(OwnedFd::from(写入端))
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Command 持有可供重复 spawn 的输出端；只保留子进程中的写入端，读取侧才能收到 EOF。
    drop(命令);

    // 同时排空标准输出和检查期限，避免子进程因写满缓冲区卡住。
    let 结果 = (|| {
        let mut 输出 = Vec::new();
        let mut 缓冲 = [0; 8192];
        loop {
            let 剩余 = 截止.checked_duration_since(Instant::now())?;
            match 读取端.read(&mut 缓冲) {
                Ok(0) => {
                    if let Some(状态) = 子进程.try_wait().ok()? {
                        return 状态.success().then_some(输出);
                    }
                }
                Ok(长度) => {
                    if 输出.len() + 长度 > 256 * 1024 {
                        return None;
                    }
                    输出.extend_from_slice(&缓冲[..长度]);
                    continue;
                }
                Err(错误) if 错误.kind() == ErrorKind::Interrupted => continue,
                Err(错误) if 错误.kind() == ErrorKind::WouldBlock => {}
                Err(_) => return None,
            }
            std::thread::sleep(剩余.min(Duration::from_millis(5)));
        }
    })();
    if 结果.is_none() {
        let _ = 子进程.kill();
        let _ = 子进程.wait();
    }
    结果
}

/// 按发行版标准顺序读取宿主系统默认 Locale，不读取进程环境变量。
#[cfg(target_os = "linux")]
fn read_linux_host_locale() -> Option<String> {
    read_linux_host_locale_from_paths(&[
        Path::new("/etc/locale.conf"),
        Path::new("/etc/default/locale"),
        Path::new("/etc/sysconfig/i18n"),
        Path::new("/etc/env.d/02locale"),
    ])
    .or_else(read_locale_via_localectl)
}

#[cfg(any(target_os = "linux", test))]
fn read_linux_host_locale_from_paths(paths: &[&Path]) -> Option<String> {
    for path in paths {
        if let Ok(content) = std::fs::read_to_string(path)
            && let Some(locale) = linux_locale_assignment(&content)
        {
            return Some(locale);
        }
    }
    None
}

#[cfg(not(target_os = "linux"))]
fn read_linux_host_locale() -> Option<String> {
    None
}

#[cfg(target_os = "linux")]
fn read_locale_via_localectl() -> Option<String> {
    let 输出 = 执行系统探测(
        系统探测命令(&系统探测工具("localectl")?, &["--no-pager", "status"]),
        Instant::now() + 宿主探测时限,
    )?;
    let text = std::str::from_utf8(&输出).ok()?;
    let mut cleaned = String::new();
    for line in text.lines() {
        let trimmed = line.trim();
        let entry = trimmed
            .strip_prefix("System Locale:")
            .map(str::trim)
            .unwrap_or(trimmed);
        if entry.starts_with("LANG=")
            || entry.starts_with("LC_ALL=")
            || entry.starts_with("LC_MESSAGES=")
        {
            cleaned.push_str(entry);
            cleaned.push('\n');
        }
    }
    parse_linux_locale_config(&cleaned)
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    #[test]
    fn 会话扫描超过期限时丢弃结果() {
        use super::{LinuxGraphicalSession, 期限内扫描会话};
        use std::time::{Duration, Instant};

        let 截止 = Instant::now() + Duration::from_millis(20);
        let 结果 = 期限内扫描会话(截止, || {
            std::thread::sleep(Duration::from_millis(30));
            Some(LinuxGraphicalSession::ActiveWaylandOrX11)
        });
        assert_eq!(结果, None);
        assert_eq!(
            期限内扫描会话(Instant::now() + Duration::from_secs(1), || {
                Some(LinuxGraphicalSession::ActiveWaylandOrX11)
            }),
            Some(LinuxGraphicalSession::ActiveWaylandOrX11)
        );
    }

    use super::*;

    #[test]
    fn 轻量本地用户会话可以是活跃图形会话() {
        for 类型 in ["wayland", "x11"] {
            for 类别 in ["user-light", "user-early-light"] {
                let 会话 = parse_logind_session_kv(&format!(
                    "TYPE={类型}\nACTIVE=yes\nCLASS={类别}\nREMOTE=no\n"
                ))
                .unwrap();
                assert!(会话.is_active_host_graphical_user_session());
            }
        }
    }

    #[test]
    fn 在线会话详情不完整时保留回退机会并在确认图形会话后停止查询() {
        let 终端 = parse_logind_session_kv("TYPE=tty\nACTIVE=yes\nCLASS=user\nREMOTE=no\n");
        let 图形 = parse_logind_session_kv("TYPE=x11\nACTIVE=yes\nCLASS=user\nREMOTE=no\n");
        let 不完整 = parse_logind_session_kv("TYPE=x11\nACTIVE=yes\nCLASS=user\n");
        assert_eq!(
            判定在线会话("1\n2", |编号| match 编号 {
                "1" => 终端.clone(),
                "2" => 不完整.clone(),
                _ => unreachable!(),
            }),
            None
        );
        assert_eq!(
            判定在线会话("1\n", |_| 终端.clone()),
            Some(LinuxGraphicalSession::None)
        );
        assert_eq!(
            判定在线会话("1\n2\n3\n", |编号| match 编号 {
                "1" => None,
                "2" => 图形.clone(),
                _ => panic!("已确认图形会话，不应继续查询"),
            }),
            Some(LinuxGraphicalSession::ActiveWaylandOrX11)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn 系统探测排空输出并在到期时回收子进程() {
        let 期限 = Duration::from_secs(5);
        let 测试程序 = std::env::current_exe().unwrap();
        let 构造夹具 = |运行模式: &str| {
            let mut 命令 = Command::new(&测试程序);
            命令.env("TWINNY_LOCALE_PROBE_FIXTURE", 运行模式).args([
                "--exact",
                "linux_locale::tests::系统探测子进程夹具",
                "--ignored",
                "--nocapture",
            ]);
            命令
        };
        let 输出 = 执行系统探测(构造夹具("ready"), Instant::now() + 期限).unwrap();
        assert!(
            std::str::from_utf8(&输出)
                .unwrap()
                .contains("探测子进程已启动")
        );
        let 开始 = Instant::now();
        let 限时 = Duration::from_millis(100);
        assert_eq!(执行系统探测(构造夹具("wait"), 开始 + 限时), None);
        assert!((限时..期限).contains(&开始.elapsed()));
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "由探测回归测试作为隔离子进程启动"]
    fn 系统探测子进程夹具() {
        println!("探测子进程已启动");
        if std::env::var("TWINNY_LOCALE_PROBE_FIXTURE").as_deref() == Ok("wait") {
            std::thread::sleep(Duration::from_secs(30));
        }
    }

    #[test]
    fn explicit_locale_overrides_headless_and_graphical_sessions() {
        let decision = resolve_auto_locale(&AutoLocaleInput {
            platform: HostPlatform::Linux,
            explicit_locale: Some("zh-CN"),
            linux_session: LinuxGraphicalSession::None,
            linux_host_locale: Some("en_US.UTF-8"),
            platform_system_locale: None,
        });
        assert_eq!(decision.locale, LocaleCode::ZhCn);
        assert_eq!(decision.reason, LocaleDecisionReason::ExplicitPreference);
        assert!(!decision.followed_system);
    }

    #[test]
    fn linux_with_active_wayland_or_x11_uses_host_locale_for_gui_ssh_tty_and_daemon() {
        let sessions = vec![
            parse_logind_session_kv("TYPE=tty\nSTATE=active\nACTIVE=1\nCLASS=user\nREMOTE=1\n")
                .unwrap(),
            parse_logind_session_kv("TYPE=wayland\nSTATE=active\nACTIVE=1\nCLASS=user\nREMOTE=0\n")
                .unwrap(),
        ];
        assert_eq!(
            classify_logind_sessions(&sessions),
            LinuxGraphicalSession::ActiveWaylandOrX11
        );

        let host_locale = parse_linux_locale_config("# comment\nLANG=\"zh_CN.UTF-8\"\n").unwrap();
        let decision = resolve_auto_locale(&AutoLocaleInput {
            platform: HostPlatform::Linux,
            explicit_locale: Some("auto"),
            linux_session: classify_logind_sessions(&sessions),
            linux_host_locale: Some(&host_locale),
            platform_system_locale: Some("en-US"),
        });
        assert_eq!(decision.locale, LocaleCode::ZhCn);
        assert_eq!(
            decision.reason,
            LocaleDecisionReason::LinuxActiveGraphicalSession
        );
        assert!(decision.followed_system);
    }

    #[test]
    fn linux_without_graphical_session_including_ssh_or_headless_falls_back_to_en_us() {
        // SSH 会话即便 REMOTE=1 或进程携带 DISPLAY，也不可视为宿主本地有效图形会话。
        let ssh_and_tty_only = vec![
            parse_logind_session_kv("TYPE=x11\nSTATE=active\nACTIVE=1\nCLASS=user\nREMOTE=1\n")
                .unwrap(),
            parse_logind_session_kv("TYPE=tty\nSTATE=active\nACTIVE=1\nCLASS=user\nREMOTE=0\n")
                .unwrap(),
            parse_logind_session_kv(
                "TYPE=wayland\nSTATE=active\nACTIVE=1\nCLASS=greeter\nREMOTE=0\n",
            )
            .unwrap(),
        ];
        assert_eq!(
            classify_logind_sessions(&ssh_and_tty_only),
            LinuxGraphicalSession::None
        );

        let decision = resolve_auto_locale(&AutoLocaleInput {
            platform: HostPlatform::Linux,
            explicit_locale: None,
            linux_session: classify_logind_sessions(&ssh_and_tty_only),
            linux_host_locale: Some("zh_CN.UTF-8"),
            platform_system_locale: None,
        });
        assert_eq!(decision.locale, LocaleCode::EnUs);
        assert_eq!(
            decision.reason,
            LocaleDecisionReason::LinuxNoGraphicalSession
        );
        assert!(!decision.followed_system);
    }

    #[test]
    fn linux_falls_back_to_en_us_when_host_locale_is_c_or_unreadable() {
        assert_eq!(parse_linux_locale_config("LANG=C.UTF-8\n"), None);
        assert_eq!(
            parse_linux_locale_config("LC_ALL=POSIX\nLANG=zh_CN.UTF-8\n"),
            None
        );
        assert_eq!(
            parse_linux_locale_config("LC_MESSAGES=zh_HK.UTF-8\nLANG=zh_CN.UTF-8\n"),
            Some("zh_HK.UTF-8".into())
        );
        let decision = resolve_auto_locale(&AutoLocaleInput {
            platform: HostPlatform::Linux,
            explicit_locale: None,
            linux_session: LinuxGraphicalSession::ActiveWaylandOrX11,
            linux_host_locale: None,
            platform_system_locale: None,
        });
        assert_eq!(decision.locale, LocaleCode::EnUs);
        assert_eq!(
            decision.reason,
            LocaleDecisionReason::LinuxHostLocaleUnavailable
        );
    }

    #[test]
    fn unsupported_host_locale_is_not_reported_as_following_the_system() {
        let mut input = AutoLocaleInput {
            platform: HostPlatform::Linux,
            explicit_locale: None,
            linux_session: LinuxGraphicalSession::ActiveWaylandOrX11,
            linux_host_locale: Some("fr_FR.UTF-8"),
            platform_system_locale: None,
        };
        let fallback = resolve_auto_locale(&input);
        assert_eq!(fallback.locale, LocaleCode::EnUs);
        assert_eq!(
            fallback.reason,
            LocaleDecisionReason::LinuxHostLocaleUnavailable
        );
        assert!(!fallback.followed_system);

        input.linux_host_locale = Some("en_US.UTF-8");
        assert!(resolve_auto_locale(&input).followed_system);
    }

    #[test]
    fn windows_and_macos_keep_existing_system_locale_strategy() {
        for platform in [HostPlatform::Windows, HostPlatform::MacOs] {
            let decision = resolve_auto_locale(&AutoLocaleInput {
                platform,
                explicit_locale: None,
                linux_session: LinuxGraphicalSession::None,
                linux_host_locale: None,
                platform_system_locale: Some("zh_HK.UTF-8"),
            });
            assert_eq!(decision.locale, LocaleCode::ZhHk);
            assert_eq!(decision.reason, LocaleDecisionReason::PlatformSystemLocale);
            assert!(decision.followed_system);
        }
    }

    #[test]
    fn reads_logind_session_files_from_directory_without_using_display_env() {
        let suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "twinny-logind-sessions-{}-{}",
            std::process::id(),
            suffix
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("1"),
            "UID=1000\nTYPE=tty\nSTATE=active\nACTIVE=1\nCLASS=user\nREMOTE=0\n",
        )
        .unwrap();
        std::fs::write(
            root.join("2"),
            "UID=1000\nTYPE=x11\nSTATE=active\nACTIVE=1\nCLASS=user\nREMOTE=0\n",
        )
        .unwrap();
        std::fs::write(root.join("2.ref"), "binary").unwrap();

        let detected = probe_logind_sessions_from_dir(&root);
        assert_eq!(detected, Some(LinuxGraphicalSession::ActiveWaylandOrX11));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn host_locale_file_fallback_and_unreadable_sessions() {
        let suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "twinny-locale-files-{}-{}",
            std::process::id(),
            suffix
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let locale_conf = root.join("locale.conf");
        let default_locale = root.join("default_locale");
        std::fs::write(&locale_conf, "# empty\n").unwrap();
        std::fs::write(&default_locale, "LANG=\"zh_CN.UTF-8\"\n").unwrap();
        assert_eq!(
            read_linux_host_locale_from_paths(&[&locale_conf, &default_locale]),
            Some("zh_CN.UTF-8".into())
        );

        std::fs::write(&locale_conf, "LANG=fr_FR.UTF-8\n").unwrap();
        assert_eq!(
            read_linux_host_locale_from_paths(&[&locale_conf, &default_locale]),
            Some("fr_FR.UTF-8".into())
        );

        let sessions_dir = root.join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        std::fs::write(sessions_dir.join("broken"), [0xff_u8, 0xfe_u8]).unwrap();
        assert_eq!(probe_logind_sessions_from_dir(&sessions_dir), None);
        std::fs::write(
            sessions_dir.join("tty"),
            "TYPE=tty\nACTIVE=1\nCLASS=user\nREMOTE=0\n",
        )
        .unwrap();
        assert_eq!(probe_logind_sessions_from_dir(&sessions_dir), None);

        let _ = std::fs::remove_dir_all(&root);
    }
}
