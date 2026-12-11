//! Local device trust. The daemon opens this store under its own private data directory.

use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

use crate::agent_pairing::{ConfirmedPairing, DeviceId, 有效期};

const 文件容量: u64 = 256 * 1024;
const 设备容量: usize = 128;
const 锁等待上限: Duration = Duration::from_secs(2);
pub(crate) const 信任文件: &str = "agent-device-trust.json";
#[cfg(any(test, all(any(unix, windows), feature = "agent-link-lan")))]
pub(crate) const 旧暂存文件: &str = "agent-device-pending-pairings.json";
pub(crate) const 暂存文件: &str = "agent-device-pending-pairings-v2.json";
pub(crate) const 配对代次目录: &str = "agent-device-pairing-generations";
pub(crate) const 旧配对代次文件: &str = "agent-device-pairing-generation.json";

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceCapability {
    SessionsRead,
    MessagesSend,
    AgentsSpawn,
    TasksRun,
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
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct 待完成配对 {
    key: DeviceId,
    name: String,
    request: [u8; 32],
    expires_at: u64,
    #[serde(rename = "generation")]
    配对代次: [u8; 16],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct 配对版本记录 {
    local: DeviceId,
    #[serde(rename = "peer")]
    对端: DeviceId,
    #[serde(rename = "generation")]
    配对代次: [u8; 16],
}

#[derive(Serialize)]
struct 旧配对版本记录 {
    #[serde(rename = "local")]
    本机: DeviceId,
    #[serde(rename = "generation")]
    配对代次: [u8; 16],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TrustData {
    version: u8,
    local: DeviceId,
    peers: Vec<DeviceTrust>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct 配对暂存库 {
    version: u8,
    local: DeviceId,
    records: Vec<待完成配对>,
}

pub struct DeviceTrustStore {
    directory: PathBuf,
    local: DeviceId,
    #[cfg(all(windows, feature = "agent-link-lan"))]
    _目录句柄: File,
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
        #[cfg(all(windows, feature = "agent-link-lan"))]
        let 目录句柄 = twinny_win_process::打开设备目录(directory)?;
        let store = Self {
            directory: directory.canonicalize()?,
            local,
            #[cfg(all(windows, feature = "agent-link-lan"))]
            _目录句柄: 目录句柄,
        };
        let _lock = store.获取锁(false)?;
        store.read()?;
        Ok(store)
    }

    /// 持久保存本次双端确认的待完成记录。暂存记录不参与身份验证和权限检查。
    pub fn 暂存配对(
        &self,
        配对凭证: &ConfirmedPairing,
        设备名称: &str,
        配对版本: [u8; 16],
    ) -> io::Result<()> {
        if 配对凭证.local != self.local || !有效文本(设备名称, 128) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid paired device",
            ));
        }
        let _锁 = self.获取锁(true)?;
        #[cfg(all(windows, feature = "agent-link-lan"))]
        let _代次目录 = self.打开配对代次目录()?;
        if self.读配对版本文件(&配对凭证.peer)? != 配对版本 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let 信任 = self.read()?;
        if 信任.peers.iter().any(|entry| entry.key == 配对凭证.peer) {
            return Ok(());
        }
        let mut 暂存库 = self.读取暂存库()?;
        let 当前 = 配对时间()?;
        暂存库.records.retain(|entry| {
            entry.expires_at > 当前
                && entry.key != 配对凭证.peer
                && !matches!(
                    self.读配对版本文件(&entry.key),
                    Ok(代次) if 代次 != entry.配对代次
                )
        });
        if 信任.peers.len() >= 设备容量 || 暂存库.records.len() >= 设备容量 {
            return Err(io::Error::other("device trust limit reached"));
        }
        暂存库.records.push(待完成配对 {
            key: 配对凭证.peer,
            name: 设备名称.to_owned(),
            request: 配对凭证.请求,
            expires_at: 当前 + 有效期.as_secs(),
            配对代次: 配对版本,
        });
        self.写入记录(暂存文件, &暂存库)
    }

    /// 仅在本次连接已确认对端也完成暂存后调用。新设备仍需单独授权项目和动作。
    pub fn 启用配对(
        &self, 配对凭证: ConfirmedPairing, 配对版本: [u8; 16]
    ) -> io::Result<()> {
        if 配对凭证.local != self.local {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let _锁 = self.获取锁(true)?;
        self.核对配对版本(&配对凭证.peer, 配对版本)?;
        let mut 信任 = self.read()?;
        if 信任.peers.iter().any(|entry| entry.key == 配对凭证.peer) {
            return Ok(());
        }
        if 信任.peers.len() >= 设备容量 {
            return Err(io::Error::other("device trust limit reached"));
        }
        let mut 暂存库 = self.读取暂存库()?;
        let 当前 = 配对时间()?;
        let 位置 = 暂存库
            .records
            .iter()
            .position(|entry| {
                entry.key == 配对凭证.peer
                    && entry.request == 配对凭证.请求
                    && entry.expires_at > 当前
                    && entry.配对代次 == 配对版本
            })
            .ok_or(io::ErrorKind::PermissionDenied)?;
        let 配对 = 暂存库.records.remove(位置);
        self.写入记录(暂存文件, &暂存库)?;
        信任.peers.push(DeviceTrust {
            key: 配对.key,
            name: 配对.name,
            project_access: Vec::new(),
        });
        self.写入记录(信任文件, &信任)
    }

    pub fn is_paired(&self, peer: &DeviceId) -> io::Result<bool> {
        let _lock = self.获取锁(false)?;
        Ok(self.read()?.peers.iter().any(|device| &device.key == peer))
    }

    #[cfg(feature = "agent-link-lan")]
    pub(crate) fn 已配对设备(&self) -> io::Result<Vec<(DeviceId, String)>> {
        let _锁 = self.获取锁(false)?;
        Ok(self
            .read()?
            .peers
            .into_iter()
            .map(|设备| (设备.key, 设备.name))
            .collect())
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
        let _lock = self.获取锁(false)?;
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
        let _锁 = self.获取锁(true)?;
        let mut 信任 = self.read()?;
        // 只使目标设备的旧握手作废。撤权不读取可能损坏的暂存库。
        let mut 版本 = [0; 16];
        getrandom::fill(&mut 版本)
            .map_err(|_| io::Error::other("cannot advance pairing generation"))?;
        fs::create_dir_all(self.directory.join(配对代次目录))?;
        #[cfg(all(windows, feature = "agent-link-lan"))]
        let _代次目录 = twinny_win_process::打开设备目录(&self.directory.join(配对代次目录))?;
        self.写入记录(
            &代次路径(peer),
            &配对版本记录 {
                local: self.local,
                对端: *peer,
                配对代次: 版本,
            },
        )?;
        // 旧开发版由同一把锁保护。更新其全局代次，避免旧进程提交撤权前的凭证。
        self.写入记录(
            旧配对代次文件,
            &旧配对版本记录 {
                本机: self.local,
                配对代次: 版本,
            },
        )?;
        信任.peers.retain(|entry| &entry.key != peer);
        self.写入记录(信任文件, &信任)
    }

    #[cfg(any(feature = "agent-link-lan", test))]
    pub(crate) fn 配对版本(&self, 对端: &DeviceId) -> io::Result<[u8; 16]> {
        let _锁 = self.获取锁(false)?;
        self.读配对版本(对端)
    }

    fn 核对配对版本(&self, 对端: &DeviceId, 版本: [u8; 16]) -> io::Result<()> {
        if self.读配对版本(对端)? != 版本 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }

    fn 读配对版本(&self, 对端: &DeviceId) -> io::Result<[u8; 16]> {
        #[cfg(all(windows, feature = "agent-link-lan"))]
        let _代次目录 = self.打开配对代次目录()?;
        self.读配对版本文件(对端)
    }

    #[cfg(all(windows, feature = "agent-link-lan"))]
    fn 打开配对代次目录(&self) -> io::Result<Option<File>> {
        match twinny_win_process::打开设备目录(&self.directory.join(配对代次目录)) {
            Ok(目录) => Ok(Some(目录)),
            Err(错误) if 错误.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(错误) => Err(错误),
        }
    }

    fn 读配对版本文件(&self, 对端: &DeviceId) -> io::Result<[u8; 16]> {
        match self.读取记录::<配对版本记录>(&代次路径(对端))? {
            None => Ok([0; 16]),
            Some(记录) if 记录.local == self.local && &记录.对端 == 对端 => {
                Ok(记录.配对代次)
            }
            Some(_) => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    fn 获取锁(&self, 写入: bool) -> io::Result<File> {
        let mut 选项 = OpenOptions::new();
        选项.read(true).write(true).create(true).truncate(false);
        let file = 打开信任文件(&mut 选项, &self.directory.join("agent-device-trust.lock"))?;
        let 截止 = Instant::now() + 锁等待上限;
        loop {
            let 结果 = if 写入 {
                file.try_lock()
            } else {
                file.try_lock_shared()
            };
            match 结果 {
                Ok(()) => return Ok(file),
                Err(fs::TryLockError::WouldBlock) if Instant::now() < 截止 => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(fs::TryLockError::WouldBlock) => return Err(io::ErrorKind::TimedOut.into()),
                Err(fs::TryLockError::Error(错误)) => return Err(错误),
            }
        }
    }

    fn read(&self) -> io::Result<TrustData> {
        let data = self.读取记录(信任文件)?.unwrap_or_else(|| TrustData {
            local: self.local,
            version: 1,
            peers: Vec::new(),
        });
        if data.version != 1 || data.local != self.local || data.peers.len() > 设备容量 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "device trust ownership or format does not match",
            ));
        }
        Ok(data)
    }

    fn 读取暂存库(&self) -> io::Result<配对暂存库> {
        let data = self.读取记录(暂存文件)?.unwrap_or_else(|| 配对暂存库 {
            local: self.local,
            version: 2,
            records: Vec::new(),
        });
        if data.version != 2 || data.local != self.local || data.records.len() > 设备容量 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "pending pairing ownership or format does not match",
            ));
        }
        Ok(data)
    }

    fn 读取记录<T: DeserializeOwned>(&self, 文件名: &str) -> io::Result<Option<T>> {
        let file =
            match 打开信任文件(OpenOptions::new().read(true), &self.directory.join(文件名))
            {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
            };
        let mut bytes = Vec::new();
        file.take(文件容量 + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > 文件容量 {
            return Err(io::Error::other("device trust file too large"));
        }
        Ok(Some(serde_json::from_slice(&bytes)?))
    }

    fn update(&self, change: impl FnOnce(&mut TrustData) -> io::Result<()>) -> io::Result<()> {
        let _lock = self.获取锁(true)?;
        let mut data = self.read()?;
        change(&mut data)?;
        self.写入记录(信任文件, &data)
    }

    fn 写入记录(&self, 文件名: &str, 数据: &impl Serialize) -> io::Result<()> {
        let 记录字节 = serde_json::to_vec(数据)?;
        if 记录字节.len() as u64 > 文件容量 {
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
        let write = file.write_all(&记录字节).and_then(|()| file.sync_all());
        drop(file);
        let 目标 = self.directory.join(文件名);
        let result = write.and_then(|()| fs::rename(&临时文件, &目标));
        if result.is_err() {
            let _ = fs::remove_file(临时文件);
        }
        result?;
        #[cfg(unix)]
        {
            if let Some(上级) = 目标.parent().filter(|路径| *路径 != self.directory) {
                File::open(上级)?.sync_all()?;
            }
            File::open(&self.directory)?.sync_all()?;
        }
        Ok(())
    }
}

fn 打开信任文件(选项: &mut OpenOptions, 路径: &Path) -> io::Result<File> {
    #[cfg(all(windows, feature = "agent-link-lan"))]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        选项.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let 文件 = 选项.open(路径)?;
    #[cfg(all(windows, feature = "agent-link-lan"))]
    twinny_win_process::核验设备存储权限(&文件)?;
    Ok(文件)
}

fn 代次路径(对端: &DeviceId) -> String {
    format!("{配对代次目录}/{:x}.json", Sha256::digest(对端))
}

fn 配对时间() -> io::Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .map_err(io::Error::other)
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
        #[cfg(all(windows, feature = "agent-link-lan"))]
        twinny_win_process::创建设备目录(&directory).unwrap();
        #[cfg(not(all(windows, feature = "agent-link-lan")))]
        fs::create_dir(&directory).unwrap();
        let local = [1; 32];
        let peer = [2; 32];
        let other = [3; 32];
        let store = DeviceTrustStore::open(&directory, local).unwrap();
        assert!(!store.is_paired(&peer).unwrap());
        let 确认证据 = |对端, 握手| {
            let mut coordinator = PairingCoordinator::default();
            let connection = PairingConnection::new(local, 对端, [握手; 32]).unwrap();
            coordinator.begin(connection.clone()).unwrap();
            coordinator
                .decide_locally(&connection, Decision::Accept)
                .unwrap();
            coordinator
                .receive_peer(&connection, Decision::Accept)
                .unwrap()
                .unwrap()
        };
        let 首次 = 确认证据(peer, 4);
        let 旧版本 = store.配对版本(&peer).unwrap();
        store.暂存配对(&首次, "笔记本", 旧版本).unwrap();
        assert!(!directory.join(信任文件).exists());
        let reopened = DeviceTrustStore::open(&directory, local).unwrap();
        let capability = DeviceCapability::AgentsSpawn;
        assert!(!reopened.is_paired(&peer).unwrap());
        assert!(
            reopened
                .set_project_access(&peer, "wowtype", BTreeSet::from([capability]))
                .is_err()
        );

        let 新配对 = 确认证据(peer, 5);
        reopened.暂存配对(&新配对, "笔记本", 旧版本).unwrap();
        assert!(reopened.启用配对(首次, 旧版本).is_err());
        reopened.revoke(&peer).unwrap();
        let 旧记录: serde_json::Value =
            serde_json::from_slice(&fs::read(directory.join(旧配对代次文件)).unwrap()).unwrap();
        assert_ne!(旧记录["generation"], serde_json::json!(旧版本));
        assert!(reopened.暂存配对(&新配对, "笔记本", 旧版本).is_err());
        assert!(reopened.启用配对(新配对, 旧版本).is_err());
        let 新版本 = reopened.配对版本(&peer).unwrap();
        let 成功配对 = 确认证据(peer, 6);
        reopened.暂存配对(&成功配对, "笔记本", 新版本).unwrap();
        reopened.启用配对(成功配对, 新版本).unwrap();
        assert!(!store.allows(&peer, "wowtype", capability).unwrap());
        store
            .set_project_access(&peer, "wowtype", BTreeSet::from([capability]))
            .unwrap();
        let 信任原文 = fs::read(directory.join(信任文件)).unwrap();
        let 待完成 = 确认证据(other, 7);
        let 其他代次 = store.配对版本(&other).unwrap();
        fs::write(directory.join(旧暂存文件), b"legacy pairing record").unwrap();
        store.暂存配对(&待完成, "其他设备", 其他代次).unwrap();
        assert_eq!(
            fs::read(directory.join(旧暂存文件)).unwrap(),
            b"legacy pairing record"
        );
        assert_eq!(fs::read(directory.join(信任文件)).unwrap(), 信任原文);
        let 暂存路径 = directory.join(暂存文件);
        let 原暂存记录 = fs::read(&暂存路径).unwrap();
        fs::write(&暂存路径, b"damaged").unwrap();
        drop(reopened);
        let reopened = DeviceTrustStore::open(&directory, local).unwrap();
        assert!(reopened.is_paired(&peer).unwrap());
        assert!(reopened.allows(&peer, "wowtype", capability).unwrap());
        assert!(!reopened.allows(&peer, "twinny", capability).unwrap());
        assert!(DeviceTrustStore::open(&directory, other).is_err());
        let 共享锁 = reopened.获取锁(false).unwrap();
        assert!(store.allows(&peer, "wowtype", capability).unwrap());
        std::thread::scope(|作用域| {
            let (开始撤销, 等待撤销) = std::sync::mpsc::channel();
            let 信任库 = &reopened;
            let 撤销 = 作用域.spawn(move || {
                开始撤销.send(()).unwrap();
                信任库.revoke(&peer)
            });
            等待撤销.recv().unwrap();
            std::thread::sleep(Duration::from_millis(30));
            drop(共享锁);
            撤销.join().unwrap().unwrap();
        });
        assert!(!store.allows(&peer, "wowtype", capability).unwrap());
        fs::write(&暂存路径, 原暂存记录).unwrap();
        reopened.启用配对(待完成, 其他代次).unwrap();
        assert!(reopened.is_paired(&other).unwrap());
        assert!(
            !DeviceTrustStore::open(&directory, local)
                .unwrap()
                .is_paired(&peer)
                .unwrap()
        );
        fs::remove_file(directory.join(信任文件)).unwrap();
        fs::remove_file(directory.join(暂存文件)).unwrap();
        fs::remove_file(directory.join(旧暂存文件)).unwrap();
        fs::remove_file(directory.join(旧配对代次文件)).unwrap();
        fs::remove_file(directory.join(代次路径(&peer))).unwrap();
        fs::remove_dir(directory.join(配对代次目录)).unwrap();
        fs::remove_file(directory.join("agent-device-trust.lock")).unwrap();
        drop((reopened, store));
        fs::remove_dir(directory).unwrap();
    }
}
