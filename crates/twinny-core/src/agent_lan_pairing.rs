//! 首次配对使用 Iroh 的 QUIC 握手，并限制为显式选择的私有网络端点。

use std::{error::Error, future::Future, net::SocketAddr, sync::Arc, time::Duration};

use iroh::{
    Endpoint, EndpointAddr, PublicKey, SecretKey,
    endpoint::{ConnectOptions, Connection, Incoming, RecvStream, SendStream, presets},
};

#[cfg(any(unix, windows))]
use crate::agent_device_identity;
use crate::{
    agent_pairing::{
        Decision, DeviceId, PAIRING_EXPORTER_LABEL, PairingConnection, PairingCoordinator,
        PairingError, 有效期,
    },
    agent_trust::{DeviceCapability, DeviceTrustStore},
};

const PROTOCOL: &[u8] = b"twinny-agent-link/pairing/3";
const TRUSTED_PROTOCOL: &[u8] = b"twinny-agent-link/trusted/1";
const 复用协议: &[u8] = b"twinny-agent-link/trusted/2";
const HELLO: [u8; 1] = [0];
const VERIFIED: [u8; 1] = [3];
const PREPARED: [u8; 1] = [4];

#[derive(Debug, thiserror::Error)]
pub enum LanPairingError {
    #[error("pairing requires an explicit local or private network address")]
    NotPrivate,
    #[error("the pairing endpoint is closed")]
    Closed,
    #[error("invalid pairing frame")]
    InvalidFrame,
    #[error("the peer did not open a pairing stream in time")]
    StreamTimeout,
    #[error("the TLS handshake did not yield channel binding material")]
    ChannelBinding,
    #[error("the local device has not authorized this peer")]
    PeerNotPaired,
    #[error("device pairing was declined")]
    Declined,
    #[error("device pairing was not confirmed by both peers")]
    PairingUnconfirmed,
    #[error("the local device identity or trust store is unavailable")]
    DeviceStorage(#[source] std::io::Error),
    #[error("secure pairing transport failed")]
    Transport(#[source] Box<dyn Error + Send + Sync>),
    #[error(transparent)]
    Pairing(#[from] PairingError),
}

impl LanPairingError {
    fn transport(error: impl Error + Send + Sync + 'static) -> Self {
        Self::Transport(Box::new(error))
    }
}

#[derive(Clone)]
pub struct LanPairingEndpoint(Endpoint);

#[cfg(any(unix, windows))]
pub fn open_device_trust(directory: &std::path::Path) -> std::io::Result<DeviceTrustStore> {
    let key = agent_device_identity::load_or_create(directory)?;
    DeviceTrustStore::open(directory, *key.public().as_bytes())
}

impl LanPairingEndpoint {
    #[cfg(any(unix, windows))]
    pub async fn bind_persistent(
        directory: &std::path::Path,
        address: SocketAddr,
    ) -> Result<(Self, DeviceTrustStore), LanPairingError> {
        require_private_address(address)?;
        let directory = directory.to_path_buf();
        let (key, trust) = tokio::task::spawn_blocking(move || {
            let key = agent_device_identity::load_or_create(&directory)?;
            let trust = DeviceTrustStore::open(&directory, *key.public().as_bytes())?;
            Ok::<_, std::io::Error>((key, trust))
        })
        .await
        .map_err(|error| LanPairingError::DeviceStorage(std::io::Error::other(error)))?
        .map_err(LanPairingError::DeviceStorage)?;
        Ok((Self::bind(key, address).await?, trust))
    }

    pub async fn bind(key: SecretKey, address: SocketAddr) -> Result<Self, LanPairingError> {
        require_private_address(address)?;
        let endpoint = Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .secret_key(key)
            .alpns(vec![PROTOCOL.to_vec(), TRUSTED_PROTOCOL.to_vec()])
            .bind_addr(address)
            .map_err(LanPairingError::transport)?
            .bind()
            .await
            .map_err(LanPairingError::transport)?;
        Ok(Self(endpoint))
    }

    pub fn id(&self) -> PublicKey {
        self.0.id()
    }

    pub(crate) fn 开放复用查询(&self) {
        self.0.set_alpns(vec![
            复用协议.to_vec(),
            PROTOCOL.to_vec(),
            TRUSTED_PROTOCOL.to_vec(),
        ]);
    }

    pub fn bound_addresses(&self) -> Vec<SocketAddr> {
        self.0.bound_sockets()
    }

    pub async fn connect(
        &self,
        peer: PublicKey,
        address: SocketAddr,
    ) -> Result<LanPairingChannel, LanPairingError> {
        let connected = self.dial(peer, address, PROTOCOL).await?;
        let (mut send, receive) = connected
            .open_bi()
            .await
            .map_err(LanPairingError::transport)?;
        send.write_all(&HELLO)
            .await
            .map_err(LanPairingError::transport)?;
        LanPairingChannel::new(self.id(), connected, send, receive)
    }

    async fn dial(
        &self,
        peer: PublicKey,
        address: SocketAddr,
        protocol: &[u8],
    ) -> Result<Connection, LanPairingError> {
        require_private_address(address)?;
        tokio::time::timeout(
            Duration::from_secs(10),
            self.0
                .connect(EndpointAddr::new(peer).with_ip_addr(address), protocol),
        )
        .await
        .map_err(|_| LanPairingError::StreamTimeout)?
        .map_err(LanPairingError::transport)
    }

    pub async fn accept(&self) -> Result<LanPairingChannel, LanPairingError> {
        self.accept_pairing(self.handshake().await?).await
    }

    async fn handshake(&self) -> Result<Connection, LanPairingError> {
        Self::finish_handshake(self.next_incoming().await?).await
    }

    pub(crate) async fn next_incoming(&self) -> Result<Incoming, LanPairingError> {
        self.0.accept().await.ok_or(LanPairingError::Closed)
    }

    async fn finish_handshake(incoming: Incoming) -> Result<Connection, LanPairingError> {
        tokio::time::timeout(Duration::from_secs(5), async { incoming.await })
            .await
            .map_err(|_| LanPairingError::StreamTimeout)?
            .map_err(LanPairingError::transport)
    }

    async fn accept_pairing(
        &self,
        connected: Connection,
    ) -> Result<LanPairingChannel, LanPairingError> {
        if connected.alpn() != PROTOCOL {
            return Err(LanPairingError::InvalidFrame);
        }
        let (send, receive) = tokio::time::timeout(Duration::from_secs(5), async {
            let (send, mut receive) = connected
                .accept_bi()
                .await
                .map_err(LanPairingError::transport)?;
            let mut hello = [0];
            receive
                .read_exact(&mut hello)
                .await
                .map_err(LanPairingError::transport)?;
            if hello != HELLO {
                return Err(LanPairingError::InvalidFrame);
            }
            Ok((send, receive))
        })
        .await
        .map_err(|_| LanPairingError::StreamTimeout)??;
        LanPairingChannel::new(self.id(), connected, send, receive)
    }

    pub async fn accept_device(
        &self,
        trust: Arc<DeviceTrustStore>,
    ) -> Result<IncomingDevice, LanPairingError> {
        let connected = self.handshake().await?;
        if connected.alpn() == PROTOCOL {
            return self
                .accept_pairing(connected)
                .await
                .map(IncomingDevice::Pairing);
        }
        if connected.alpn() != TRUSTED_PROTOCOL {
            return Err(LanPairingError::InvalidFrame);
        }
        Self::verify_query_peer(self.id(), connected, trust)
            .await
            .map(IncomingDevice::Verified)
    }

    pub(crate) async fn accept_query_peer(
        local: PublicKey,
        incoming: Incoming,
        trust: Arc<DeviceTrustStore>,
    ) -> Result<VerifiedPeer, LanPairingError> {
        let connected = Self::finish_handshake(incoming).await?;
        if !matches!(connected.alpn(), TRUSTED_PROTOCOL | 复用协议) {
            return Err(LanPairingError::InvalidFrame);
        }
        Self::verify_query_peer(local, connected, trust).await
    }

    async fn verify_query_peer(
        local: PublicKey,
        connected: Connection,
        trust: Arc<DeviceTrustStore>,
    ) -> Result<VerifiedPeer, LanPairingError> {
        let peer = Self::authorize(local, &trust, connected.remote_id()).await?;
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut send, mut recv) = connected
                .accept_bi()
                .await
                .map_err(LanPairingError::transport)?;
            if recv
                .read_to_end(1)
                .await
                .map_err(LanPairingError::transport)?
                != HELLO
            {
                return Err(LanPairingError::InvalidFrame);
            }
            send.write_all(&VERIFIED)
                .await
                .map_err(LanPairingError::transport)?;
            finish_delivered(&mut send).await
        })
        .await
        .map_err(|_| LanPairingError::StreamTimeout)??;
        Ok(VerifiedPeer {
            peer,
            trust,
            connection: connected,
        })
    }

