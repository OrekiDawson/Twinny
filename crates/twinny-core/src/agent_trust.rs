//! Local device trust. The daemon opens this store under its own private data directory.

use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::agent_pairing::{ConfirmedPairing, DeviceId};

const 文件容量: u64 = 256 * 1024;
const 设备容量: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceCapability {
    SessionsRead,
    MessagesSend,
    AgentsSpawn,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceTrust {
    key: DeviceId,
    name: String,
    project_access: Vec<ProjectAccess>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectAccess {
    project: String,
    capabilities: BTreeSet<DeviceCapability>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TrustData {
    version: u8,
    local: DeviceId,
    peers: Vec<DeviceTrust>,
}

pub struct DeviceTrustStore {
    directory: PathBuf,
    local: DeviceId,
}

impl DeviceTrustStore {
    #[cfg(feature = "agent-link-lan")]
    pub(crate) fn belongs_to(&self, local: &DeviceId) -> bool {
        &self.local == local
    }

    pub fn open(directory: &Path, local: DeviceId) -> io::Result<Self> {
        if !directory.is_absolute() || local == [0; 32] {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid trust store scope",
            ));
        }
        let store = Self {
            directory: directory.canonicalize()?,
            local,
        };
        let _lock = store.读取锁()?;
        store.read()?;
        Ok(store)
    }

    /// A new peer starts without permission to use Agent operations.
    pub fn record(&self, proof: ConfirmedPairing, name: &str) -> io::Result<()> {
        if proof.local != self.local || !有效文本(name, 128) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid paired device",
            ));
        }
        self.update(|data| {
            if data.peers.iter().any(|entry| entry.key == proof.peer) {
                return Ok(());
            }
            if data.peers.len() >= 设备容量 {
                return Err(io::Error::other("device trust limit reached"));
            }
            data.peers.push(DeviceTrust {
                key: proof.peer,
                name: name.to_owned(),
                project_access: Vec::new(),
            });
            Ok(())
        })
    }

    pub fn is_paired(&self, peer: &DeviceId) -> io::Result<bool> {
        let _lock = self.读取锁()?;
        Ok(self.read()?.peers.iter().any(|device| &device.key == peer))
    }

    /// This operation is local administration and must never be exposed as a
    /// remotely callable Agent command.
    pub fn set_project_access(
        &self,
        peer: &DeviceId,
        project: &str,
        capabilities: BTreeSet<DeviceCapability>,
    ) -> io::Result<()> {
        if !有效文本(project, 256) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid project identity",
            ));
        }
        self.update(|data| {
            let device = data
                .peers
                .iter_mut()
                .find(|entry| &entry.key == peer)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::PermissionDenied, "device is not paired")
                })?;
            device
                .project_access
                .retain(|entry| entry.project != project);
            if !capabilities.is_empty() {
                device.project_access.push(ProjectAccess {
                    project: project.to_owned(),
                    capabilities,
                });
            }
            Ok(())
        })
    }

    /// Read current policy for every effect, including over a reused connection.
    pub fn allows(
        &self,
        peer: &DeviceId,
        project: &str,
        capability: DeviceCapability,
    ) -> io::Result<bool> {
        let _lock = self.读取锁()?;
        Ok(self
            .read()?
            .peers
            .iter()
            .find(|device| &device.key == peer)
            .is_some_and(|device| {
                device.project_access.iter().any(|entry| {
                    entry.project == project && entry.capabilities.contains(&capability)
                })
            }))
    }

    /// Local setup for read-only clients. Other capabilities are retained.
    pub fn set_session_read(&self, peer: &DeviceId, project: &str, allow: bool) -> io::Result<()> {
        self.set_project_capability(peer, project, DeviceCapability::SessionsRead, allow)
    }

    /// Modifies one capability from a local administration entry point.
    pub fn set_project_capability(
        &self,
        peer: &DeviceId,
        project: &str,
        action: DeviceCapability,
        allow: bool,
    ) -> io::Result<()> {
        if !有效文本(project, 256) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.update(|data| {
            let device = data
                .peers
                .iter_mut()
                .find(|entry| &entry.key == peer)
                .ok_or(io::ErrorKind::PermissionDenied)?;
            match device
                .project_access
                .iter_mut()
                .find(|entry| entry.project == project)
            {
                Some(entry) if allow => {
                    entry.capabilities.insert(action);
                }
                Some(entry) => {
                    entry.capabilities.remove(&action);
                }
                None if allow => device.project_access.push(ProjectAccess {
                    project: project.to_owned(),
                    capabilities: BTreeSet::from([action]),
                }),
                None => {}
            }
            device
                .project_access
                .retain(|entry| !entry.capabilities.is_empty());
            Ok(())
        })
    }

    pub fn rename(&self, peer: &DeviceId, name: &str) -> io::Result<()> {
        if !有效文本(name, 128) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid device name",
            ));
        }
        self.update(|data| {
            let device = data
                .peers
                .iter_mut()
                .find(|entry| &entry.key == peer)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::PermissionDenied, "device is not paired")
                })?;
            device.name = name.to_owned();
            Ok(())
        })
    }

    pub fn revoke(&self, peer: &DeviceId) -> io::Result<()> {
        self.update(|data| {
            data.peers.retain(|entry| &entry.key != peer);
            Ok(())
        })
    }

    fn 锁文件(&self) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.directory.join("agent-device-trust.lock"))
    }

    fn 读取锁(&self) -> io::Result<File> {
        let file = self.锁文件()?;
        file.try_lock_shared().map_err(io::Error::from)?;
        Ok(file)
    }

    fn read(&self) -> io::Result<TrustData> {
        let file = match File::open(self.directory.join("agent-device-trust.json")) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(TrustData {
                    local: self.local,
                    version: 1,
                    peers: Vec::new(),
                });
            }
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        file.take(文件容量 + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > 文件容量 {
            return Err(io::Error::other("device trust file too large"));
        }
        let data: TrustData = serde_json::from_slice(&bytes)?;
        if data.version != 1 || data.local != self.local || data.peers.len() > 设备容量 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "device trust ownership or format does not match",
            ));
        }
        Ok(data)
    }

    fn update(&self, change: impl FnOnce(&mut TrustData) -> io::Result<()>) -> io::Result<()> {
        let _lock = self.锁文件()?;
        _lock.try_lock().map_err(io::Error::from)?;
        let mut data = self.read()?;
        change(&mut data)?;
        let bytes = serde_json::to_vec(&data)?;
        if bytes.len() as u64 > 文件容量 {
            return Err(io::Error::other("device trust file too large"));
        }
        let mut 随机 = [0; 8];
        getrandom::fill(&mut 随机)
            .map_err(|_| io::Error::other("cannot allocate trust state temporary file"))?;
        let 临时文件 = self.directory.join(format!(
            ".agent-trust-{:016x}.tmp",
            u64::from_le_bytes(随机)
        ));
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&临时文件)?;
        let write = file.write_all(&bytes).and_then(|()| file.sync_all());
        drop(file);
        let result = write
            .and_then(|()| fs::rename(&临时文件, self.directory.join("agent-device-trust.json")));
        if result.is_err() {
            let _ = fs::remove_file(临时文件);
        }
        result?;
        #[cfg(unix)]
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }
}

