//! 局域网 mDNS 只提供未认证候选。设备信任由配对通道确认。

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    net::{IpAddr, SocketAddr, SocketAddrV6},
    path::Path,
    sync::Arc,
    time::Duration,
};

use iroh::PublicKey;
use mdns_sd::{
    IfKind, IfPredicate, Receiver, ResolvedService, ScopedIp, ServiceDaemon, ServiceEvent,
    ServiceInfo,
};
use serde::Serialize;

use crate::{
    agent_lan_pairing::{
        LanPairingEndpoint, LanPairingError, VerifiedPeer, open_device_trust,
        require_private_address,
    },
    agent_pairing::DeviceId,
    agent_trust::DeviceTrustStore,
};

const SERVICE_TYPE: &str = "_twinny-agent._udp.local.";
const PROTOCOL_VERSION: &str = "1";
const MAX_ADDRESSES: usize = 8;

#[derive(Debug, thiserror::Error)]
pub enum DiscoveryError {
    #[error("the host has not approved the local interface for discovery")]
    InterfaceNotApproved,
    #[error("the device name cannot be advertised")]
    InvalidName,
    #[error("local device discovery is unavailable")]
    Mdns(#[from] mdns_sd::Error),
    #[error("local device discovery has stopped")]
    Stopped,
    #[error("the paired device could not be reached through local discovery")]
    PeerUnavailable,
    #[error("could not authenticate discovered device: {0}")]
    Pairing(#[from] LanPairingError),
}

#[derive(Debug, PartialEq, Eq)]
pub struct DiscoveryCandidate {
    pub instance: String,
    pub key: PublicKey,
    pub name: String,
    pub os: String,
    pub architecture: String,
    pub pairing_open: bool,
    pub addresses: Vec<SocketAddr>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DiscoveryEvent {
    Candidate(DiscoveryCandidate),
    Removed { instance: String },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct 已配对节点 {
    device_id: String,
    name: String,
    status: 节点观测,
    #[serde(skip_serializing_if = "Option::is_none")]
    advertised: Option<节点广播平台>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum 节点观测 {
    Online,
    NotObserved,
}

#[derive(Serialize)]
struct 节点广播平台 {
    os: String,
    architecture: String,
}

/// 无绑定地址时仅读取本机信任库。网络观测只向已配对设备尝试认证。
#[cfg(any(unix, windows))]
pub async fn 查询已配对节点(
    设备目录: &Path,
    绑定: Option<SocketAddr>,
) -> Result<Vec<已配对节点>, DiscoveryError> {
    let (信任, 广播平台) = if let Some(地址) = 绑定 {
        let (端点, 信任) = LanPairingEndpoint::bind_persistent(设备目录, 地址).await?;
        let 信任 = Arc::new(信任);
        let 观测 = 观测已配对节点(&端点, &信任, 地址.ip()).await;
        端点.close().await;
        (信任, 观测?)
    } else {
        let 目录 = 设备目录.to_owned();
        let 信任 = tokio::task::spawn_blocking(move || open_device_trust(&目录))
            .await
            .map_err(io::Error::other)
            .and_then(|结果| 结果)
            .map_err(LanPairingError::DeviceStorage)?;
        (Arc::new(信任), BTreeMap::new())
    };
    构造已配对节点(读取配对设备(&信任).await?, 广播平台)
}

async fn 读取配对设备(
    信任: &Arc<DeviceTrustStore>,
) -> Result<Vec<(DeviceId, String)>, DiscoveryError> {
    let 信任 = 信任.clone();
    tokio::task::spawn_blocking(move || 信任.已配对设备())
        .await
        .map_err(io::Error::other)
        .and_then(|结果| 结果)
        .map_err(|错误| LanPairingError::DeviceStorage(错误).into())
}

fn 构造已配对节点(
    配对: Vec<(DeviceId, String)>,
    mut 广播平台: BTreeMap<DeviceId, 节点广播平台>,
) -> Result<Vec<已配对节点>, DiscoveryError> {
    配对
        .into_iter()
        .map(|(标识, 名称)| {
            let 公钥 = PublicKey::from_bytes(&标识).map_err(|错误| {
                LanPairingError::DeviceStorage(io::Error::new(io::ErrorKind::InvalidData, 错误))
            })?;
            let 平台 = 广播平台.remove(&标识);
            Ok(已配对节点 {
                device_id: 公钥.to_string(),
                name: 名称,
                status: if 平台.is_some() {
                    节点观测::Online
                } else {
                    节点观测::NotObserved
                },
                advertised: 平台,
            })
        })
        .collect()
}

async fn 观测已配对节点(
    端点: &LanPairingEndpoint,
    信任: &Arc<DeviceTrustStore>,
    地址: IpAddr,
) -> Result<BTreeMap<DeviceId, 节点广播平台>, DiscoveryError> {
    let 已配对 = 读取配对设备(信任)
        .await?
        .into_iter()
        .map(|(标识, _)| 标识)
        .collect::<BTreeSet<_>>();
    let mut 在线 = BTreeMap::new();
    if 已配对.is_empty() {
        return Ok(在线);
    }
    let 发现 = LanDiscovery::browse(端点, &[地址])?;
    let mut 已尝试 = BTreeMap::<DeviceId, BTreeSet<SocketAddr>>::new();
    let 观测 = tokio::time::timeout(Duration::from_secs(8), async {
        while 在线.len() < 已配对.len() {
            let DiscoveryEvent::Candidate(候选) = 发现.next_event().await? else {
                continue;
            };
            let 标识 = *候选.key.as_bytes();
            if 候选.pairing_open || !已配对.contains(&标识) || 在线.contains_key(&标识) {
                continue;
            }
            let 已尝试地址 = 已尝试.entry(标识).or_default();
            for 对端地址 in 候选.addresses {
                if 已尝试地址.len() >= MAX_ADDRESSES {
                    break;
                }
                if !已尝试地址.insert(对端地址) {
                    continue;
                }
                let 认证 = tokio::time::timeout(
                    Duration::from_secs(1),
                    端点.connect_trusted(信任.clone(), 候选.key, 对端地址),
                )
                .await;
                match 认证 {
                    Ok(Ok(连接)) => {
                        连接
                            .connection
                            .close(0u8.into(), b"device observation complete");
                        在线.insert(
                            标识,
                            节点广播平台 {
                                os: 候选.os,
                                architecture: 候选.architecture,
                            },
                        );
                        break;
                    }
                    Ok(Err(错误 @ LanPairingError::DeviceStorage(_))) => return Err(错误.into()),
                    _ => {}
                }
            }
        }
        Ok::<(), DiscoveryError>(())
    })
    .await;
    if let Ok(结果) = 观测 {
        结果?;
    }
    Ok(在线)
}

pub struct LanDiscovery {
    local_key: PublicKey,
    local_address: IpAddr,
    instance: Option<String>,
    events: Option<Receiver<ServiceEvent>>,
    daemon: ServiceDaemon,
}

impl LanDiscovery {
    /// 宿主先确认接口可发现。配置关闭或网络授权变化时，关闭本实例并重建。
    pub fn start(
        endpoint: &LanPairingEndpoint,
        name: &str,
        approved_addresses: &[IpAddr],
    ) -> Result<Self, DiscoveryError> {
        Self::open(endpoint, Some((name, false)), approved_addresses, true)
    }

    /// 发布本机候选信息，无须同时浏览其他设备。
    pub fn advertise(
        endpoint: &LanPairingEndpoint,
        name: &str,
        approved_addresses: &[IpAddr],
    ) -> Result<Self, DiscoveryError> {
        Self::open(endpoint, Some((name, false)), approved_addresses, false)
    }

    pub fn advertise_pairing(
        endpoint: &LanPairingEndpoint,
        name: &str,
        approved_addresses: &[IpAddr],
    ) -> Result<Self, DiscoveryError> {
        Self::open(endpoint, Some((name, true)), approved_addresses, false)
    }

    /// 浏览已获准的接口，本机身份不会作为 DNS-SD 服务发布。
    pub fn browse(
        endpoint: &LanPairingEndpoint,
        approved_addresses: &[IpAddr],
    ) -> Result<Self, DiscoveryError> {
        Self::open(endpoint, None, approved_addresses, true)
    }

    fn open(
        endpoint: &LanPairingEndpoint,
        advertisement: Option<(&str, bool)>,
        approved_addresses: &[IpAddr],
        browse: bool,
    ) -> Result<Self, DiscoveryError> {
        let [local] = endpoint.bound_addresses()[..] else {
            return Err(DiscoveryError::InterfaceNotApproved);
        };
        if local.port() == 0 || !approved_addresses.contains(&local.ip()) {
            return Err(DiscoveryError::InterfaceNotApproved);
        }
        if advertisement.is_some_and(|(name, _)| !valid_name(name)) {
            return Err(DiscoveryError::InvalidName);
        }

        let key = endpoint.id().to_string();
        let label = format!("twinny-{}", &key[..24]);
        let hostname = format!("{label}.local.");
        let address = local.ip();
        // 依据当前地址匹配，避免库将地址等价为长期有效的接口索引。
        let interface =
            IfKind::Predicate(IfPredicate::new(move |interface| interface.ip() == address));
        let service = advertisement
            .map(|(name, pairing)| {
                let properties = [
                    ("version", PROTOCOL_VERSION),
                    ("key", key.as_str()),
                    ("name", name),
                    ("os", std::env::consts::OS),
                    ("arch", std::env::consts::ARCH),
                    ("pairing", if pairing { "1" } else { "0" }),
                ];
                let mut service = ServiceInfo::new(
                    SERVICE_TYPE,
                    &label,
                    &hostname,
                    address,
                    local.port(),
                    &properties[..],
                )?;
                service.set_interfaces(vec![interface.clone()]);
                Ok::<_, mdns_sd::Error>(service)
            })
            .transpose()?;
        let instance = service
            .as_ref()
            .map(|service| service.get_fullname().to_owned());
        let daemon = ServiceDaemon::new()?;
        let events = (|| {
            daemon.disable_interface(IfKind::All)?;
            daemon.enable_interface(interface)?;
            let events = browse.then(|| daemon.browse(SERVICE_TYPE)).transpose()?;
            if let Some(service) = service {
                daemon.register(service)?;
            }
            Ok::<_, mdns_sd::Error>(events)
        })();
        match events {
            Ok(events) => Ok(Self {
                local_key: endpoint.id(),
                local_address: address,
                instance,
                events,
                daemon,
            }),
            Err(error) => {
                let _ = daemon.shutdown();
                Err(error.into())
            }
        }
    }

    pub async fn next_event(&self) -> Result<DiscoveryEvent, DiscoveryError> {
        let events = self.events.as_ref().ok_or(DiscoveryError::Stopped)?;
        loop {
            let event = events
                .recv_async()
                .await
                .map_err(|_| DiscoveryError::Stopped)?;
            match event {
                ServiceEvent::ServiceResolved(service) => {
                    if let Some(candidate) =
                        parse_candidate(&service, self.local_key, self.local_address)
                    {
                        return Ok(DiscoveryEvent::Candidate(candidate));
                    }
                }
                ServiceEvent::ServiceRemoved(_, instance)
                    if !self
                        .instance
                        .as_ref()
                        .is_some_and(|local| instance.eq_ignore_ascii_case(local)) =>
                {
                    return Ok(DiscoveryEvent::Removed { instance });
                }
                ServiceEvent::SearchStopped(_) => return Err(DiscoveryError::Stopped),
                _ => {}
            }
        }
    }
}

impl Drop for LanDiscovery {
    fn drop(&mut self) {
        if let Some(instance) = &self.instance {
            let _ = self.daemon.unregister(instance);
        }
        let _ = self.daemon.shutdown();
    }
}

/// DNS-SD only supplies addresses. Each attempt uses the previously paired key.
pub async fn connect_paired(
    endpoint: &LanPairingEndpoint,
    trust: Arc<DeviceTrustStore>,
    peer: PublicKey,
    approved_addresses: &[IpAddr],
) -> Result<VerifiedPeer, DiscoveryError> {
    LanPairingEndpoint::authorize(endpoint.id(), &trust, peer).await?;
    let discovery = LanDiscovery::browse(endpoint, approved_addresses)?;
    tokio::time::timeout(Duration::from_secs(16), async {
        let mut tried = BTreeSet::new();
        loop {
            let DiscoveryEvent::Candidate(candidate) = discovery.next_event().await? else {
                continue;
            };
            if candidate.key != peer {
                continue;
            }
            for address in candidate.addresses {
                if !tried.insert(address) {
                    continue;
                }
                if tried.len() > MAX_ADDRESSES {
                    return Err(DiscoveryError::PeerUnavailable);
                }
                match tokio::time::timeout(
                    Duration::from_secs(4),
                    endpoint.connect_trusted(trust.clone(), peer, address),
                )
                .await
                {
                    Ok(Ok(connection)) => return Ok(connection),
                    Ok(Err(
                        error
                        @ (LanPairingError::PeerNotPaired | LanPairingError::DeviceStorage(_)),
                    )) => return Err(error.into()),
                    _ => {}
                }
            }
        }
    })
    .await
    .map_err(|_| DiscoveryError::PeerUnavailable)?
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 80 && !name.chars().any(char::is_control)
}

fn parse_candidate(
    service: &ResolvedService,
    own_key: PublicKey,
    local: IpAddr,
) -> Option<DiscoveryCandidate> {
    if service.get_property_val_str("version") != Some(PROTOCOL_VERSION) || service.get_port() == 0
    {
        return None;
    }
    let key = service
        .get_property_val_str("key")?
        .parse::<PublicKey>()
        .ok()?;
    if key == own_key {
        return None;
    }
    let name = service
        .get_property_val_str("name")
        .filter(|name| valid_name(name))?;
    let platform = |property| {
        service.get_property_val_str(property).filter(|value| {
            !value.is_empty()
                && value.len() <= 32
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
        })
    };
    let mut addresses: Vec<_> = service
        .get_addresses()
        .iter()
        .filter_map(|remote| {
            let ip = remote.to_ip_addr();
            if ip.is_ipv4() != local.is_ipv4() || ip.is_loopback() != local.is_loopback() {
                return None;
            }
            let socket = match remote {
                ScopedIp::V6(scoped) if scoped.addr().is_unicast_link_local() => {
                    let index = scoped.scope_id().index;
                    if index == 0 {
                        return None;
                    }
                    SocketAddr::V6(SocketAddrV6::new(
                        *scoped.addr(),
                        service.get_port(),
                        0,
                        index,
                    ))
                }
                _ => SocketAddr::new(ip, service.get_port()),
            };
            require_private_address(socket).ok()?;
            Some(socket)
        })
        .collect();
    addresses.sort_unstable();
    addresses.dedup();
    addresses.truncate(MAX_ADDRESSES);
    if addresses.is_empty() {
        return None;
    }
    Some(DiscoveryCandidate {
        instance: service.get_fullname().to_owned(),
        key,
        name: name.into(),
        os: platform("os")?.into(),
        architecture: platform("arch")?.into(),
        pairing_open: service.get_property_val_str("pairing") == Some("1"),
        addresses,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;
    use std::time::Duration;

    #[test]
    fn 节点列表以当前配对和本机命名为准() {
        let 在线 = SecretKey::from_bytes(&[17; 32]).public();
        let 未观测 = SecretKey::from_bytes(&[19; 32]).public();
        let 已解除 = SecretKey::from_bytes(&[23; 32]).public();
        let 平台 = || 节点广播平台 {
            os: "linux".into(),
            architecture: "x86_64".into(),
        };
        let 节点 = 构造已配对节点(
            vec![
                (*在线.as_bytes(), "本机命名".into()),
                (*未观测.as_bytes(), "未观测设备".into()),
            ],
            BTreeMap::from([(*在线.as_bytes(), 平台()), (*已解除.as_bytes(), 平台())]),
        )
        .unwrap();
        let 输出 = serde_json::to_value(节点).unwrap();
        assert_eq!(
            输出,
            serde_json::json!([
                {"deviceId":在线.to_string(),"name":"本机命名","status":"online",
                 "advertised":{"os":"linux","architecture":"x86_64"}},
                {"deviceId":未观测.to_string(),"name":"未观测设备","status":"notObserved"}
            ])
        );
    }

    #[tokio::test]
    async fn 未授权接口拒绝发现且回环候选可用于握手() {
        tokio::time::timeout(Duration::from_secs(15), async {
            let address: SocketAddr = "127.0.0.1:0".parse().unwrap();
            let first = LanPairingEndpoint::bind(SecretKey::from_bytes(&[31; 32]), address)
                .await
                .unwrap();
            let second = LanPairingEndpoint::bind(SecretKey::from_bytes(&[53; 32]), address)
                .await
                .unwrap();
            assert!(matches!(
                LanDiscovery::start(&first, "Twinny 测试节点一", &[]),
                Err(DiscoveryError::InterfaceNotApproved)
            ));
            let allowed = [address.ip()];
            let first_discovery = LanDiscovery::browse(&first, &allowed).unwrap();
            let second_discovery =
                LanDiscovery::advertise_pairing(&second, "Twinny 测试节点二", &allowed).unwrap();
            let candidate = loop {
                if let DiscoveryEvent::Candidate(candidate) =
                    first_discovery.next_event().await.unwrap()
                    && candidate.key == second.id()
                {
                    break candidate;
                }
            };
            assert_eq!(candidate.name, "Twinny 测试节点二");
            assert_eq!(candidate.addresses, second.bound_addresses());
            assert_eq!(candidate.os, std::env::consts::OS);
            assert!(candidate.pairing_open);
            let (outbound, inbound) = tokio::join!(
                first.connect(candidate.key, candidate.addresses[0]),
                second.accept()
            );
            assert_eq!(
                outbound.unwrap().binding().fingerprint(),
                inbound.unwrap().binding().fingerprint()
            );
            drop(second_discovery);
            drop(first_discovery);
            tokio::join!(first.close(), second.close());
        })
        .await
        .expect("discovery and pairing handshake before deadline");
    }
}