    /// Fresh TLS authenticates the peer. Both hosts must still have their device trust.
    pub async fn connect_trusted(
        &self,
        trust: Arc<DeviceTrustStore>,
        peer: PublicKey,
        address: SocketAddr,
    ) -> Result<VerifiedPeer, LanPairingError> {
        let peer_id = Self::authorize(self.id(), &trust, peer).await?;
        require_private_address(address)?;
        let 连接选项 = ConnectOptions::new().with_additional_alpns(vec![TRUSTED_PROTOCOL.to_vec()]);
        let connected = tokio::time::timeout(Duration::from_secs(10), async {
            let 连接中 = self
                .0
                .connect_with_opts(
                    EndpointAddr::new(peer).with_ip_addr(address),
                    复用协议,
                    连接选项,
                )
                .await
                .map_err(LanPairingError::transport)?;
            连接中.await.map_err(LanPairingError::transport)
        })
        .await
        .map_err(|_| LanPairingError::StreamTimeout)??;
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut send, mut recv) = connected
                .open_bi()
                .await
                .map_err(LanPairingError::transport)?;
            send.write_all(&HELLO)
                .await
                .map_err(LanPairingError::transport)?;
            send.finish().map_err(LanPairingError::transport)?;
            if recv
                .read_to_end(1)
                .await
                .map_err(LanPairingError::transport)?
                != VERIFIED
            {
                return Err(LanPairingError::InvalidFrame);
            }
            Ok(())
        })
        .await
        .map_err(|_| LanPairingError::StreamTimeout)??;
        Ok(VerifiedPeer {
            peer: peer_id,
            trust,
            connection: connected,
        })
    }

    pub(crate) async fn authorize(
        local: PublicKey,
        trust: &Arc<DeviceTrustStore>,
        peer: PublicKey,
    ) -> Result<DeviceId, LanPairingError> {
        let local = *local.as_bytes();
        let peer = *peer.as_bytes();
        let trust = trust.clone();
        let permitted = tokio::task::spawn_blocking(move || {
            if !trust.belongs_to(&local) {
                return Ok(false);
            }
            trust.is_paired(&peer)
        })
        .await
        .map_err(|error| LanPairingError::DeviceStorage(std::io::Error::other(error)))?
        .map_err(LanPairingError::DeviceStorage)?;
        if permitted {
            Ok(peer)
        } else {
            Err(LanPairingError::PeerNotPaired)
        }
    }

    pub async fn close(self) {
        self.0.close().await;
    }
}

