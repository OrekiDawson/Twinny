//! Device admission evidence. Identity and channel binding come from the
//! completed authenticated transport handshake, not discovery metadata.

use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

pub type DeviceId = [u8; 32];
pub const PAIRING_EXPORTER_LABEL: &[u8] = b"EXPORTER-Twinny-Agent-Link-Pairing-v1";
pub(crate) const 有效期: Duration = Duration::from_secs(120);
const 请求间隔: Duration = Duration::from_secs(2);

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum PairingError {
    #[error("pairing is already pending or cooling down")]
    Busy,
    #[error("the devices are not on the same pending authenticated connection")]
    InvalidConnection,
    #[error("the pairing request is expired or no longer exists")]
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Accept,
    Reject,
}

/// Values supplied by the host transport for one completed, non-0-RTT
/// handshake. The exporter bytes must never be sent in pairing frames.
#[derive(Clone)]
pub struct PairingConnection {
    local: DeviceId,
    remote: DeviceId,
    request: [u8; 32],
    digits: u32,
}

impl PairingConnection {
    pub fn new(
        local: DeviceId,
        remote: DeviceId,
        exporter: [u8; 32],
    ) -> Result<Self, PairingError> {
        if local == remote || local == [0; 32] || remote == [0; 32] || exporter == [0; 32] {
            return Err(PairingError::InvalidConnection);
        }
        let (first, second) = if local < remote {
            (local, remote)
        } else {
            (remote, local)
        };
        let hash = |purpose: &[u8]| {
            let mut digest = Sha256::new();
            digest.update(PAIRING_EXPORTER_LABEL);
            digest.update(purpose);
            digest.update(first);
            digest.update(second);
            digest.update(exporter);
            <[u8; 32]>::from(digest.finalize())
        };
        let sas = hash(b"/fingerprint");
        let digits = (u64::from_be_bytes(sas[..8].try_into().expect("fixed hash length"))
            % 1_000_000) as u32;
        Ok(Self {
            local,
            remote,
            request: hash(b"/local-request"),
            digits,
        })
    }

    /// Used by the local UI/RPC only. The numeric fingerprint is displayed on
    /// each device and is never sent as a password or a confirmation message.
    pub fn fingerprint(&self) -> String {
        format!("{:03} {:03}", self.digits / 1000, self.digits % 1000)
    }
}

#[derive(Default)]
pub struct PairingCoordinator {
    pending: Option<PendingPairing>,
    next_request: Option<Instant>,
}

struct PendingPairing {
    connection: PairingConnection,
    expires: Instant,
    local_accepted: bool,
    remote_accepted: bool,
}

/// Evidence is constructed only by two affirmative decisions for the same
/// connection. It grants no session capabilities by itself.
pub struct ConfirmedPairing {
    pub(crate) local: DeviceId,
    pub(crate) peer: DeviceId,
    pub(crate) request: [u8; 32],
}

impl ConfirmedPairing {
    pub fn peer(&self) -> DeviceId {
        self.peer
    }
}

impl PairingCoordinator {
    /// A daemon owns one coordinator. Before calling this for remote requests,
    /// apply per-route request limits and the public-network discovery policy.
    pub fn begin(&mut self, connection: PairingConnection) -> Result<String, PairingError> {
        let now = Instant::now();
        if self.current().is_ok() || self.next_request.is_some_and(|until| until > now) {
            return Err(PairingError::Busy);
        }
        let fingerprint = connection.fingerprint();
        self.pending = Some(PendingPairing {
            connection,
            expires: now + 有效期,
            local_accepted: false,
            remote_accepted: false,
        });
        self.next_request = Some(now + 请求间隔);
        Ok(fingerprint)
    }

    /// Only a decision from the on-device, authenticated user interface uses
    /// this route. Compare the ID to the live transport before sending accept.
    pub fn decide_locally(
        &mut self,
        connection: &PairingConnection,
        decision: Decision,
    ) -> Result<Option<ConfirmedPairing>, PairingError> {
        let pending = self.on(connection)?;
        pending.local_accepted = decision == Decision::Accept;
        Ok(self.finish(decision))
    }