fn 有效文本(text: &str, upper: usize) -> bool {
    !text.trim().is_empty() && text.len() <= upper && !text.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_pairing::{Decision, PairingConnection, PairingCoordinator};

    #[test]
    fn 重新打开后核验绑定与限制并拒绝已撤销的密钥() {
        let mut random = [0; 8];
        getrandom::fill(&mut random).unwrap();
        let directory =
            std::env::temp_dir().join(format!("twinny-trust-{:016x}", u64::from_le_bytes(random)));
        fs::create_dir(&directory).unwrap();
        let local = [1; 32];
        let peer = [2; 32];
        let other = [3; 32];
        let store = DeviceTrustStore::open(&directory, local).unwrap();
        assert!(!store.is_paired(&peer).unwrap());
        let mut coordinator = PairingCoordinator::default();
        let connection = || PairingConnection::new(local, peer, [4; 32]).unwrap();
        coordinator.begin(connection()).unwrap();
        assert!(
            coordinator
                .decide_locally(&connection(), Decision::Accept)
                .unwrap()
                .is_none()
        );
        store
            .record(
                coordinator
                    .receive_peer(&connection(), Decision::Accept)
                    .unwrap()
                    .unwrap(),
                "笔记本",
            )
            .unwrap();
        let capability = DeviceCapability::AgentsSpawn;
        assert!(!store.allows(&peer, "wowtype", capability).unwrap());
        store
            .set_project_access(&peer, "wowtype", BTreeSet::from([capability]))
            .unwrap();
        let reopened = DeviceTrustStore::open(&directory, local).unwrap();
        let 并发读取 = reopened.读取锁().unwrap();
        assert!(reopened.is_paired(&peer).unwrap());
        assert!(reopened.allows(&peer, "wowtype", capability).unwrap());
        assert!(!reopened.allows(&peer, "twinny", capability).unwrap());
        assert!(reopened.revoke(&peer).is_err());
        drop(并发读取);
        assert!(DeviceTrustStore::open(&directory, other).is_err());
        reopened.revoke(&peer).unwrap();
        assert!(!store.allows(&peer, "wowtype", capability).unwrap());
        assert!(
            !DeviceTrustStore::open(&directory, local)
                .unwrap()
                .is_paired(&peer)
                .unwrap()
        );
        fs::remove_file(directory.join("agent-device-trust.json")).unwrap();
        fs::remove_file(directory.join("agent-device-trust.lock")).unwrap();
        fs::remove_dir(directory).unwrap();
    }
}
