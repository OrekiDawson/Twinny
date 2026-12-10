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
        #[cfg(all(any(unix, windows), feature = "agent-link-lan"))]
        println!("{}", 局域网查询::用法);
        return Ok(());
    }
    #[cfg(all(any(unix, windows), feature = "agent-link-lan"))]
    if 参数.first().is_some_and(|命令| 命令 == "lan") {
        return 局域网查询::运行(&参数[1..]).await;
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

#[cfg(all(any(unix, windows), feature = "agent-link-lan"))]
mod 局域网查询 {
    use std::{
        collections::BTreeSet, error::Error, ffi::OsString, net::SocketAddr, path::Path, sync::Arc,
    };

    use twinny_core::{
        agent_lan_discovery::{LanDiscovery, connect_paired},
        agent_lan_pairing::{IncomingDevice, LanPairingEndpoint, open_device_trust},
        agent_lan_query::{RemoteProject, RemoteQuery, query, serve_until},
        agent_link::Codex运行组合,
        agent_trust::DeviceCapability,
    };

    use super::解析_utf8;

    pub const 用法: &str = concat!(
        "twinny-agent-link lan <read-access|create-access|run-access> <device-dir> <peer-key> <project-id> <allow|revoke>\n",
        "twinny-agent-link lan <serve|serve-once> <bind> <device-dir> <project-id> <worktree> <codex-home> <codex-executable> <approved-session-id>...\n",
        "twinny-agent-link lan serve [--allow-create [--require-runtime <provider> <model> <effort> [--allow-run]]] [--advertise <name>] <bind> <device-dir> <project-id> <worktree> <codex-home> <codex-executable> [<approved-session-id>...]\n",
        "twinny-agent-link lan <session|goal> <bind> <device-dir> <peer-key> <peer-address|discover> <project-id> <session-id>\n",
        "twinny-agent-link lan create <bind> <device-dir> <peer-key> <peer-address|discover> <project-id> <request-uuid> <name>\n",
        "twinny-agent-link lan <run|task|steer|cancel> <bind> <device-dir> <peer-key> <peer-address|discover> <project-id> <session-id> <request-uuid> [<turn-id>] [<text>]\n",
        "twinny-agent-link lan result <bind> <device-dir> <peer-key> <peer-address|discover> <project-id> <session-id> <request-uuid> <byte-offset>",
    );

    pub async fn 运行(参数: &[OsString]) -> Result<(), Box<dyn Error>> {
        match 参数 {
            [命令, 设备目录, 对端, 项目, 动作]
                if matches!(
                    命令.to_str(),
                    Some("read-access" | "create-access" | "run-access")
                ) =>
            {
                let 对端 = 解析_utf8(对端)?.parse::<iroh::PublicKey>()?;
                let 项目 = 解析_utf8(项目)?;
                let 允许 = match 动作.to_str() {
                    Some("allow") => true,
                    Some("revoke") => false,
                    _ => return Err(用法.into()),
                };
                let 信任 = open_device_trust(Path::new(设备目录))?;
                if 命令 == "run-access" {
                    信任.set_project_capability(
                        对端.as_bytes(),
                        项目,
                        DeviceCapability::TasksRun,
                        允许,
                    )?;
                    println!("{}", serde_json::json!({"tasksRun":允许}));
                } else if 命令 == "create-access" {
                    信任.set_project_capability(
                        对端.as_bytes(),
                        项目,
                        DeviceCapability::AgentsSpawn,
                        允许,
                    )?;
                    println!("{}", serde_json::json!({"sessionCreate":允许}));
                } else {
                    信任.set_session_read(对端.as_bytes(), 项目, 允许)?;
                    println!("{}", serde_json::json!({"sessionRead":允许}));
                }
                Ok(())
            }
            [命令, 监听参数 @ ..] if 命令 == "serve-once" || 命令 == "serve" => {
                let (启用创建, 监听参数) = match 监听参数 {
                    [开关, 其余 @ ..] if 命令 == "serve" && 开关 == "--allow-create" => {
                        (true, 其余)
                    }
                    _ => (false, 监听参数),
                };
                let (运行组合, 监听参数) = match 监听参数 {
                    [开关, 供应商, 模型, 强度, 其余 @ ..]
                        if 启用创建 && 开关 == "--require-runtime" =>
                    {
                        let 组合 = Codex运行组合::新建(
                            解析_utf8(供应商)?,
                            解析_utf8(模型)?,
                            解析_utf8(强度)?,
                        )?;
                        (Some(组合), 其余)
                    }
                    _ => (None, 监听参数),
                };
                let (启用运行, 监听参数) = match 监听参数 {
                    [开关, 其余 @ ..] if 运行组合.is_some() && 开关 == "--allow-run" => {
                        (true, 其余)
                    }
                    _ => (false, 监听参数),
                };
                let (设备名, 监听参数) = match 监听参数 {
                    [开关, 名称, 其余 @ ..] if 命令 == "serve" && 开关 == "--advertise" => {
                        (Some(解析_utf8(名称)?), 其余)
                    }
                    _ => (None, 监听参数),
                };
                let [绑定, 设备目录, 项目, 工作树, 配置, 程序, 会话 @ ..] = 监听参数
                else {
                    return Err(用法.into());
                };
                let 会话 = 会话
                    .iter()
                    .map(|值| 解析_utf8(值).map(str::to_owned))
                    .collect::<Result<BTreeSet<_>, _>>()?;
                if !启用创建 && 会话.is_empty() {
                    return Err(用法.into());
                }
                let mut 项目 = RemoteProject::open(
                    解析_utf8(项目)?.to_owned(),
                    Path::new(工作树),
                    Path::new(配置),
                    Path::new(程序),
                    会话,
                )?;
                let 绑定: SocketAddr = 解析_utf8(绑定)?.parse()?;
                let (端点, 信任) =
                    LanPairingEndpoint::bind_persistent(Path::new(设备目录), 绑定).await?;
                if 启用创建
                    && let Err(错误) = 项目.enable_creation(
                        Path::new(设备目录),
                        端点.id().as_bytes(),
                        运行组合,
                        启用运行,
                    )
                {
                    端点.close().await;
                    return Err(错误.into());
                }
                let 发现服务 = match 设备名
                    .map(|名称| LanDiscovery::advertise(&端点, 名称, &[绑定.ip()]))
                    .transpose()
                {
                    Ok(发现服务) => 发现服务,
                    Err(错误) => {
                        端点.close().await;
                        return Err(错误.into());
                    }
                };
                println!(
                    "{}",
                    serde_json::json!({"device":端点.id().to_string(),"addresses":端点.bound_addresses()})
                );
                let 信任 = Arc::new(信任);
                let 结果 = if 命令 == "serve" {
                    let mut 信号结果 = Ok(());
                    let 运行结果 = serve_until(&端点, 信任, Arc::new(项目), async {
                        信号结果 = 等待退出().await;
                    })
                    .await;
                    运行结果
                        .map_err(Box::<dyn Error>::from)
                        .and(信号结果.map_err(Box::<dyn Error>::from))
                } else {
                    match 端点.accept_device(信任).await {
                        Ok(IncomingDevice::Verified(节点)) => Arc::new(项目)
                            .serve_once(&节点)
                            .await
                            .map_err(Box::<dyn Error>::from),
                        Ok(IncomingDevice::Pairing(_)) => {
                            Err("pair the device on the local host before querying".into())
                        }
                        Err(错误) => Err(错误.into()),
                    }
                };
                drop(发现服务);
                端点.close().await;
                结果
            }
            [命令, 绑定, 设备目录, 对端, 地址, 项目, 标识, 尾项 @ ..] => {
                let project = 解析_utf8(项目)?.to_owned();
                let 标识 = 解析_utf8(标识)?.to_owned();
                let 请求 = match (命令.to_str(), 尾项) {
                    (Some("session"), []) => RemoteQuery::Session {
                        project,
                        session_id: 标识,
                    },
                    (Some("goal"), []) => RemoteQuery::Goal {
                        project,
                        session_id: 标识,
                    },
                    (Some("create"), [名称]) => RemoteQuery::Create {
                        project,
                        request_id: 标识,
                        name: 解析_utf8(名称)?.to_owned(),
                    },
                    (Some("run"), [请求, 文本]) => RemoteQuery::Run {
                        project,
                        session_id: 标识,
                        request_id: 解析_utf8(请求)?.to_owned(),
                        text: 解析_utf8(文本)?.to_owned(),
                    },
                    (Some("task"), [请求]) => RemoteQuery::Task {
                        project,
                        session_id: 标识,
                        request_id: 解析_utf8(请求)?.to_owned(),
                    },
                    (Some("result"), [请求, 偏移]) => RemoteQuery::Result {
                        project,
                        session_id: 标识,
                        request_id: 解析_utf8(请求)?.to_owned(),
                        offset: 解析_utf8(偏移)?.parse()?,
                    },
                    (Some("steer"), [请求, 轮次, 文本]) => RemoteQuery::Steer {
                        project,
                        session_id: 标识,
                        request_id: 解析_utf8(请求)?.to_owned(),
                        turn_id: 解析_utf8(轮次)?.to_owned(),
                        text: 解析_utf8(文本)?.to_owned(),
                    },
                    (Some("cancel"), [请求, 轮次]) => RemoteQuery::Cancel {
                        project,
                        session_id: 标识,
                        request_id: 解析_utf8(请求)?.to_owned(),
                        turn_id: 解析_utf8(轮次)?.to_owned(),
                    },
                    _ => return Err(用法.into()),
                };
                let 对端 = 解析_utf8(对端)?.parse()?;
                let 地址 = 解析_utf8(地址)?;
                let 绑定: SocketAddr = 解析_utf8(绑定)?.parse()?;
                let (端点, 信任) =
                    LanPairingEndpoint::bind_persistent(Path::new(设备目录), 绑定).await?;
                let 结果 = async {
                    let 信任 = Arc::new(信任);
                    let 节点 = if 地址 == "discover" {
                        connect_paired(&端点, 信任, 对端, &[绑定.ip()]).await?
                    } else {
                        端点.connect_trusted(信任, 对端, 地址.parse()?).await?
                    };
                    let 回执 = query(&节点, &请求).await?;
                    println!("{}", serde_json::to_string(&回执)?);
                    Ok::<_, Box<dyn Error>>(())
                }
                .await;
                端点.close().await;
                结果
            }
            _ => Err(用法.into()),
        }
    }

    async fn 等待退出() -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            let mut terminate = signal(SignalKind::terminate())?;
            tokio::select! {
                result = tokio::signal::ctrl_c() => result,
                _ = terminate.recv() => Ok(()),
            }
        }
        #[cfg(windows)]
        tokio::signal::ctrl_c().await
    }
}
