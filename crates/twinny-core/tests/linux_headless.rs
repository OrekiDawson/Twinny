#![cfg(target_os = "linux")]
use twinny_core::linux_language::{LocaleCode, 图形会话状态, 语言来源, 选择语言};

#[test]
fn 托管无头环境和显式语言() {
    let 自动 = 选择语言(None);
    assert_eq!(自动.图形会话, 图形会话状态::未确认);
    assert_eq!(自动.来源, 语言来源::图形会话未确认);
    assert_eq!(自动.语言, LocaleCode::EnUs);
    let 显式 = 选择语言(Some(LocaleCode::ZhCn));
    assert_eq!(显式.语言, LocaleCode::ZhCn);
    assert_eq!(显式.来源, 语言来源::显式设置);
    assert_eq!(显式.图形会话, 图形会话状态::未探测);
}
