use std::{ffi::OsStr, path::Path};

use twinny_core::agent_link::{本机查询, 项目范围};

const 用法: &str = "twinny-agent-link --codex-home <absolute directory> --project <absolute directory> <device|sessions|session|goal> [argument]";

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(错误) = 运行().await {
        eprintln!("{错误}");
        std::process::exit(1);
    }
}

async fn 运行() -> Result<(), Box<dyn std::error::Error>> {
    let 参数: Vec<_> = std::env::args_os().skip(1).collect();
    if 参数 == ["--help"] {
        println!("{用法}");
        return Ok(());
    }
    let [域开关, 域, 项目开关, 项目, 命令, 尾项 @ ..] = 参数.as_slice() else {
        return Err(用法.into());
    };
    if 域开关 != "--codex-home" || 项目开关 != "--project" {
        return Err(用法.into());
    }
    let 查询 = match (命令.to_str(), 尾项) {
        (Some("device"), []) => 本机查询::Device,
        (Some("sessions"), []) => 本机查询::Sessions {
            cursor: None,
            archived: false,
        },
        (Some("sessions"), [开关]) if 开关 == "--archived" => 本机查询::Sessions {
            cursor: None,
            archived: true,
        },
        (Some("sessions"), [开关, 值]) if 开关 == "--cursor" => 本机查询::Sessions {
            cursor: Some(解析_utf8(值)?),
            archived: false,
        },
        (Some("sessions"), [归档, 游标, 值]) if 归档 == "--archived" && 游标 == "--cursor" => {
            本机查询::Sessions {
                cursor: Some(解析_utf8(值)?),
                archived: true,
            }
        }
        (Some("session"), [id]) => 本机查询::Session {
            id: 解析_utf8(id)?
        },
        (Some("goal"), [id]) => 本机查询::Goal {
            id: 解析_utf8(id)?
        },
        _ => return Err(用法.into()),
    };
    let 范围 = 项目范围::打开(Path::new(项目), Path::new(域))?;
    let 结果 = 范围
        .查询(
            Path::new(if cfg!(windows) { "codex.exe" } else { "codex" }),
            查询,
        )
        .await?;
    println!("{}", serde_json::to_string(&结果)?);
    Ok(())
}

fn 解析_utf8(值: &OsStr) -> Result<&str, &'static str> {
    值.to_str().ok_or(用法)
}