pub enum IncomingDevice {
    Pairing(LanPairingChannel),
    Verified(VerifiedPeer),
}

/// An authenticated device observation. Each business effect reads current policy.
pub struct VerifiedPeer {
    peer: DeviceId,
    trust: Arc<DeviceTrustStore>,
    pub(crate) connection: Connection,
}

impl VerifiedPeer {
    pub(crate) fn 支持复用(&self) -> bool {
        self.connection.alpn() == 复用协议
    }

    pub fn device_id(&self) -> DeviceId {
        self.peer
    }

    pub(crate) fn 信任库(&self) -> Arc<DeviceTrustStore> {
        self.trust.clone()
    }

    pub async fn allows(&self, project: String, action: DeviceCapability) -> std::io::Result<bool> {
        if self.connection.close_reason().is_some() {
            return Ok(false);
        }
        let trust = self.trust.clone();
        let peer = self.peer;
        tokio::task::spawn_blocking(move || trust.allows(&peer, &project, action))
            .await
            .map_err(std::io::Error::other)?
    }
}

async fn finish_delivered(send: &mut SendStream) -> Result<(), LanPairingError> {
    send.finish().map_err(LanPairingError::transport)?;
    if send
        .stopped()
        .await
        .map_err(LanPairingError::transport)?
        .is_some()
    {
        return Err(LanPairingError::InvalidFrame);
    }
    Ok(())
}

