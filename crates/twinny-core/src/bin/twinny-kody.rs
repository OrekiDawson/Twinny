use std::io::{self, BufRead, Read, Write};
use std::time::{Duration, Instant};

use twinny_core::Kody服务::{Kody服务, Kody调用者, Kody运行上下文};

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    let 工作树 = match std::env::current_dir() {
        Ok(目录) => 目录,
        Err(错误) => {
            eprintln!("无法读取当前工作目录：{错误}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let 服务 = Kody服务::default();
    let 参数: Vec<_> = std::env::args_os().skip(1).collect();
    if !参数.is_empty() {
        let Some(输入) = 参数
            .into_iter()
            .map(|项| 项.into_string().ok())
            .collect::<Option<Vec<_>>>()
        else {
            eprintln!("命令参数必须是有效的 Unicode 文本");
            return std::process::ExitCode::FAILURE;
        };
        if 输入.iter().any(String::is_empty) {
            eprintln!("命令参数不能是空字符串");
            return std::process::ExitCode::FAILURE;
        }
        let 命令 = 输入
            .iter()
            .map(|项| format!("\"{}\"", 项.replace('\\', "\\\\").replace('"', "\\\"")))
            .collect::<Vec<_>>()
            .join(" ");
        if 命令.len() + "/kody ".len() > 64 * 1024 {
            eprintln!("命令超过 64 KiB 上限");
            return std::process::ExitCode::FAILURE;
        }
        return if 执行(&服务, &工作树, &format!("/kody {命令}"))
            .await
            .unwrap_or(false)
        {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::FAILURE
        };
    }

    let 标准输入 = io::stdin();
    let mut 输入流 = 标准输入.lock();
    let mut 全部成功 = true;
    loop {
        let mut 输入 = String::new();
        match (&mut 输入流).take(64 * 1024 + 1).read_line(&mut 输入) {
            Ok(0) => break,
            Ok(_) if 输入.len() > 64 * 1024 => {
                eprintln!("命令超过 64 KiB 上限");
                return std::process::ExitCode::FAILURE;
            }
            Ok(_) if 输入.trim().is_empty() => continue,
            Ok(_) => match 执行(&服务, &工作树, &输入).await {
                Ok(成功) => 全部成功 &= 成功,
                Err(()) => return std::process::ExitCode::FAILURE,
            },
            Err(错误) => {
                eprintln!("读取命令失败：{错误}");
                return std::process::ExitCode::FAILURE;
            }
        }
    }
    if 全部成功 {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

async fn 执行(
    服务: &Kody服务, 工作树: &std::path::Path, 输入: &str
) -> Result<bool, ()> {
    let 上下文 = Kody运行上下文 {
        工作树: 工作树.to_owned(),
        配置指纹: "native-context-v1".into(),
        范围指纹: "changed-files".into(),
        调用者: Kody调用者::宿主,
        截止时间: Instant::now() + Duration::from_secs(120),
        审查写入启动截止时间: Some(Instant::now() + Duration::from_secs(30)),
    };
    match 服务.执行(输入, &上下文).await {
        Ok(结果) => {
            let mut 输出 = io::stdout().lock();
            if let Err(错误) = writeln!(输出, "{结果}").and_then(|()| 输出.flush()) {
                eprintln!("输出结果失败：{错误}。命令可能已经执行，请先核实状态再重试。");
                return Err(());
            }
            Ok(true)
        }
        Err(错误) => {
            eprintln!("{错误}");
            Ok(false)
        }
    }
}
