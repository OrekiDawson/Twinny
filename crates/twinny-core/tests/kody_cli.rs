use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn 参数模式执行真实路由并报告无效命令() {
    let 程序 = env!("CARGO_BIN_EXE_twinny-kody");
    let 帮助 = Command::new(程序).arg("help").output().unwrap();
    assert!(帮助.status.success());
    let 结果: serde_json::Value = serde_json::from_slice(&帮助.stdout).unwrap();
    assert_eq!(结果["command"]["namespace"], "kody");

    let 空参数 = Command::new(程序).args(["help", ""]).output().unwrap();
    assert!(!空参数.status.success());
    assert!(String::from_utf8_lossy(&空参数.stderr).contains("空字符串"));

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

#[cfg(windows)]
#[test]
fn 工作树中的同名命令不能用于能力探测() {
    let 目录 = std::env::temp_dir().join(format!(
        "twinny-kody-untrusted-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&目录).unwrap();
    let 标记 = 目录.join("hijacked.txt");
    std::fs::write(
        目录.join("kodus.cmd"),
        "@echo executed > \"%TWINNY_TEST_MARKER%\"\r\n",
    )
    .unwrap();
    std::fs::create_dir(目录.join("System32")).unwrap();
    std::fs::write(目录.join("System32").join("cmd.exe"), "伪造的命令解释器").unwrap();
    let 系统目录 =
        std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
    for 搜索路径 in [&目录, &系统目录] {
        let 输出 = Command::new(env!("CARGO_BIN_EXE_twinny-kody"))
            .current_dir(&目录)
            .env("PATH", 搜索路径)
            .env("SystemRoot", &目录)
            .env("TWINNY_TEST_MARKER", &标记)
            .arg("status")
            .output()
            .unwrap();
        assert!(!输出.status.success());
        assert!(!标记.exists());
    }
    std::fs::remove_dir_all(目录).unwrap();
}

#[cfg(windows)]
#[test]
fn 工作树路径排在前面时仍能发现外部安装() {
    let 根目录 = std::env::temp_dir().join(format!(
        "twinny-kody-path-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let 工作树 = 根目录.join("工作树");
    let 安装目录 = 根目录.join("外部安装");
    std::fs::create_dir_all(&工作树).unwrap();
    std::fs::create_dir_all(&安装目录).unwrap();
    std::fs::create_dir(工作树.join("System32")).unwrap();
    std::fs::write(工作树.join("System32").join("cmd.exe"), "伪造的命令解释器").unwrap();
    let 恶意标记 = 根目录.join("untrusted.txt");
    let 安装标记 = 根目录.join("installed.txt");
    std::fs::write(
        工作树.join("kodus.cmd"),
        "@echo executed > \"%TWINNY_UNTRUSTED_MARKER%\"\r\n@echo 1.0\r\n",
    )
    .unwrap();
    let 伪造运行时标记 = 根目录.join("runtime.txt");
    std::fs::write(
        工作树.join("node.cmd"),
        "@echo executed > \"%TWINNY_RUNTIME_MARKER%\"\r\n",
    )
    .unwrap();
    std::fs::write(
        安装目录.join("node.cmd"),
        "@if not \"%~1\"==\"--version\" exit /b 1\r\n@echo executed > \"%TWINNY_INSTALLED_MARKER%.node\" || exit /b 1\r\n@exit /b 0\r\n",
    ).unwrap();
    std::fs::write(
        安装目录.join("kodus.cmd"),
        "@call node --version > nul 2>&1 || exit /b 1\r\n@echo executed > \"%TWINNY_INSTALLED_MARKER%\"\r\n@echo 1.0\r\n",
    ).unwrap();
    let 搜索路径 = std::env::join_paths([&工作树, &安装目录]).unwrap();
    let _ = Command::new(env!("CARGO_BIN_EXE_twinny-kody"))
        .current_dir(&工作树)
        .env("PATH", 搜索路径)
        .env("SystemRoot", &工作树)
        .env("TWINNY_UNTRUSTED_MARKER", &恶意标记)
        .env("TWINNY_INSTALLED_MARKER", &安装标记)
        .env("TWINNY_RUNTIME_MARKER", &伪造运行时标记)
        .arg("status")
        .output()
        .unwrap();
    assert!(!恶意标记.exists());
    assert!(!伪造运行时标记.exists());
    assert!(根目录.join("installed.txt.node").exists());
    assert!(安装标记.exists());
    std::fs::remove_dir_all(根目录).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn 输出失败时报告命令可能已经执行() {
    let 输出设备 = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let 输出 = Command::new(env!("CARGO_BIN_EXE_twinny-kody"))
        .arg("help")
        .stdout(Stdio::from(输出设备))
        .output()
        .unwrap();
    assert!(!输出.status.success());
    assert!(String::from_utf8_lossy(&输出.stderr).contains("命令可能已经执行"));
}
