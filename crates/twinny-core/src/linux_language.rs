use icu_locale_core::Locale;
pub use twinny_i18n::LocaleCode;
use twinny_i18n::normalize_locale;

/// 图形状态只表达现有证据；查询失败或未登记的会话不能证明宿主无 GUI。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum 图形会话状态 {
    未探测,
    已登记,
    未确认,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct 语言决策 {
    pub 语言: LocaleCode,
    pub 图形会话: 图形会话状态,
}

fn 是图形会话(属性: &str) -> Option<bool> {
    let mut 类型 = None;
    let mut 状态 = None;
    for 行 in 属性.lines() {
        match 行.split_once('=') {
            Some(("Type", 值)) => 类型 = Some(值.trim()),
            Some(("State", 值)) => 状态 = Some(值.trim()),
            _ => {}
        }
    }
    match (类型?, 状态?) {
        ("wayland" | "x11", "active" | "online") => Some(true),
        (
            "wayland" | "x11" | "tty" | "web" | "unspecified" | "mir",
            "active" | "online" | "closing",
        ) => Some(false),
        _ => None,
    }
}

#[derive(Default, Debug)]
struct 语言环境 {
    language: Option<String>,
    lc_all: Option<String>,
    lc_messages: Option<String>,
    lang: Option<String>,
}

impl 语言环境 {
    fn 配置值(&mut self, 键: &str, 值: &str, 允许lc_all: bool) {
        let 目标 = match 键 {
            "LANGUAGE" => &mut self.language,
            "LC_ALL" if 允许lc_all => &mut self.lc_all,
            "LC_MESSAGES" => &mut self.lc_messages,
            "LANG" => &mut self.lang,
            _ => return,
        };
        *目标 = (!值.is_empty()).then(|| 值.to_owned());
    }

