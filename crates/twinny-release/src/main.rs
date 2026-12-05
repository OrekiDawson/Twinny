#![forbid(unsafe_code)]

use std::{env, path::Path, process::ExitCode};
use twinny_release::{发行渠道, 校验归档, 解析发行版本, 验证稳定版升级};

fn 执行() -> Result<(), Box<dyn std::error::Error>> {
    let 参数: Vec<String> = env::args().skip(1).collect();
    match 参数.as_slice() {
        [命令, 版本] if 命令 == "kind" => {
            let (_, 渠道) = 解析发行版本(版本)?;
            println!("{}", match 渠道 { 发行渠道::稳定版 => "stable", 发行渠道::Alpha => "alpha", 发行渠道::Rc => "rc" });
        }
        [命令, 目录, 版本] if 命令 == "artifact" => 校验归档(版本, Path::new(目录))?,
        [命令, 旧版, 新版] if 命令 == "stable-upgrade" => 验证稳定版升级(旧版, 新版)?,
        _ => return Err("用法：twinny-release kind <version> | artifact <directory> <version> | stable-upgrade <previous> <candidate>".into()),
    }
    Ok(())
}

fn main() -> ExitCode {
    match 执行() {
        Ok(()) => ExitCode::SUCCESS,
        Err(错误) => {
            eprintln!("{错误}");
            ExitCode::FAILURE
        }
    }
}
