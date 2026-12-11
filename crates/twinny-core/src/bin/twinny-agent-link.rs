use std::{ffi::OsStr, path::Path};

use twinny_core::{
    agent_link::{本机查询, 项目范围},
    data_directory::{初始化指定受管配置域, 打开指定受管配置域},
};

const 用法: &str = concat!(
    "twinny-agent-link <--codex-home 绝对目录|--managed-profile 配置域名称> --project <项目绝对目录> <device|sessions|session|goal> [参数]\n",
    "twinny-agent-link profile init <配置域名称>",
);

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(错误) = 运行().await {
        eprintln!("{错误}");
        std::process::exit(1);
    }
}

async fn 运行() -> Result<(), Box<dyn std::error::Error>> {
    let 参数: Vec<_> = std::env::args_os().skip(1).collect();
    if let [对象, 操作, 名称] = 参数.as_slice()
        && 对象 == "profile"
        && 操作 == "init"
    {
        let 名称 = 解析_utf8(名称)?;
        初始化指定受管配置域(名称)?;
        println!("{}", serde_json::json!({"profile":名称,"ready":true}));
        return Ok(());
    }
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
    if !matches!(域开关.to_str(), Some("--codex-home" | "--managed-profile"))
        || 项目开关 != "--project"
    {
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
    let 域 = if 域开关 == "--managed-profile" {
        打开指定受管配置域(解析_utf8(域)?)?.引擎目录
    } else {
        Path::new(域).to_path_buf()
    };
    let 范围 = 项目范围::打开(Path::new(项目), &域)?;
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
        collections::BTreeSet, error::Error, ffi::OsString, io::Write, net::SocketAddr, path::Path,
        sync::Arc, time::Duration,
    };

    use twinny_core::{
        agent_lan_discovery::{
            DiscoveryError, LanDiscovery, connect_paired, 查询已配对节点
        },
        agent_lan_pairing::{
            IncomingDevice, LanPairingEndpoint, LanPairingError, open_device_trust,
        },
        agent_lan_query::{
            QueryReply, RemoteProject, RemoteQuery, RemoteQueryError, query, serve_until,
        },
        agent_link::Codex运行组合,
        agent_trust::DeviceCapability,
    };

    use super::{打开指定受管配置域, 解析_utf8};

    pub const 用法: &str = concat!(
        "twinny-agent-link lan nodes <device-dir> [--bind <private-local-address>]\n",
        "twinny-agent-link lan rename <device-dir> <peer-key> <device-name>\n",
        "twinny-agent-link lan unpair <device-dir> <peer-key>\n",
        "twinny-agent-link lan <read-access|create-access|run-access> <device-dir> <peer-key> <project-id> <allow|revoke>\n",
        "twinny-agent-link lan <serve|serve-once> <bind> <device-dir> <project-id> <worktree> <Codex 目录|--managed-profile 配置域名称> <codex-executable> <approved-session-id>...\n",
        "twinny-agent-link lan serve [--allow-create [--require-runtime <provider> <model> <effort> [--allow-run]]] [--advertise <name>] <bind> <device-dir> <project-id> <worktree> <Codex 目录|--managed-profile 配置域名称> <codex-executable> [<approved-session-id>...]\n",
        "twinny-agent-link lan <session|goal> <bind> <device-dir> <peer-key> <peer-address|discover> <project-id> <session-id>\n",
        "twinny-agent-link lan sessions <bind> <device-dir> <peer-key> <peer-address|discover> <project-id> [--cursor <cursor>]\n",
        "twinny-agent-link lan tasks <bind> <device-dir> <peer-key> <peer-address|discover> <project-id> <session-id> [--cursor <cursor>]\n",
        "twinny-agent-link lan create <bind> <device-dir> <peer-key> <peer-address|discover> <project-id> <request-uuid> <name>\n",
        "twinny-agent-link lan <run|queue|task|steer|cancel|cancel-queued> <bind> <device-dir> <peer-key> <peer-address|discover> <project-id> <session-id> <request-uuid> [<turn-id>] [<text>]\n",
        "twinny-agent-link lan wait <bind> <device-dir> <peer-key> <peer-address|discover> <project-id> <session-id> <request-uuid> <timeout-seconds>\n",
        "twinny-agent-link lan result <bind> <device-dir> <peer-key> <peer-address|discover> <project-id> <session-id> <request-uuid> <byte-offset>",
    );

    pub async fn 运行(参数: &[OsString]) -> Result<(), Box<dyn Error>> {
        match 参数 {
            [命令, 设备目录, 选项 @ ..] if 命令 == "nodes" => {
                let 绑定 = match 选项 {
                    [] => None,
                    [标记, 地址] if 标记 == "--bind" => Some(解析_utf8(地址)?.parse()?),
                    _ => return Err(用法.into()),
                };
                let 节点 = 查询已配对节点(Path::new(设备目录), 绑定).await?;
                println!("{}", serde_json::json!({"nodes":节点}));
                Ok(())
            }
            [命令, 设备目录, 对端, 名称] if 命令 == "rename" => {
                let 对端 = 解析_utf8(对端)?.parse::<iroh::PublicKey>()?;
                let 名称 = 解析_utf8(名称)?;
                open_device_trust(Path::new(设备目录))?.rename(对端.as_bytes(), 名称)?;
                println!(
                    "{}",
                    serde_json::json!({"deviceId":对端.to_string(),"name":名称})
                );
                Ok(())
            }
            [命令, 设备目录, 对端] if 命令 == "unpair" => {
                let 对端 = 解析_utf8(对端)?.parse::<iroh::PublicKey>()?;
                open_device_trust(Path::new(设备目录))?.revoke(对端.as_bytes())?;
                println!(
                    "{}",
                    serde_json::json!({"deviceId":对端.to_string(),"paired":false})
                );
                Ok(())
            }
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
                let [绑定, 设备目录, 项目, 工作树, 余项 @ ..] = 监听参数 else {
                    return Err(用法.into());
                };
                let (受管, 域, 程序, 会话) = match 余项 {
                    [开关, 名称, 程序, 会话 @ ..] if 开关 == "--managed-profile" => {
                        (true, 名称, 程序, 会话)
                    }
                    [配置, 程序, 会话 @ ..] if 配置 != "--managed-profile" => {
                        (false, 配置, 程序, 会话)
                    }
                    _ => return Err(用法.into()),
                };
                let 会话 = 会话
                    .iter()
                    .map(|值| 解析_utf8(值).map(str::to_owned))
                    .collect::<Result<BTreeSet<_>, _>>()?;
                if !启用创建 && 会话.is_empty() {
                    return Err(用法.into());
                }
                let 配置 = if 受管 {
                    打开指定受管配置域(解析_utf8(域)?)?.引擎目录
                } else {
                    Path::new(域).to_path_buf()
                };
                let mut 项目 = RemoteProject::open(
                    解析_utf8(项目)?.to_owned(),
                    Path::new(工作树),
                    &配置,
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
                    serde_json::json!({"device":端点.id().to_string(),"addresses":端点.bound_addresses(),
                        "queueAvailable":项目.支持持久排队()})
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
            [命令, 绑定, 设备目录, 对端, 地址, 项目, 查询参数 @ ..] => {
                let project = 解析_utf8(项目)?.to_owned();
                let mut 等待期限 = None;
                let 请求 = if 命令 == "sessions" {
                    let cursor = match 查询参数 {
                        [] => None,
                        [参数, 值] if 参数 == "--cursor" => Some(解析_utf8(值)?.to_owned()),
                        _ => return Err(用法.into()),
                    };
                    RemoteQuery::Sessions { project, cursor }
                } else {
                    let [标识, 尾项 @ ..] = 查询参数 else {
                        return Err(用法.into());
                    };
                    let 标识 = 解析_utf8(标识)?.to_owned();
                    match (命令.to_str(), 尾项) {
                        (Some("tasks"), 选项) => {
                            let 游标 = match 选项 {
                                [] => None,
                                [参数, 值] if 参数 == "--cursor" => {
                                    Some(解析_utf8(值)?.to_owned())
                                }
                                _ => return Err(用法.into()),
                            };
                            RemoteQuery::Tasks {
                                project,
                                session_id: 标识,
                                cursor: 游标,
                            }
                        }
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
                        (Some("queue"), [请求, 文本]) => RemoteQuery::Queue {
                            project,
                            session_id: 标识,
                            request_id: 解析_utf8(请求)?.to_owned(),
                            text: 解析_utf8(文本)?.to_owned(),
                        },
                        (Some("cancel-queued"), [请求]) => RemoteQuery::CancelQueued {
                            project,
                            session_id: 标识,
                            request_id: 解析_utf8(请求)?.to_owned(),
                        },
                        (Some("task"), [请求]) => RemoteQuery::Task {
                            project,
                            session_id: 标识,
                            request_id: 解析_utf8(请求)?.to_owned(),
                        },
                        (Some("wait"), [请求, 秒数]) => {
                            let 秒数: u32 = 解析_utf8(秒数)?.parse()?;
                            if 秒数 == 0 {
                                return Err("wait requires a positive timeout".into());
                            }
                            等待期限 = Some(Duration::from_secs(u64::from(秒数)));
                            RemoteQuery::Task {
                                project,
                                session_id: 标识,
                                request_id: 解析_utf8(请求)?.to_owned(),
                            }
                        }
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
                    }
                };
                let 对端 = 解析_utf8(对端)?.parse()?;
                let 地址 = match 解析_utf8(地址)? {
                    "discover" => None,
                    地址 => Some(地址.parse::<SocketAddr>()?),
                };
                let 绑定: SocketAddr = 解析_utf8(绑定)?.parse()?;
                let (端点, 信任) =
                    LanPairingEndpoint::bind_persistent(Path::new(设备目录), 绑定).await?;
                let 信任 = Arc::new(信任);
                let 查询 = || async {
                    let 节点 = match 地址 {
                        Some(地址) => 端点.connect_trusted(信任.clone(), 对端, 地址).await?,
                        None => connect_paired(&端点, 信任.clone(), 对端, &[绑定.ip()]).await?,
                    };
                    Ok::<_, Box<dyn Error>>(query(&节点, &请求).await?)
                };
                let 结果 = match 等待期限 {
                    Some(期限) => {
                        match tokio::time::timeout(期限, 等待任务(查询, 输出回执)).await
                        {
                            Ok(结果) => 结果,
                            Err(_) => 输出回执(&QueryReply::TimedOut),
                        }
                    }
                    None => match 查询().await {
                        Ok(回执) => 输出回执(&回执),
                        Err(错误) => Err(错误),
                    },
                };
                端点.close().await;
                结果
            }
            _ => Err(用法.into()),
        }
    }

    fn 输出回执(回执: &QueryReply) -> Result<(), Box<dyn Error>> {
        // 每条 NDJSON 可立即被管道消费者读取。
        let mut 输出 = std::io::stdout().lock();
        writeln!(输出, "{}", serde_json::to_string(回执)?)?;
        输出.flush()?;
        Ok(())
    }

    async fn 等待任务<查询结果>(
        mut 查询: impl FnMut() -> 查询结果,
        mut 输出: impl FnMut(&QueryReply) -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>>
    where
        查询结果: std::future::Future<Output = Result<QueryReply, Box<dyn Error>>>,
    {
        let mut 上次 = None;
        let mut 退避 = Duration::from_secs(1);
        loop {
            match 查询().await {
                Ok(回执) => {
                    let 待继续 = match &回执 {
                        QueryReply::Completed(内容) => matches!(
                            内容["task"]["state"].as_str(),
                            Some("queued" | "accepted" | "running" | "interruptRequested")
                        ),
                        _ => false,
                    };
                    if 上次.as_ref() != Some(&回执) {
                        输出(&回执)?;
                        上次 = Some(回执);
                    }
                    if !待继续 {
                        return Ok(());
                    }
                    退避 = Duration::from_secs(1);
                }
                Err(错误) if 可重连(&*错误) => {
                    退避 = (退避 * 2).min(Duration::from_secs(8));
                }
                Err(错误) => return Err(错误),
            }
            tokio::time::sleep(退避).await;
        }
    }

    fn 可重连(错误: &(dyn Error + 'static)) -> bool {
        matches!(
            错误.downcast_ref::<LanPairingError>(),
            Some(LanPairingError::StreamTimeout | LanPairingError::Transport(_))
        ) || matches!(
            错误.downcast_ref::<DiscoveryError>(),
            Some(DiscoveryError::PeerUnavailable)
        ) || matches!(
            错误.downcast_ref::<RemoteQueryError>(),
            Some(RemoteQueryError::TimedOut | RemoteQueryError::Transport(_))
        )
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[tokio::test(start_paused = true)]
        async fn 等待时重连并仅输出实际状态变化() {
            let 排队 = QueryReply::Completed(serde_json::json!({"task":{"state":"queued"}}));
            let 运行 = || QueryReply::Completed(serde_json::json!({"task":{"state":"running"}}));
            let 结束 = QueryReply::Completed(serde_json::json!({"task":{"state":"completed"}}));
            let mut 来源 = [
                Ok(排队),
                Ok(运行()),
                Err(Box::new(DiscoveryError::PeerUnavailable) as Box<dyn Error>),
                Ok(运行()),
                Ok(结束),
            ]
            .into_iter();
            let mut 行 = Vec::new();
            等待任务(
                || std::future::ready(来源.next().expect("expected bounded observation")),
                |回执| {
                    行.push(serde_json::to_value(回执)?);
                    Ok(())
                },
            )
            .await
            .unwrap();
            assert_eq!(行.len(), 3);
            assert_eq!(行[0]["result"]["task"]["state"], "queued");
            assert_eq!(行[1]["result"]["task"]["state"], "running");
            assert_eq!(行[2]["result"]["task"]["state"], "completed");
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