    fn 系统配置(内容: &str, 允许lc_all: bool) -> Self {
        let mut 环境 = Self::default();
        for 行 in 内容.lines() {
            let 行 = 行.trim();
            if 行.starts_with('#') {
                continue;
            }
            let 行 = 行.strip_prefix("export ").unwrap_or(行);
            let Some((键, 值)) = 行.split_once('=') else {
                continue;
            };
            let 值 = 值.trim();
            let 值 = 值
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .or_else(|| 值.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
                .unwrap_or(值);
            环境.配置值(键.trim(), 值, 允许lc_all);
        }
        环境
    }

    // 默认配置填补环境缺省，不覆盖当前服务或用户显式提供的环境。
    fn 合并默认值(&mut self, 默认: Self) {
        if self.language.is_none() {
            self.language = 默认.language;
        }
        if self.lc_all.is_none() {
            self.lc_all = 默认.lc_all;
        }
        if self.lc_messages.is_none() {
            self.lc_messages = 默认.lc_messages;
        }
        if self.lang.is_none() {
            self.lang = 默认.lang;
        }
    }
}

fn 解析locale(原值: &str) -> Option<LocaleCode> {
    let (主体, modifier) = 原值
        .split_once('@')
        .map_or((原值, None), |(a, b)| (a, Some(b)));
    let 主体 = 主体.split('.').next()?.replace('_', "-");
    if 主体 == "C" || 主体 == "POSIX" {
        return Some(LocaleCode::EnUs);
    }
    let mut 分段 = 主体.split('-');
    let 语言 = 分段.next()?;
    let 附加文字 = match modifier {
        None | Some("euro") => None,
        Some("latin") => Some("Latn"),
        Some("cyrillic") => Some("Cyrl"),
        Some("hans") => Some("Hans"),
        Some("hant") => Some("Hant"),
        _ => return None,
    };
    let 标签 = if let Some(文字) = 附加文字 {
        let 剩余 = 分段.collect::<Vec<_>>().join("-");
        if 剩余.is_empty() {
            format!("{语言}-{文字}")
        } else {
            format!("{语言}-{文字}-{剩余}")
        }
    } else if 主体 == "ja" {
        "ja-JP".to_owned()
    } else if 主体 == "ko" {
        "ko-KR".to_owned()
    } else {
        主体.clone()
    };
    let 已解析 = Locale::try_from_str(&标签).ok()?;
    let 文字 = 已解析.id.script.as_ref().map(|s| s.as_str());
    let 结果 = normalize_locale(&标签);
    // 规范化 API 用 en-US 表示未知输入，避免把不支持的首选项当作英语。
    if 结果 == LocaleCode::EnUs && (语言 != "en" || !matches!(文字, None | Some("Latn"))) {
        None
    } else {
        Some(结果)
    }
}

fn 本地化语言(环境: &语言环境) -> LocaleCode {
    let locale = 环境
        .lc_all
        .as_deref()
        .filter(|v| !v.is_empty())
        .or_else(|| 环境.lc_messages.as_deref().filter(|v| !v.is_empty()))
        .or_else(|| 环境.lang.as_deref().filter(|v| !v.is_empty()))
        .unwrap_or("C");
    if matches!(locale, "C" | "POSIX") {
        return LocaleCode::EnUs;
    }
    if let Some(列表) = 环境.language.as_deref() {
        for 候选 in 列表.split(':').filter(|v| !v.is_empty()) {
            if let Some(语言) = 解析locale(候选) {
                return 语言;
            }
        }
    }
    解析locale(locale).unwrap_or(LocaleCode::EnUs)
}

fn 决定语言(
    显式: Option<LocaleCode>,
    图形会话: impl FnOnce() -> 图形会话状态,
    环境: impl FnOnce() -> 语言环境,
) -> 语言决策 {
    if let Some(语言) = 显式 {
        return 语言决策 {
            语言,
            图形会话: 图形会话状态::未探测,
        };
    }
    let 状态 = 图形会话();
    let 语言 = if 状态 == 图形会话状态::已登记 {
        本地化语言(&环境())
    } else {
        LocaleCode::EnUs
    };
    语言决策 {
        语言,
        图形会话: 状态,
    }
}

fn 检查会话列表(
    列表: Option<&str>,
    读取: impl Fn(&str) -> Option<String>,
) -> 图形会话状态 {
    if let Some(列表) = 列表 {
        for id in 列表
            .lines()
            .filter_map(|行| 行.split_whitespace().next())
            .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            if 读取(id).as_deref().and_then(是图形会话) == Some(true) {
                return 图形会话状态::已登记;
            }
        }
    }
    // 未登记的 startx、无 systemd 会话或读取失败均不能证明宿主没有 GUI。
    图形会话状态::未确认
}

#[cfg(target_os = "linux")]
fn 检查图形会话() -> 图形会话状态 {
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
    let 列表 = 运行(&["list-sessions", "--no-legend", "--no-pager"]);
    检查会话列表(列表.as_deref(), |id| {
        运行(&[
            "show-session",
            id,
            "--property=Type",
            "--property=State",
            "--no-pager",
        ])
    })
}

#[cfg(target_os = "linux")]
fn 当前环境() -> 语言环境 {
    let mut 环境 = 语言环境::default();
    for 键 in ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(值) = std::env::var(键) {
            环境.配置值(键, &值, true);
        }
    }
    for (路径, 允许lc_all) in [("/etc/locale.conf", false), ("/etc/default/locale", true)] {
        if let Ok(内容) = std::fs::read_to_string(路径) {
            环境.合并默认值(语言环境::系统配置(&内容, 允许lc_all));
            break;
        }
    }
    环境
}

