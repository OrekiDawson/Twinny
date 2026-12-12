use std::{
    error::Error,
    ffi::OsStr,
    io::{self, IsTerminal},
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::Arc,
    time::Duration,
};

use iroh::PublicKey;
use tokio::{sync::oneshot, time::timeout};
use twinny_core::{
    agent_lan_discovery::{DiscoveryCandidate, DiscoveryEvent, LanDiscovery},
    agent_lan_pairing::{LanPairingChannel, LanPairingEndpoint, LanPairingError},
    agent_pairing::{Decision, PairingCoordinator},
    agent_trust::DeviceTrustStore,
};

const 用法: &str = "twinny-agent-pair receive <local-bind> <device-dir> <device-name|--no-discovery>\n\
    twinny-agent-pair request <local-bind> <device-dir> [<peer-address> <peer-public-key>]";

type 配对结果<T> = Result<T, Box<dyn Error>>;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(错误) = 运行().await {
        eprintln!("{错误}");
        std::process::exit(1);
    }
}

async fn 运行() -> 配对结果<()> {
    let 参数: Vec<_> = std::env::args_os().skip(1).collect();
    if 参数 == ["--help"] {
        println!("{用法}");
        return Ok(());
    }
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err("pairing requires direct confirmation in a local terminal".into());
    }
    let [命令, 绑定, 目录, 选项 @ ..] = 参数.as_slice() else {
        return Err(用法.into());
    };
    let 绑定: SocketAddr = 文本(绑定)?.parse()?;
    let (端点, 信任) = LanPairingEndpoint::bind_persistent(Path::new(目录), 绑定).await?;
    let 结果 = async {
        let (通道, 显示名) = match (命令.to_str(), 选项) {
            (Some("receive"), [开关]) if 开关 == "--no-discovery" => {
                接收(&端点, 绑定.ip(), None).await?
            }
            (Some("receive"), [名称]) => 接收(&端点, 绑定.ip(), Some(文本(名称)?)).await?,
            (Some("request"), []) => {
                let 候选 = 选择候选(&端点, 绑定.ip()).await?;
                let 通道 = 打开配对连接(&端点, 候选.key, &候选.addresses).await?;
                (通道, 候选.name)
            }
            (Some("request"), [地址, 公钥]) => {
                let 公钥: PublicKey = 文本(公钥)?.parse()?;
                let 通道 = 端点.connect(公钥, 文本(地址)?.parse()?).await?;
                (通道, 设备标记(公钥))
            }
            _ => return Err(用法.into()),
        };
        确认配对(通道, Arc::new(信任), 显示名).await
    }
    .await;
    端点.close().await;
    结果
}

async fn 接收(
    端点: &LanPairingEndpoint,
    本机地址: IpAddr,
    广播名: Option<&str>,
) -> 配对结果<(LanPairingChannel, String)> {
    let 发现 = 广播名
        .map(|名称| LanDiscovery::advertise_pairing(端点, 名称, &[本机地址]))
        .transpose()?;
    if 发现.is_none() {
        eprintln!("Manual pairing address: {:?}", 端点.bound_addresses());
        eprintln!("Device public key: {}", 端点.id());
    }
    eprintln!("Waiting for one pairing request for up to 120 seconds.");
    let 通道 = timeout(Duration::from_secs(120), async {
        loop {
            match 端点.accept().await {
                成功 @ Ok(_) => break 成功,
                错误 @ Err(LanPairingError::Closed) => break 错误,
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    })
    .await??;
    drop(发现);
    let 名称 = 设备标记(通道.peer_key());
    Ok((通道, 名称))
}

async fn 选择候选(
    端点: &LanPairingEndpoint,
    本机地址: IpAddr,
) -> 配对结果<DiscoveryCandidate> {
    let 发现 = LanDiscovery::browse(端点, &[本机地址])?;
    let 截止 = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut 候选 = Vec::<DiscoveryCandidate>::new();
    while let Ok(事件) = tokio::time::timeout_at(截止, 发现.next_event()).await {
        match 事件? {
            DiscoveryEvent::Candidate(设备)
                if 设备.pairing_open
                    && !候选.iter().any(|已有| 已有.key == 设备.key)
                    && 候选.len() < 32 =>
            {
                候选.push(设备);
            }
            DiscoveryEvent::Removed { instance } => {
                候选.retain(|设备| 设备.instance != instance);
            }
            _ => {}
        }
    }
    if 候选.is_empty() {
        return Err("no Twinny device is waiting to pair on this interface".into());
    }
    for (位置, 设备) in 候选.iter().enumerate() {
        eprintln!(
            "{}. {:?} ({}, {})",
            位置 + 1,
            设备.name,
            设备.os,
            设备.architecture
        );
    }
    eprintln!("Select the device number. Press Enter to cancel.");
    let 选择 = timeout(Duration::from_secs(90), 读取确认()).await??;
    let 位置 = 选择
        .trim()
        .parse::<usize>()
        .ok()
        .and_then(|值| 值.checked_sub(1))
        .filter(|位置| *位置 < 候选.len())
        .ok_or("no device was selected")?;
    Ok(候选.swap_remove(位置))
}

async fn 打开配对连接(
    端点: &LanPairingEndpoint,
    公钥: PublicKey,
    地址列表: &[SocketAddr],
) -> 配对结果<LanPairingChannel> {
    timeout(Duration::from_secs(16), async {
        for 地址 in 地址列表 {
            if let Ok(Ok(通道)) = timeout(Duration::from_secs(4), 端点.connect(公钥, *地址)).await
            {
                return Ok(通道);
            }
        }
        Err("could not connect to the selected Twinny device".into())
    })
    .await?
}

async fn 确认配对(
    通道: LanPairingChannel,
    信任: Arc<DeviceTrustStore>,
    名称: String,
) -> 配对结果<()> {
    let 公钥 = 通道.peer_key();
    let mut 协调器 = PairingCoordinator::default();
    通道
        .complete(&mut 协调器, 信任, 名称.clone(), |指纹| async move {
            eprintln!("Pairing with {名称:?}. Verification fingerprint: {指纹}");
            eprintln!("Compare both screens. Type yes if they match, or press Enter to decline.");
            match 读取确认().await {
                Ok(输入) if 输入.trim() == "yes" => Decision::Accept,
                _ => Decision::Reject,
            }
        })
        .await?;
    println!("{}", serde_json::json!({"pairedDevice":公钥.to_string()}));
    Ok(())
}

async fn 读取确认() -> io::Result<String> {
    let (发送, 接收) = oneshot::channel();
    // 独立输入线程让配对超时后能关闭连接和进程，即使终端仍等待输入。
    std::thread::Builder::new()
        .name("twinny-pair-input".into())
        .spawn(move || {
            let mut 输入 = String::new();
            let 结果 = io::stdin().read_line(&mut 输入).map(|_| 输入);
            let _ = 发送.send(结果);
        })?;
    接收.await.map_err(io::Error::other)?
}

fn 文本(值: &OsStr) -> 配对结果<&str> {
    值.to_str().ok_or_else(|| 用法.into())
}

fn 设备标记(公钥: PublicKey) -> String {
    format!("Peer {}", &公钥.to_string()[..12])
}
