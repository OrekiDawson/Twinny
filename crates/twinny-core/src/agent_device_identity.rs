//! 设备身份持久化。只在本机读取私钥，配对交换公钥。

use std::{
    fs::{self, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    path::Path,
};

use iroh::SecretKey;
use zeroize::Zeroizing;

use crate::agent_trust::{
    信任文件, 旧暂存文件, 旧配对代次文件, 暂存文件, 配对代次目录
};

const KEY_FILE: &str = "agent-device-identity.key";
const MAX_BYTES: u64 = 8 * 1024;

/// 目录由宿主为当前用户创建。已有信任记录的设备丢失密钥时须显式恢复。
pub(crate) fn load_or_create(directory: &Path) -> io::Result<SecretKey> {
    if !directory.is_absolute() {
        return Err(ErrorKind::InvalidInput.into());
    }
    #[cfg(windows)]
    let _目录句柄 = match twinny_win_process::打开设备目录(directory) {
        Ok(句柄) => 句柄,
        Err(错误) if 错误.kind() == ErrorKind::NotFound => {
            match twinny_win_process::创建设备目录(directory) {
                Ok(()) => {}
                Err(错误) if 错误.kind() == ErrorKind::AlreadyExists => {}
                Err(错误) => return Err(错误),
            }
            twinny_win_process::打开设备目录(directory)?
        }
        Err(错误) => return Err(错误),
    };
    if !fs::symlink_metadata(directory)?.is_dir() {
        return Err(ErrorKind::InvalidInput.into());
    }
    let directory = directory.canonicalize()?;
    #[cfg(unix)]
    check_private(&fs::metadata(&directory)?)?;

    let path = directory.join(KEY_FILE);
    match load(&path) {
        Ok(key) => return Ok(key),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    核对设备尚未初始化(&directory)?;

    let secret = SecretKey::generate();
    let bytes = Zeroizing::new(secret.to_bytes());
    let stored = encode(&bytes)?;
    let mut random = [0; 8];
    getrandom::fill(&mut random)
        .map_err(|_| io::Error::other("device identity staging unavailable"))?;
    let staged = directory.join(format!(
        ".agent-identity-{:016x}.tmp",
        u64::from_le_bytes(random)
    ));
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&staged)?;
    let written = file
        .write_all(stored.as_slice())
        .and_then(|()| file.sync_all());
    drop(file);
    let installed = written.and_then(|()| renamest::rename_exclusive(&staged, &path));
    if installed.is_err() {
        let _ = fs::remove_file(&staged);
    }
    match installed {
        Ok(()) => {
            #[cfg(unix)]
            fs::File::open(&directory)?.sync_all()?;
            Ok(secret)
        }
        Err(error) if error.kind() == ErrorKind::AlreadyExists => load(&path),
        Err(error) => Err(error),
    }
}

pub(crate) fn 读取已有设备密钥(目录: &Path) -> io::Result<Option<SecretKey>> {
    if !目录.is_absolute() {
        return Err(ErrorKind::InvalidInput.into());
    }
    let 属性 = match fs::symlink_metadata(目录) {
        Ok(属性) => 属性,
        Err(错误) if 错误.kind() == ErrorKind::NotFound => return Ok(None),
        Err(错误) => return Err(错误),
    };
    if !属性.is_dir() {
        return Err(ErrorKind::InvalidInput.into());
    }
    #[cfg(windows)]
    let _目录句柄 = twinny_win_process::打开设备目录(目录)?;
    #[cfg(unix)]
    check_private(&属性)?;
    let 目录 = 目录.canonicalize()?;
    match load(&目录.join(KEY_FILE)) {
        Ok(密钥) => Ok(Some(密钥)),
        Err(错误) if 错误.kind() == ErrorKind::NotFound => {
            核对设备尚未初始化(&目录)?;
            Ok(None)
        }
        Err(错误) => Err(错误),
    }
}

fn 核对设备尚未初始化(目录: &Path) -> io::Result<()> {
    for 文件名 in [信任文件, 旧暂存文件, 旧配对代次文件, 暂存文件, 配对代次目录]
    {
        match fs::symlink_metadata(目录.join(文件名)) {
            Ok(_) => {
                return Err(io::Error::new(
                    ErrorKind::NotFound,
                    "device key lost; pair the device again",
                ));
            }
            Err(错误) if 错误.kind() == ErrorKind::NotFound => {}
            Err(错误) => return Err(错误),
        }
    }
    Ok(())
}

fn load(path: &Path) -> io::Result<SecretKey> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut 选项 = OpenOptions::new();
    选项.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        选项.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = 选项.open(path)?;
    #[cfg(windows)]
    twinny_win_process::核验设备存储权限(&file)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(ErrorKind::InvalidData.into());
    }
    #[cfg(unix)]
    check_private(&metadata)?;
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(ErrorKind::InvalidData.into());
    }
    let secret = 解码设备密钥(&bytes)?;
    Ok(SecretKey::from_bytes(&secret))
}

