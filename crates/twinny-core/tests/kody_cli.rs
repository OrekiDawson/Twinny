use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn 参数模式执行真实路由并报告无效命令() {
    let 程序 = env!("CARGO_BIN_EXE_twinny-kody");
    let 帮助 = Command::new(程序).arg("help").output().unwrap();
    assert!(帮助.status.success());
    let 结果: serde_json::Value = serde_json::from_slice(&帮助.stdout).unwrap();
    assert_eq!(结果["command"]["namespace"], "kody");

    let 无效 = Command::new(程序).arg("unknown command").output().unwrap();
    assert!(!无效.status.success());
}

#[test]
fn 标准输入模式保留进程并报告失败() {
    let mut 进程 = Command::new(env!("CARGO_BIN_EXE_twinny-kody"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    进程
        .stdin
        .take()
        .unwrap()
        .write_all(b"/kody help\n/kody invalid\n/kody help\n")
        .unwrap();
    let 输出 = 进程.wait_with_output().unwrap();
    assert!(!输出.status.success());
    let 行: Vec<_> = 输出
        .stdout
        .split(|字节| *字节 == b'\n')
        .filter(|行| !行.is_empty())
        .collect();
    assert_eq!(行.len(), 2);
    for 行内容 in 行 {
        let 结果: serde_json::Value = serde_json::from_slice(行内容).unwrap();
        assert_eq!(结果["command"]["namespace"], "kody");
    }
}