    /// Called by the node's pairing handler for a decision read from the same
    /// transport. The frame carries a decision only, never the displayed digits.
    pub fn receive_peer(
        &mut self,
        connection: &PairingConnection,
        decision: Decision,
    ) -> Result<Option<ConfirmedPairing>, PairingError> {
        let pending = self.on(connection)?;
        pending.remote_accepted = decision == Decision::Accept;
        Ok(self.finish(decision))
    }

    pub fn disconnected(&mut self, connection: &PairingConnection) {
        if self.on(connection).is_ok() {
            self.pending = None;
        }
    }

    fn current(&mut self) -> Result<&mut PendingPairing, PairingError> {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.expires <= Instant::now())
        {
            self.pending = None;
        }
        self.pending.as_mut().ok_or(PairingError::Closed)
    }

    fn on(&mut self, connection: &PairingConnection) -> Result<&mut PendingPairing, PairingError> {
        let pending = self.current()?;
        if pending.connection.request != connection.request
            || pending.connection.local != connection.local
            || pending.connection.remote != connection.remote
        {
            return Err(PairingError::InvalidConnection);
        }
        Ok(pending)
    }

    fn finish(&mut self, decision: Decision) -> Option<ConfirmedPairing> {
        if decision == Decision::Reject {
            self.pending = None;
            return None;
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|attempt| attempt.local_accepted && attempt.remote_accepted)
        {
            let pending = self.pending.take()?;
            return Some(ConfirmedPairing {
                local: pending.connection.local,
                peer: pending.connection.remote,
                request: pending.connection.request,
            });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn 连接(local: u8, remote: u8, 握手: u8) -> PairingConnection {
        PairingConnection::new([local; 32], [remote; 32], [握手; 32]).unwrap()
    }

    #[test]
    fn 指纹跟随握手且等待双端确认() {
        let first = 连接(1, 2, 3);
        let second = 连接(2, 1, 3);
        let mut a = PairingCoordinator::default();
        let mut b = PairingCoordinator::default();
        let a_digits = a.begin(连接(1, 2, 3)).unwrap();
        assert_eq!(a_digits, b.begin(连接(2, 1, 3)).unwrap());
        assert_eq!(a_digits.len(), 7);
        assert_ne!(first.fingerprint(), 连接(1, 2, 9).fingerprint());
        assert!(
            a.decide_locally(&first, Decision::Accept)
                .unwrap()
                .is_none()
        );
        assert!(b.receive_peer(&second, Decision::Accept).unwrap().is_none());
        assert_eq!(
            b.decide_locally(&second, Decision::Accept)
                .unwrap()
                .unwrap()
                .peer(),
            [1; 32]
        );
        assert_eq!(
            a.receive_peer(&first, Decision::Accept)
                .unwrap()
                .unwrap()
                .peer(),
            [2; 32]
        );
        assert!(matches!(
            a.receive_peer(&first, Decision::Accept),
            Err(PairingError::Closed)
        ));
    }

    #[test]
    fn 拒绝跨连接确认及过期或断开的配对() {
        let first = 连接(1, 2, 3);
        let mut a = PairingCoordinator::default();
        a.begin(连接(1, 2, 3)).unwrap();
        assert_eq!(a.begin(连接(1, 3, 3)), Err(PairingError::Busy));
        assert!(matches!(
            a.receive_peer(&连接(1, 2, 4), Decision::Accept),
            Err(PairingError::InvalidConnection)
        ));
        a.disconnected(&first);
        assert!(matches!(
            a.decide_locally(&first, Decision::Accept),
            Err(PairingError::Closed)
        ));
        a.next_request = None;
        a.begin(连接(1, 2, 3)).unwrap();
        a.pending.as_mut().unwrap().expires = Instant::now();
        assert!(matches!(
            a.receive_peer(&first, Decision::Accept),
            Err(PairingError::Closed)
        ));
    }
}
