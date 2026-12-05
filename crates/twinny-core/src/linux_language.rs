use std::path::{Path, PathBuf};
pub use twinny_i18n::LocaleCode;
use twinny_i18n::normalize_locale;

#[derive(Default)]
struct 会话环境 {
    wayland_display: Option<String>,
    runtime_dir: Option<String>,
    display: Option<String>,
    lc_all: Option<String>,
    lc_messages: Option<String>,
    lang: Option<String>,
}

fn 非空(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

fn 决定语言(
    显式语言: Option<LocaleCode>,
    环境: &会话环境,
    可连接: impl Fn(&Path) -> bool,
    可连接本地端口: impl Fn(u16) -> bool,
) -> LocaleCode {
    if let Some(语言) = 显式语言 {
        return 语言;
    }
    let wayland = 非空(环境.wayland_display.as_deref()).and_then(|名称| {
        let 路径 = Path::new(名称);
        if 路径.is_absolute() {
            Some(路径.to_owned())
        } else {
            非空(环境.runtime_dir.as_deref()).map(|目录| Path::new(目录).join(路径))
        }
    });
    let 图形会话 = wayland.as_deref().is_some_and(&可连接)
        || 非空(环境.display.as_deref()).is_some_and(|display| {
            let Some((主机, 显示号)) = display.rsplit_once(':') else {
                return false;
            };
            let Ok(显示号) = 显示号.split('.').next().unwrap_or("").parse::<u16>() else {
                return false;
            };
            match 主机 {
                "" | "unix" => 可连接(&PathBuf::from(format!("/tmp/.X11-unix/X{显示号}"))),
                "localhost" | "127.0.0.1" => 显示号.checked_add(6000).is_some_and(&可连接本地端口),
                _ => false,
            }
        });
    if !图形会话 {
        return LocaleCode::EnUs;
    }
    let locale = 非空(环境.lc_all.as_deref())
        .or_else(|| 非空(环境.lc_messages.as_deref()))
        .or_else(|| 非空(环境.lang.as_deref()))
        .unwrap_or("C");
    // POSIX 编码后缀不影响语言；未知 modifier 不能安全地忽略文字体系。
    if locale.contains('@') {
        return LocaleCode::EnUs;
    }
    normalize_locale(&locale.split('.').next().unwrap_or("").replace('_', "-"))
}

/// Linux 语言选择。显式设置优先；无法连接图形会话时使用英语。
#[cfg(target_os = "linux")]
pub fn 选择语言(显式语言: Option<LocaleCode>) -> LocaleCode {
    use std::net::{Ipv4Addr, SocketAddr, TcpStream};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;
    let 环境 = 会话环境 {
        wayland_display: std::env::var("WAYLAND_DISPLAY").ok(),
        runtime_dir: std::env::var("XDG_RUNTIME_DIR").ok(),
        display: std::env::var("DISPLAY").ok(),
        lc_all: std::env::var("LC_ALL").ok(),
        lc_messages: std::env::var("LC_MESSAGES").ok(),
        lang: std::env::var("LANG").ok(),
    };
    决定语言(
        显式语言,
        &环境,
        |路径| UnixStream::connect(路径).is_ok(),
        |端口| {
            TcpStream::connect_timeout(
                &SocketAddr::from((Ipv4Addr::LOCALHOST, 端口)),
                Duration::from_millis(100),
            )
            .is_ok()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 显式设置优先且不探测会话() {
        let 环境 = 会话环境::default();
        assert_eq!(
            决定语言(
                Some(LocaleCode::ZhCn),
                &环境,
                |_| panic!("不应探测"),
                |_| panic!("不应探测")
            ),
            LocaleCode::ZhCn
        );
    }

    #[test]
    fn 无有效会话或陈旧显示变量回退英语() {
        let 环境 = 会话环境 {
            display: Some(":0".into()),
            lang: Some("zh_CN.UTF-8".into()),
            ..Default::default()
        };
        assert_eq!(
            决定语言(None, &环境, |_| false, |_| false),
            LocaleCode::EnUs
        );
        assert_eq!(
            决定语言(
                None,
                &会话环境 {
                    display: None,
                    ..环境
                },
                |_| false,
                |_| false
            ),
            LocaleCode::EnUs
        );
    }

    #[test]
    fn wayland及x11会话遵循系统语言和locale优先级() {
        let 环境 = 会话环境 {
            wayland_display: Some("wayland-0".into()),
            runtime_dir: Some("/run/user/1000".into()),
            display: Some(":1.0".into()),
            lang: Some("en_GB.UTF-8".into()),
            lc_messages: Some("zh_TW.UTF-8".into()),
            lc_all: Some("zh_CN.UTF-8".into()),
        };
        assert_eq!(
            决定语言(
                None,
                &环境,
                |p| p == Path::new("/run/user/1000/wayland-0"),
                |_| false
            ),
            LocaleCode::ZhCn
        );
        let 环境 = 会话环境 {
            lc_all: None,
            ..环境
        };
        assert_eq!(
            决定语言(
                None,
                &环境,
                |p| p == Path::new("/tmp/.X11-unix/X1"),
                |_| false
            ),
            LocaleCode::ZhTw
        );
        let 环境 = 会话环境 {
            display: Some("localhost:10.0".into()),
            lc_messages: None,
            ..环境
        };
        assert_eq!(
            决定语言(None, &环境, |_| false, |port| port == 6010),
            LocaleCode::EnGb
        );
    }

    #[test]
    fn 不支持的语言及modifier回退英语() {
        let 环境 = 会话环境 {
            display: Some(":0".into()),
            lang: Some("zh_CN.UTF-8@unknown".into()),
            ..Default::default()
        };
        assert_eq!(决定语言(None, &环境, |_| true, |_| false), LocaleCode::EnUs);
        let 环境 = 会话环境 {
            lang: Some("fr_FR.UTF-8".into()),
            ..环境
        };
        assert_eq!(决定语言(None, &环境, |_| true, |_| false), LocaleCode::EnUs);
    }
}