/// 只传输配对决定。会话与任务能力由独立的设备授权检查控制。
pub struct LanPairingChannel {
    connection: Connection,
    binding: PairingConnection,
    send: SendStream,
    receive: RecvStream,
}

struct 配对尝试<'a> {
    coordinator: &'a mut PairingCoordinator,
    binding: PairingConnection,
}

impl Drop for 配对尝试<'_> {
    fn drop(&mut self) {
        self.coordinator.disconnected(&self.binding);
    }
}

impl LanPairingChannel {
    fn new(
        local: PublicKey,
        connection: Connection,
        send: SendStream,
        receive: RecvStream,
    ) -> Result<Self, LanPairingError> {
        let mut exported = [0; 32];
        connection
            .export_keying_material(&mut exported, PAIRING_EXPORTER_LABEL, PROTOCOL)
            .map_err(|_| LanPairingError::ChannelBinding)?;
        let binding = PairingConnection::new(
            *local.as_bytes(),
            *connection.remote_id().as_bytes(),
            exported,
        )?;
        Ok(Self {
            connection,
            binding,
            send,
            receive,
        })
    }

    pub fn binding(&self) -> &PairingConnection {
        &self.binding
    }

    pub fn peer_key(&self) -> PublicKey {
        self.connection.remote_id()
    }

    /// The callback must be serviced by a local, authenticated user interaction.
    pub async fn complete<F, DecisionFuture>(
        mut self,
        coordinator: &mut PairingCoordinator,
        trust: Arc<DeviceTrustStore>,
        name: String,
        confirm: F,
    ) -> Result<DeviceId, LanPairingError>
    where
        F: FnOnce(String) -> DecisionFuture,
        DecisionFuture: Future<Output = Decision>,
    {
        let fingerprint = coordinator.begin(self.binding.clone())?;
        let attempt = 配对尝试 {
            coordinator,
            binding: self.binding.clone(),
        };
        let 暂存结果 = tokio::time::timeout(有效期, async {
            let storage = trust.clone();
            let 对端 = *self.peer_key().as_bytes();
            let 版本 = tokio::task::spawn_blocking(move || storage.配对版本(&对端))
                .await
                .map_err(|error| LanPairingError::DeviceStorage(std::io::Error::other(error)))?
                .map_err(LanPairingError::DeviceStorage)?;
            let connection = self.connection.clone();
            let decision = tokio::select! {
                decision = confirm(fingerprint) => decision,
                _ = connection.closed() => return Err(LanPairingError::PairingUnconfirmed),
            };
            attempt
                .coordinator
                .decide_locally(&attempt.binding, decision)?;
            self.send_decision(decision).await?;
            if decision == Decision::Reject {
                finish_delivered(&mut self.send).await?;
                return Err(LanPairingError::Declined);
            }
            let remote = self.receive_decision().await?;
            let proof = attempt
                .coordinator
                .receive_peer(&attempt.binding, remote)?
                .ok_or(LanPairingError::Declined)?;
            let storage = trust.clone();
            let proof = tokio::task::spawn_blocking(move || {
                storage.暂存配对(&proof, &name, 版本)?;
                Ok::<_, std::io::Error>(proof)
            })
            .await
            .map_err(|error| LanPairingError::DeviceStorage(std::io::Error::other(error)))?
            .map_err(LanPairingError::DeviceStorage)?;

            self.send
                .write_all(&PREPARED)
                .await
                .map_err(LanPairingError::transport)?;
            tokio::try_join!(finish_delivered(&mut self.send), async {
                if self
                    .receive
                    .read_to_end(1)
                    .await
                    .map_err(LanPairingError::transport)?
                    != PREPARED
                {
                    return Err(LanPairingError::PairingUnconfirmed);
                }
                Ok(())
            })?;
            Ok((proof, 版本))
        })
        .await
        .map_err(|_| LanPairingError::PairingUnconfirmed)
        .and_then(|结果| 结果);
        let (proof, 版本) = match 暂存结果 {
            Ok(凭证) => 凭证,
            Err(错误) => {
                self.connection.close(0u32.into(), b"pairing ended");
                return Err(错误);
            }
        };

        // 协议超时范围内只有待完成记录的写入。双方已确认暂存后，等待本地提交的实际结果。
        let peer = proof.peer();
        tokio::task::spawn_blocking(move || trust.启用配对(proof, 版本))
            .await
            .map_err(|error| LanPairingError::DeviceStorage(std::io::Error::other(error)))?
            .map_err(LanPairingError::DeviceStorage)?;
        Ok(peer)
    }