/// 不确定宿主 GUI 状态时回退英语，并在结果中向调用方明确暴露未确认状态。
#[cfg(target_os = "linux")]
pub fn 选择语言(显式: Option<LocaleCode>) -> 语言决策 {
    决定语言(显式, 检查图形会话, 当前环境)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 会话状态遵守logind类型和状态() {
        for 状态 in ["active", "online"] {
            for 类型 in ["x11", "wayland"] {
                assert_eq!(
                    是图形会话(&format!("Type={类型}\nState={状态}\n")),
                    Some(true)
                );
            }
        }
        for 属性 in [
            "Type=x11\nState=closing",
            "Type=tty\nState=active",
            "Type=mir\nState=online",
        ] {
            assert_eq!(是图形会话(属性), Some(false));
        }
        for 属性 in [
            "",
            "Type=x11",
            "Type=x11\nState=unexpected",
            "Type=new\nState=active",
        ] {
            assert_eq!(是图形会话(属性), None);
        }
    }

    #[test]
    fn 查询失败或非图形会话不能伪装成已确认图形会话() {
        assert_eq!(检查会话列表(None, |_| panic!()), 图形会话状态::未确认);
        assert_eq!(
            检查会话列表(Some("1 1000 user\n2 1001 user\n"), |_| None),
            图形会话状态::未确认
        );
        assert_eq!(
            检查会话列表(Some("1 1000 user\n"), |_| Some(
                "Type=x11\nState=closing".into()
            )),
            图形会话状态::未确认
        );
        assert_eq!(
            检查会话列表(Some("1 1000 user\n2 1001 user\n"), |id| if id == "2" {
                Some("Type=wayland\nState=online".into())
            } else {
                None
            }),
            图形会话状态::已登记
        );
    }

    #[test]
    fn 显式优先且未知图形状态明确返回() {
        assert_eq!(
            决定语言(Some(LocaleCode::ZhCn), || panic!(), || panic!()),
            语言决策 {
                语言: LocaleCode::ZhCn,
                图形会话: 图形会话状态::未探测
            }
        );
        assert_eq!(
            决定语言(None, || 图形会话状态::未确认, || panic!()),
            语言决策 {
                语言: LocaleCode::EnUs,
                图形会话: 图形会话状态::未确认
            }
        );
        assert_eq!(
            决定语言(
                None,
                || 图形会话状态::已登记,
                || 语言环境 {
                    lang: Some("zh_CN.UTF-8".into()),
                    ..Default::default()
                }
            )
            .语言,
            LocaleCode::ZhCn
        );
    }

    #[test]
    fn gettext语言列表及c语言语义() {
        let mut 环境 = 语言环境 {
            lang: Some("en_US.UTF-8".into()),
            language: Some("fr_FR:zh_TW:zh_CN".into()),
            ..Default::default()
        };
        assert_eq!(本地化语言(&环境), LocaleCode::ZhTw);
        环境.lc_all = Some("C".into());
        assert_eq!(本地化语言(&环境), LocaleCode::EnUs);
        环境.lc_all = None;
        环境.language = Some("fr_FR:en_GB:zh_CN".into());
        assert_eq!(本地化语言(&环境), LocaleCode::EnGb);
        环境.language = Some("fr_FR:unknown".into());
        环境.lc_messages = Some("zh_CN.UTF-8".into());
        assert_eq!(本地化语言(&环境), LocaleCode::ZhCn);
    }

    #[test]
    fn modifier及编码保留文字体系() {
        assert_eq!(解析locale("zh_CN.UTF-8@hant"), Some(LocaleCode::ZhTw));
        assert_eq!(解析locale("zh_TW.UTF-8@hans"), Some(LocaleCode::ZhCn));
        assert_eq!(解析locale("en_GB.UTF-8@latin"), Some(LocaleCode::EnGb));
        assert_eq!(解析locale("zh_CN.UTF-8@latin"), None);
        assert_eq!(解析locale("en_GB.UTF-8@cyrillic"), None);
        assert_eq!(解析locale("en-%%"), None);
        assert_eq!(解析locale("zh_CN.UTF-8@unknown"), None);
        assert_eq!(解析locale("ja"), Some(LocaleCode::JaJp));
    }

    #[test]
    fn 环境覆盖系统默认并忽略locale_conf的lc_all() {
        let 默认 = 语言环境::系统配置(
            "LANG=zh_CN.UTF-8\nLC_ALL=zh_TW.UTF-8\nLC_MESSAGES=zh_SG.UTF-8\n",
            false,
        );
        let mut 环境 = 语言环境 {
            lang: Some("en_GB.UTF-8".into()),
            lc_messages: Some("zh_HK.UTF-8".into()),
            ..Default::default()
        };
        环境.合并默认值(默认);
        assert_eq!(环境.lc_all, None);
        assert_eq!(本地化语言(&环境), LocaleCode::ZhHk);
        assert_eq!(本地化语言(&语言环境::default()), LocaleCode::EnUs);
    }
}