#[cfg(unix)]
fn check_private(metadata: &fs::Metadata) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    if metadata.uid() == nix::unistd::geteuid().as_raw() && metadata.mode() & 0o077 == 0 {
        Ok(())
    } else {
        Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "device identity requires private owner access",
        ))
    }
}

fn encode(key: &[u8; 32]) -> io::Result<Zeroizing<Vec<u8>>> {
    #[cfg(windows)]
    let value = twinny_win_process::device_identity::封存(key)?;
    #[cfg(unix)]
    let value = key.to_vec();
    Ok(Zeroizing::new(value))
}

fn 解码设备密钥(bytes: &[u8]) -> io::Result<Zeroizing<[u8; 32]>> {
    #[cfg(windows)]
    {
        twinny_win_process::device_identity::解封(bytes)
    }
    #[cfg(unix)]
    {
        if bytes.len() != 32 {
            return Err(ErrorKind::InvalidData.into());
        }
        let mut secret = Zeroizing::new([0; 32]);
        secret.copy_from_slice(bytes);
        Ok(secret)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 设备重启复用身份且损坏或丢失时保留证据() {
        let mut random = [0; 8];
        getrandom::fill(&mut random).unwrap();
        let root = std::env::temp_dir().join(format!(
            "twinny-identity-{:016x}",
            u64::from_le_bytes(random)
        ));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        }
        #[cfg(windows)]
        twinny_win_process::创建设备目录(&root).unwrap();
        let barrier = std::sync::Barrier::new(2);
        let first = std::thread::scope(|scope| {
            let parallel = scope.spawn(|| {
                barrier.wait();
                load_or_create(&root)
            });
            barrier.wait();
            let first = load_or_create(&root).unwrap();
            assert_eq!(parallel.join().unwrap().unwrap().public(), first.public());
            first
        });
        assert_eq!(load_or_create(&root).unwrap().public(), first.public());
        #[cfg(windows)]
        assert_ne!(
            fs::read(root.join(KEY_FILE)).unwrap().as_slice(),
            &first.to_bytes()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = root.join(KEY_FILE);
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(
                load_or_create(&root).unwrap_err().kind(),
                ErrorKind::PermissionDenied
            );
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        fs::write(root.join(KEY_FILE), b"corrupted").unwrap();
        assert!(load_or_create(&root).is_err());
        assert_eq!(fs::read(root.join(KEY_FILE)).unwrap(), b"corrupted");
        fs::remove_file(root.join(KEY_FILE)).unwrap();
        for 文件名 in [信任文件, 旧暂存文件, 旧配对代次文件, 暂存文件, 配对代次目录]
        {
            fs::write(root.join(文件名), b"previous trust").unwrap();
            assert_eq!(
                load_or_create(&root).unwrap_err().kind(),
                ErrorKind::NotFound
            );
            fs::remove_file(root.join(文件名)).unwrap();
        }
        assert!(!root.join(KEY_FILE).exists());
        fs::remove_dir_all(root).unwrap();
    }
}
