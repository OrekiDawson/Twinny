pub use twinny_i18n::LocaleCode;
use twinny_i18n::normalize_locale;

// logind 会话类型和状态来自机器而非当前进程的终端环境。
fn 是图形会话(属性: &str) -> bool {
    let mut 类型 = None;
    let mut 状态 = None;
    for 行 in 属性.lines() {
        match 行.split_once('=') {
            Some(("Type", 值)) => 类型 = Some(值.trim()),
            Some(("State", 值)) => 状态 = Some(值.trim()),
            _ => {}
        }
    }
    matches!(类型, Some("wayland" | "x11")) && matches!(状态, Some("active" | "online"))
}

fn 读取系统语言(内容: &str) -> Option<String> {
    let mut 值 = [None, None, None];
    for 行 in 内容.lines() {
        let 行 = 行.trim().strip_prefix("export ").unwrap_or(行.trim());
        let Some((键, 原值)) = 行.split_once('=') else {
            continue;
        };
        let 位置 = match 键.trim() {
            "LC_ALL" => 0,
            "LC_MESSAGES" => 1,
            "LANG" => 2,
            _ => continue,
        };
        let 原值 = 原值.trim();
        let 原值 = 原值
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| 原值.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            .unwrap_or(原值);
        if !原值.is_empty() {
            值[位置] = Some(原值.to_owned());
        }
    }
    值.into_iter().flatten().next()
}

fn 存在图形会话(logind: impl FnOnce() -> bool, 端点: impl FnOnce() -> bool) -> bool {
    logind() || 端点()
}

fn 决定语言(
    显式语言: Option<LocaleCode>,
    图形会话: impl FnOnce() -> bool,
    系统语言: impl FnOnce() -> Option<String>,
) -> LocaleCode {
    if let Some(语言) = 显式语言 {
        return 语言;
    }
    if !图形会话() {
        return LocaleCode::EnUs;
    }
    let locale = 系统语言().unwrap_or_default();
    // POSIX 编码后缀不影响语言；未知 modifier 不能安全地忽略文字体系。
    if locale.contains('@') {
        return LocaleCode::EnUs;
    }
    normalize_locale(&locale.split('.').next().unwrap_or("").replace('_', "-"))
}

#[cfg(target_os = "linux")]
fn logind存在图形会话() -> bool {
    use std::process::{Command, Stdio};
    let 运行 = |参数: &[&str]| {
        Command::new("loginctl")
            .args(参数)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|结果| 结果.status.success())
            .and_then(|结果| String::from_utf8(结果.stdout).ok())
    };
    let Some(会话列表) = 运行(&["list-sessions", "--no-legend", "--no-pager"]) else {
        return false;
    };
    会话列表
        .lines()
        .filter_map(|行| 行.split_whitespace().next())
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()))
        .any(|id| {
            运行(&[
                "show-session",
                id,
                "--property=Type",
                "--property=State",
                "--no-pager",
            ])
            .is_some_and(|属性| 是图形会话(&属性))
        })
}

#[cfg(target_os = "linux")]
fn 本地图形端点可连接() -> bool {
    use std::fs;
    use std::os::unix::net::UnixStream;
    use std::path::Path;
    fn 目录包含可连接端点(目录: &Path, 前缀: &str) -> bool {
        fs::read_dir(目录)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .any(|项| {
                项.file_name()
                    .to_str()
                    .is_some_and(|名称| 名称.starts_with(前缀))
                    && UnixStream::connect(项.path()).is_ok()
            })
    }
    // 没有 logind 时检查宿主端点，不依赖调用进程的 DISPLAY。
    if 目录包含可连接端点(Path::new("/tmp/.X11-unix"), "X") {
        return true;
    }
    if fs::read_dir("/run/user")
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .any(|项| 目录包含可连接端点(&项.path(), "wayland-"))
    {
        return true;
    }
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|名称| {
        let 名称 = Path::new(&名称);
        if 名称.is_absolute() {
            UnixStream::connect(名称).is_ok()
        } else {
            std::env::var_os("XDG_RUNTIME_DIR")
                .is_some_and(|目录| UnixStream::connect(Path::new(&目录).join(名称)).is_ok())
        }
    })
}

#[cfg(target_os = "linux")]
fn 系统语言() -> Option<String> {
    for 路径 in ["/etc/locale.conf", "/etc/default/locale"] {
        if let Some(语言) = std::fs::read_to_string(路径)
            .ok()
            .and_then(|内容| 读取系统语言(&内容))
        {
            return Some(语言);
        }
    }
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|键| std::env::var(键).ok())
        .find(|值| !值.is_empty())
}

/// 按宿主图形会话选择 Linux 语言，调用入口和终端类型不影响判断。
#[cfg(target_os = "linux")]
pub fn 选择语言(显式语言: Option<LocaleCode>) -> LocaleCode {
    决定语言(
        显式语言,
        || 存在图形会话(logind存在图形会话, 本地图形端点可连接),
        系统语言,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 显式设置优先且不探测会话或系统语言() {
        assert_eq!(
            决定语言(
                Some(LocaleCode::ZhCn),
                || panic!("不应探测"),
                || panic!("不应读取")
            ),
            LocaleCode::ZhCn
        );
    }

    #[test]
    fn 宿主图形会话不依赖调用进程的显示变量或终端() {
        for 属性 in ["Type=wayland\nState=active\n", "Type=x11\nState=online\n"] {
            assert_eq!(
                决定语言(None, || 是图形会话(属性), || Some("zh_CN.UTF-8".into())),
                LocaleCode::ZhCn
            );
        }
        assert_eq!(
            决定语言(None, || true, || Some("zh_TW.UTF-8".into())),
            LocaleCode::ZhTw
        );
    }

    #[test]
    fn 无logind时使用宿主端点回退() {
        assert!(存在图形会话(|| false, || true));
        assert!(!存在图形会话(|| false, || false));
        assert!(存在图形会话(|| true, || panic!("已有系统会话证据")));
    }

    #[test]
    fn 无图形会话时回退且不读取系统语言() {
        for 属性 in [
            "Type=tty\nState=active",
            "Type=wayland\nState=closing",
            "Type=x11\nState=closing",
            "",
        ] {
            assert_eq!(
                决定语言(None, || 是图形会话(属性), || panic!("不应读取")),
                LocaleCode::EnUs
            );
        }
    }

    #[test]
    fn 解析系统配置并按locale优先级选择() {
        assert_eq!(
            读取系统语言(
                "LANG=en_GB.UTF-8\nexport LC_MESSAGES='zh_TW.UTF-8'\nLC_ALL=\"zh_CN.UTF-8\"\n"
            ),
            Some("zh_CN.UTF-8".into())
        );
        assert_eq!(
            读取系统语言("# LANG=zh_CN\nLANG=en_GB.UTF-8\n"),
            Some("en_GB.UTF-8".into())
        );
        assert_eq!(读取系统语言("LANG=\"\"\n"), None);
    }

    #[test]
    fn 不支持的语言及modifier回退英语() {
        for locale in ["zh_CN.UTF-8@unknown", "fr_FR.UTF-8", "C"] {
            assert_eq!(
                决定语言(None, || true, || Some(locale.into())),
                LocaleCode::EnUs
            );
        }
    }
}