    async fn send_decision(&mut self, decision: Decision) -> Result<(), LanPairingError> {
        let frame = [match decision {
            Decision::Accept => 1,
            Decision::Reject => 2,
        }];
        self.send
            .write_all(&frame)
            .await
            .map_err(LanPairingError::transport)
    }

    async fn receive_decision(&mut self) -> Result<Decision, LanPairingError> {
        let mut frame = [0];
        self.receive
            .read_exact(&mut frame)
            .await
            .map_err(LanPairingError::transport)?;
        match frame {
            [1] => Ok(Decision::Accept),
            [2] => Ok(Decision::Reject),
            _ => Err(LanPairingError::InvalidFrame),
        }
    }

    pub async fn disconnected(&self) {
        self.connection.closed().await;
    }
}

pub(crate) fn require_private_address(address: SocketAddr) -> Result<(), LanPairingError> {
    let private = match address.ip() {
        std::net::IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        std::net::IpAddr::V6(ip) => {
            ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local()
        }
    };
    if private {
        Ok(())
    } else {
        Err(LanPairingError::NotPrivate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_pairing::PairingCoordinator;

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn 双端确认落盘后重新认证且撤销拒绝原连接() {
        use std::{collections::BTreeSet, fs, sync::OnceLock};

        use crate::agent_lan_discovery::{DiscoveryError, LanDiscovery, connect_paired};

        let mut random = [0; 8];
        getrandom::fill(&mut random).unwrap();
        let root =
            std::env::temp_dir().join(format!("twinny-lan-{:016x}", u64::from_le_bytes(random)));
        let windows_dir = root.join("first");
        let linux_dir = root.join("second");
        #[cfg(windows)]
        {
            twinny_win_process::创建设备目录(&root).unwrap();
            twinny_win_process::创建设备目录(&windows_dir).unwrap();
            twinny_win_process::创建设备目录(&linux_dir).unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            builder.create(&windows_dir).unwrap();
            builder.create(&linux_dir).unwrap();
        }
        tokio::time::timeout(Duration::from_secs(20), async {
            let address: SocketAddr = "127.0.0.1:0".parse().unwrap();
            let (first, first_trust) = LanPairingEndpoint::bind_persistent(&windows_dir, address)
                .await
                .unwrap();
            let (second, second_trust) = LanPairingEndpoint::bind_persistent(&linux_dir, address)
                .await
                .unwrap();
            let (first_trust, second_trust) = (Arc::new(first_trust), Arc::new(second_trust));
            let (first_id, second_id) = (first.id(), second.id());
            let second_address = second.bound_addresses()[0];
            assert!(matches!(
                connect_paired(&first, first_trust.clone(), second_id, &[]).await,
                Err(DiscoveryError::Pairing(LanPairingError::PeerNotPaired))
            ));
            assert!(matches!(
                first
                    .connect_trusted(first_trust.clone(), second_id, second_address)
                    .await,
                Err(LanPairingError::PeerNotPaired)
            ));

            let 无法写入的信任库 = linux_dir.join(crate::agent_trust::暂存文件);
            fs::create_dir(&无法写入的信任库).unwrap();
            let (发起, 接收) =
                tokio::join!(first.connect(second_id, second_address), second.accept());
            let mut 发起状态 = PairingCoordinator::default();
            let mut 接收状态 = PairingCoordinator::default();
            let (发起结果, 接收结果) = tokio::join!(
                发起.unwrap().complete(
                    &mut 发起状态,
                    first_trust.clone(),
                    "笔记本".into(),
                    |_| async { Decision::Accept }
                ),
                接收.unwrap().complete(
                    &mut 接收状态,
                    second_trust.clone(),
                    "台式机".into(),
                    |_| async { Decision::Accept }
                )
            );
            assert!(发起结果.is_err());
            assert!(matches!(接收结果, Err(LanPairingError::DeviceStorage(_))));
            let 重开信任库 = DeviceTrustStore::open(&windows_dir, *first_id.as_bytes()).unwrap();
            assert!(!重开信任库.is_paired(second_id.as_bytes()).unwrap());
            fs::remove_dir(无法写入的信任库).unwrap();

            let (outbound, inbound) =
                tokio::join!(first.connect(second_id, second_address), second.accept());
            let mut first_state = PairingCoordinator::default();
            let mut second_state = PairingCoordinator::default();
            let left = OnceLock::new();
            let right = OnceLock::new();
            let (one, two) = tokio::join!(
                outbound.unwrap().complete(
                    &mut first_state,
                    first_trust,
                    "second".into(),
                    |code| async {
                        left.set(code).unwrap();
                        Decision::Accept
                    }
                ),
                inbound.unwrap().complete(
                    &mut second_state,
                    second_trust,
                    "first".into(),
                    |code| async {
                        right.set(code).unwrap();
                        Decision::Accept
                    }
                ),
            );
            assert_eq!(left.into_inner(), right.into_inner());
            assert_eq!(one.unwrap(), *second_id.as_bytes());
            assert_eq!(two.unwrap(), *first_id.as_bytes());
            tokio::join!(first.close(), second.close());

            let (first, first_trust) = LanPairingEndpoint::bind_persistent(&windows_dir, address)
                .await
                .unwrap();
            let (second, second_trust) = LanPairingEndpoint::bind_persistent(&linux_dir, address)
                .await
                .unwrap();
            assert_eq!(first.id(), first_id);
            assert_eq!(second.id(), second_id);
            let (first_trust, second_trust) = (Arc::new(first_trust), Arc::new(second_trust));
            let second_address = second.bound_addresses()[0];
            let allowed = [address.ip()];
            let advert = LanDiscovery::advertise(&second, "Twinny pairing test", &allowed).unwrap();
            let (outbound, incoming) = tokio::join!(
                connect_paired(&first, first_trust, second_id, &allowed),
                second.accept_device(second_trust.clone())
            );
            let outbound = outbound.unwrap();
            let IncomingDevice::Verified(peer) = incoming.unwrap() else {
                panic!("expected a verified peer");
            };
            assert_eq!(outbound.device_id(), *second_id.as_bytes());
            assert_eq!(peer.device_id(), *first_id.as_bytes());
            let action = DeviceCapability::SessionsRead;
            assert!(!peer.allows("wowtype".into(), action).await.unwrap());
            second_trust
                .set_project_access(&peer.device_id(), "wowtype", BTreeSet::from([action]))
                .unwrap();
            assert!(peer.allows("wowtype".into(), action).await.unwrap());
            assert!(!peer.allows("twinny".into(), action).await.unwrap());
            second_trust.revoke(&peer.device_id()).unwrap();
            assert!(!peer.allows("wowtype".into(), action).await.unwrap());
            let (fresh, denied) = tokio::join!(
                first.dial(second_id, second_address, TRUSTED_PROTOCOL),
                second.accept_device(second_trust)
            );
            assert!(matches!(denied, Err(LanPairingError::PeerNotPaired)));
            drop(fresh);
            drop(advert);
            tokio::join!(first.close(), second.close());
        })
        .await
        .expect("pairing and authentication complete before the deadline");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn 拒绝通配与公网地址() {
        for address in [
            "0.0.0.0:0",
            "[::]:0",
            "203.0.113.7:9000",
            "[2001:db8::5]:9000",
        ] {
            assert!(matches!(
                require_private_address(address.parse().unwrap()),
                Err(LanPairingError::NotPrivate)
            ));
        }
    }
}
