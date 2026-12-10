//! 局域网 mDNS 只提供未认证候选。设备信任由配对通道确认。

use std::{
    collections::BTreeSet,
    net::{IpAddr, SocketAddr, SocketAddrV6},
    sync::Arc,
    time::Duration,
};

use iroh::PublicKey;
use mdns_sd::{
    IfKind, IfPredicate, Receiver, ResolvedService, ScopedIp, ServiceDaemon, ServiceEvent,
    ServiceInfo,
};

use crate::{
    agent_lan_pairing::{
        LanPairingEndpoint, LanPairingError, VerifiedPeer, require_private_address,
    },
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
