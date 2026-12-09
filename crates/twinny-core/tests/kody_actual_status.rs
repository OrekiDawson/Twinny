use std::time::{Duration, Instant};
use twinny_core::Kody服务::{Kody服务, Kody调用者, Kody运行上下文};

#[tokio::test]
#[ignore = "requires configured GitHub and Kodus access"]
async fn actual_kody_status() {
    let 上下文 = Kody运行上下文 {
        工作树: std::env::var_os("TWINNY_KODY_TEST_WORKSPACE")
            .unwrap()
            .into(),
        配置指纹: String::new(),
        范围指纹: String::new(),
        调用者: Kody调用者::宿主,
        审查写入启动截止时间: None,
        截止时间: Instant::now() + Duration::from_secs(120),
    };
    let pr: u64 = std::env::var("TWINNY_KODY_TEST_PR")
        .unwrap()
        .parse()
        .unwrap();
    let 结果 = Kody服务::default()
        .执行(&format!("/kody status --pr {pr}"), &上下文)
        .await;
    match 结果 {
        Ok(状态) => {
            assert_eq!(状态["pullRequest"]["number"], pr);
            assert!(状态["historyTruncated"].is_boolean());
            if 状态["historyTruncated"] == true && 状态["activeReview"].is_null() {
                assert_eq!(状态["coverage"], "unknown");
            }
        }
        Err(错误) => panic!("状态查询失败: {错误}"),
    }
}
