//! 首次配对使用 Iroh 的 QUIC 握手，并限制为显式选择的私有网络端点。

use std::{error::Error, net::SocketAddr, time::Duration};

use iroh::{
    Endpoint, EndpointAddr, PublicKey, SecretKey,
    endpoint::{Connection, RecvStream, SendStream, presets},
};

use crate::agent_pairing::{Decision, PAIRING_EXPORTER_LABEL, PairingConnection, PairingError};
#[cfg(any(unix, windows))]
use crate::{agent_device_identity, agent_trust::DeviceTrustStore};

const PROTOCOL: &[u8] = b"twinny-agent-link/pairing/1";
const HELLO: [u8; 1] = [0];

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

pub struct LanPairingEndpoint(Endpoint);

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
            .alpns(vec![PROTOCOL.to_vec()])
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

    pub fn bound_addresses(&self) -> Vec<SocketAddr> {
        self.0.bound_sockets()
    }

    pub async fn connect(
        &self,
        peer: PublicKey,
        address: SocketAddr,
    ) -> Result<LanPairingChannel, LanPairingError> {
        require_private_address(address)?;
        let connected = self
            .0
            .connect(EndpointAddr::new(peer).with_ip_addr(address), PROTOCOL)
            .await
            .map_err(LanPairingError::transport)?;
        let (mut send, receive) = connected
            .open_bi()
            .await
            .map_err(LanPairingError::transport)?;
        send.write_all(&HELLO)
            .await
            .map_err(LanPairingError::transport)?;
        LanPairingChannel::new(self.id(), connected, send, receive)
    }

    pub async fn accept(&self) -> Result<LanPairingChannel, LanPairingError> {
        let incoming = self.0.accept().await.ok_or(LanPairingError::Closed)?;
        let connected = incoming.await.map_err(LanPairingError::transport)?;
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

    pub async fn close(self) {
        self.0.close().await;
    }
}

/// 只传输配对决定。会话与任务能力由独立的设备授权检查控制。
pub struct LanPairingChannel {
    connection: Connection,
    binding: PairingConnection,
    send: SendStream,
    receive: RecvStream,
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

    pub async fn send_decision(&mut self, decision: Decision) -> Result<(), LanPairingError> {
        let frame = [match decision {
            Decision::Accept => 1,
            Decision::Reject => 2,
        }];
        self.send
            .write_all(&frame)
            .await
            .map_err(LanPairingError::transport)?;
        self.send.finish().map_err(LanPairingError::transport)
    }

    pub async fn receive_decision(&mut self) -> Result<Decision, LanPairingError> {
        let frame = self
            .receive
            .read_to_end(1)
            .await
            .map_err(LanPairingError::transport)?;
        match frame.as_slice() {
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

    #[tokio::test]
    async fn 真实握手绑定双端指纹和决定() {
        tokio::time::timeout(Duration::from_secs(15), async {
            let address = "127.0.0.1:0".parse().unwrap();
            let first = LanPairingEndpoint::bind(SecretKey::from_bytes(&[17; 32]), address)
                .await
                .unwrap();
            let second = LanPairingEndpoint::bind(SecretKey::from_bytes(&[23; 32]), address)
                .await
                .unwrap();
            let (first_channel, second_channel) = tokio::join!(
                first.connect(second.id(), second.bound_addresses()[0]),
                second.accept()
            );
            let mut first_channel = first_channel.unwrap();
            let mut second_channel = second_channel.unwrap();

            let mut first_state = PairingCoordinator::default();
            let mut second_state = PairingCoordinator::default();
            let first_code = first_state.begin(first_channel.binding().clone()).unwrap();
            let second_code = second_state
                .begin(second_channel.binding().clone())
                .unwrap();
            assert_eq!(first_code, second_code);
            for (state, channel) in [
                (&mut first_state, &mut first_channel),
                (&mut second_state, &mut second_channel),
            ] {
                assert!(
                    state
                        .decide_locally(channel.binding(), Decision::Accept)
                        .unwrap()
                        .is_none()
                );
                channel.send_decision(Decision::Accept).await.unwrap();
            }

            let first_decision = first_channel.receive_decision().await.unwrap();
            let second_decision = second_channel.receive_decision().await.unwrap();
            let first_proof = first_state
                .receive_peer(first_channel.binding(), first_decision)
                .unwrap()
                .unwrap();
            let second_proof = second_state
                .receive_peer(second_channel.binding(), second_decision)
                .unwrap()
                .unwrap();
            assert_eq!(first_proof.peer(), *second.id().as_bytes());
            assert_eq!(second_proof.peer(), *first.id().as_bytes());
            tokio::join!(first.close(), second.close());
        })
        .await
        .expect("pairing completes before the timeout");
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
