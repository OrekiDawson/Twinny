use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use cap_primitives::fs::FollowSymlinks;
use cap_std::ambient_authority;
use cap_std::fs::{Dir, OpenOptions};
use serde_json::{Map, Value, json};

use crate::lark_upload::{上传已验证文件, 上传类型, 上传错误, 已验证文件};

#[derive(Clone, Copy)]
pub enum 资源 {
    Logo,
    Banner,
}

impl 资源 {
    fn 名称(self) -> &'static str {
        match self {
            Self::Logo => "logo",
            Self::Banner => "banner",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum 资源错误 {
    锁忙,
    存储不可用,
    结果未知,
    未派发,
    服务端拒绝,
    迁移阻断,
}

/// Read existing keys without changing the legacy cache or dispatching uploads.
pub fn 读取已有资源(目录: &Dir, 资源名: 资源) -> Result<String, 资源错误> {
    let 缓存 = 读取缓存(目录, Path::new("lark-assets.json"))
        .map_err(|_| 资源错误::存储不可用)?;
    let Some(条目) = 缓存["assets"].get(资源名.名称()) else {
        return Err(资源错误::迁移阻断);
    };
    if 条目.get("outcomeUnknown") == Some(&Value::Bool(true)) {
        return Err(资源错误::结果未知);
    }
    条目.get("imageKey")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_owned())
        .ok_or(资源错误::存储不可用)
}

struct 旧协议锁<'a> {
    目录: &'a Dir,
    名称: PathBuf,
}

impl Drop for 旧协议锁<'_> {
    fn drop(&mut self) {
        let _ = self.目录.remove_dir(&self.名称);
    }
}

/// Lock and cache paths must be on a trusted local filesystem. The lock file must
/// never be removed while any process can use this cache.
pub fn 上传资源(
    缓存路径: &Path,
    资源名: 资源,
    地址: &str,
    令牌: &str,
    文件名: &str,
    内容类型: &str,
    文件: 已验证文件,
    超时: Duration,
) -> Result<String, 资源错误> {
    处理资源(缓存路径, 资源名, || {
        let raw = 上传已验证文件(地址, 令牌, 文件名, 内容类型, 文件, 上传类型::图片, 超时)?;
        raw.get("data")
            .and_then(|v| v.get("image_key"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .ok_or(上传错误::结果未知)
    })
}

pub fn 上传资源目录(
    目录: &Dir,
    资源名: 资源,
    地址: &str,
    令牌: &str,
    文件名: &str,
    内容类型: &str,
    文件: 已验证文件,
    超时: Duration,
) -> Result<String, 资源错误> {
    处理目录(目录, Path::new("lark-assets.json"), 资源名, || {
        let raw = 上传已验证文件(地址, 令牌, 文件名, 内容类型, 文件, 上传类型::图片, 超时)?;
        raw.get("data")
            .and_then(|v| v.get("image_key"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .ok_or(上传错误::结果未知)
    })
}

fn 处理资源(
    缓存路径: &Path,
    资源名: 资源,
    上传: impl FnOnce() -> Result<String, 上传错误>,
) -> Result<String, 资源错误> {
    let 父目录 = 缓存路径
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or(资源错误::存储不可用)?;
    fs::create_dir_all(父目录).map_err(|_| 资源错误::存储不可用)?;
    let 目录 = Dir::open_ambient_dir(父目录, ambient_authority())
        .map_err(|_| 资源错误::存储不可用)?;
    let 名称 = 缓存路径.file_name().ok_or(资源错误::存储不可用)?;
    处理目录(&目录, Path::new(名称), 资源名, 上传)
}

fn 处理目录(
    目录: &Dir,
    缓存名: &Path,
    资源名: 资源,
    上传: impl FnOnce() -> Result<String, 上传错误>,
) -> Result<String, 资源错误> {
    let mut 旧锁名 = 缓存名.as_os_str().to_os_string();
    旧锁名.push(".lock");
    let 旧锁名 = PathBuf::from(旧锁名);
    match 目录.create_dir(&旧锁名) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(资源错误::锁忙),
        Err(_) => return Err(资源错误::存储不可用),
    }
    let _旧锁 = 旧协议锁 {
        目录, 名称: 旧锁名
    };
    #[cfg(windows)]
    let _旧锁句柄 = cap_primitives::fs::open_dir_nofollow(
        &目录
            .try_clone()
            .map_err(|_| 资源错误::存储不可用)?
            .into_std_file(),
        &_旧锁.名称,
    )
    .map_err(|_| 资源错误::存储不可用)?;
    let mut 锁名 = 缓存名.as_os_str().to_os_string();
    锁名.push(".owner");
    let mut 选项 = OpenOptions::new();
    选项.read(true).write(true).create(true).truncate(false);
    选项._cap_fs_ext_follow(FollowSymlinks::No);
    #[cfg(windows)]
    {
        use cap_std::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        选项.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    }
    let 锁 = 目录
        .open_with(锁名, &选项)
        .map_err(|_| 资源错误::存储不可用)?
        .into_std();
    if !锁.metadata().map_err(|_| 资源错误::存储不可用)?.is_file() {
        return Err(资源错误::存储不可用);
    }
    match 锁.try_lock() {
        Ok(()) => (),
        Err(std::fs::TryLockError::WouldBlock) => return Err(资源错误::锁忙),
        Err(_) => return Err(资源错误::存储不可用),
    }
    let mut 缓存 = 读取缓存(目录, 缓存名).map_err(|_| 资源错误::存储不可用)?;
    let 名称 = 资源名.名称();
    if let Some(条目) = 缓存["assets"].get(名称) {
        if 条目.get("outcomeUnknown") == Some(&Value::Bool(true)) {
            return Err(资源错误::结果未知);
        }
        if let Some(key) = 条目
            .get("imageKey")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            return Ok(key.trim().to_owned());
        }
        return Err(资源错误::存储不可用);
    }
    缓存["assets"][名称] = json!({"outcomeUnknown":true});
    保存缓存(目录, 缓存名, &缓存).map_err(|_| 资源错误::存储不可用)?;
    #[cfg(windows)]
    let 缓存保护 = {
        use cap_std::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        let mut options = OpenOptions::new();
        options
            .read(true)
            .share_mode(FILE_SHARE_READ)
            ._cap_fs_ext_follow(FollowSymlinks::No);
        let mut file = 目录
            .open_with(缓存名, &options)
            .map_err(|_| 资源错误::存储不可用)?;
        if !file.metadata().map_err(|_| 资源错误::存储不可用)?.is_file() {
            return Err(资源错误::存储不可用);
        }
        let mut bytes = Vec::new();
        (&mut file)
            .take(1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| 资源错误::存储不可用)?;
        if bytes.len() > 1024 * 1024
            || serde_json::from_slice::<Value>(&bytes).ok().as_ref() != Some(&缓存)
        {
            return Err(资源错误::存储不可用);
        }
        file
    };
    let 结果 = 上传();
    #[cfg(windows)]
    drop(缓存保护);
    match 结果 {
        Ok(key) if !key.trim().is_empty() => {
            缓存["assets"][名称] = json!({"imageKey":key});
            保存缓存(目录, 缓存名, &缓存).map_err(|_| 资源错误::结果未知)?;
            Ok(key)
        }
        Err(上传错误::参数无效) => {
            缓存["assets"].as_object_mut().unwrap().remove(名称);
            保存缓存(目录, 缓存名, &缓存).map_err(|_| 资源错误::结果未知)?;
            Err(资源错误::未派发)
        }
        Err(上传错误::服务端拒绝) => Err(资源错误::服务端拒绝),
        _ => Err(资源错误::结果未知),
    }
}

fn 读取缓存(目录: &Dir, 路径: &Path) -> io::Result<Value> {
    const 上限: usize = 1024 * 1024;
    let mut 选项 = OpenOptions::new();
    选项.read(true)._cap_fs_ext_follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        选项.custom_flags(nix::libc::O_NONBLOCK);
    }
    let file = match 目录.open_with(路径, &选项) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(json!({"version":1,"assets":{}}));
        }
        Err(e) => return Err(e),
    };
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    file.take((上限 + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > 上限 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut value: Value = serde_json::from_slice(&bytes)?;
    let object = value.as_object_mut().ok_or(io::ErrorKind::InvalidData)?;
    if object.get("version").is_some_and(|v| v != 1) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    object.entry("version").or_insert(json!(1));
    let assets = object.entry("assets").or_insert(Value::Object(Map::new()));
    let entries = assets.as_object().ok_or(io::ErrorKind::InvalidData)?;
    for name in ["logo", "banner"] {
        if let Some(v) = entries.get(name) {
            if !v.is_object()
                || !(v.get("outcomeUnknown") == Some(&Value::Bool(true))
                    || (v.get("outcomeUnknown").is_none()
                        && v.get("imageKey")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.trim().is_empty())))
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
    }
    Ok(value)
}

fn 保存缓存(目录: &Dir, 路径: &Path, 缓存: &Value) -> io::Result<()> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|e| io::Error::other(e.to_string()))?;
    let mut name = 路径.as_os_str().to_os_string();
    name.push(format!(".{:032x}.tmp", u128::from_le_bytes(random)));
    let 临时 = PathBuf::from(name);
    let mut 已创建 = false;
    let result = (|| {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = 目录.open_with(&临时, &opts)?;
        已创建 = true;
        serde_json::to_writer(&mut file, 缓存)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        目录.rename(&临时, 目录, 路径)?;
        #[cfg(unix)]
        目录.try_clone()?.into_std_file().sync_all()?;
        Ok(())
    })();
    if 已创建 {
        let _ = 目录.remove_file(临时);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};

    fn 目录() -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "twinny-asset-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        path
    }

    fn 清理目录(dir: PathBuf) {
        for name in ["cache.json", "cache.json.owner"] {
            match fs::remove_file(dir.join(name)) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => panic!("{e}"),
            }
        }
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn 兼容缓存与未派发恢复() {
        let dir = 目录();
        let path = dir.join("cache.json");
        fs::write(
            &path,
            br#"{"version":1,"assets":{"logo":{"imageKey":"old"}}}"#,
        )
        .unwrap();
        assert_eq!(
            处理资源(&path, 资源::Logo, || panic!("cached")),
            Ok("old".into())
        );
        assert_eq!(
            处理资源(&path, 资源::Banner, || Err(上传错误::参数无效)),
            Err(资源错误::未派发)
        );
        assert_eq!(
            处理资源(&path, 资源::Banner, || Ok("new".into())),
            Ok("new".into())
        );
        assert_eq!(
            处理资源(&path, 资源::Logo, || panic!("cached")),
            Ok("old".into())
        );
        清理目录(dir);
    }

    #[test]
    fn 不明结果和损坏缓存失败关闭() {
        let dir = 目录();
        let path = dir.join("cache.json");
        assert_eq!(
            处理资源(&path, 资源::Logo, || Err(上传错误::结果未知)),
            Err(资源错误::结果未知)
        );
        assert_eq!(
            处理资源(&path, 资源::Logo, || panic!("retry")),
            Err(资源错误::结果未知)
        );
        fs::write(&path, b"{").unwrap();
        assert_eq!(
            处理资源(&path, 资源::Banner, || panic!("corrupt")),
            Err(资源错误::存储不可用)
        );
        清理目录(dir);
    }

    #[test]
    fn 超限缓存失败关闭且不派发() {
        let dir = 目录();
        let path = dir.join("cache.json");
        let bytes = vec![b' '; 1024 * 1024 + 1];
        fs::write(&path, &bytes).unwrap();
        assert_eq!(
            处理资源(&path, 资源::Logo, || panic!("oversized cache dispatched")),
            Err(资源错误::存储不可用)
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
        清理目录(dir);
    }

    #[test]
    fn 实际上传夹具成功后复用缓存() {
        let dir = 目录();
        let path = dir.join("cache.json");
        let (address, server) = crate::lark_upload::tests::fixture(
            r#"{"code":0,"data":{"image_key":"real-key"}}"#,
            Duration::ZERO,
        );
        let result = 处理资源(&path, 资源::Logo, || {
            let body = 已验证文件::已读取字节(b"image".to_vec())?;
            let raw = crate::lark_upload::测试上传到指定地址(
                &address,
                "fixture-token",
                "logo.png",
                "image/png",
                body,
                上传类型::图片,
                Duration::from_secs(5),
            )?;
            Ok(raw["data"]["image_key"].as_str().unwrap().to_owned())
        });
        assert_eq!(result, Ok("real-key".into()));
        assert!(server.join().unwrap().windows(5).any(|w| w == b"image"));
        assert_eq!(
            处理资源(&path, 资源::Logo, || panic!("cached")),
            Ok("real-key".into())
        );
        清理目录(dir);
    }

    #[test]
    fn 正式入口拒绝目的地后可以恢复() {
        let dir = 目录();
        let path = dir.join("cache.json");
        let file = 已验证文件::已读取字节(vec![]).unwrap();
        assert_eq!(
            上传资源(
                &path,
                资源::Logo,
                "https://invalid.example",
                "token",
                "logo.png",
                "image/png",
                file,
                Duration::from_secs(1)
            ),
            Err(资源错误::未派发)
        );
        assert_eq!(
            处理资源(&path, 资源::Logo, || Ok("next".into())),
            Ok("next".into())
        );
        清理目录(dir);
    }

    #[test]
    fn 子进程夹具() {
        let Some(path) = std::env::var_os("TWINNY_ASSET_TEST_CACHE") else {
            return;
        };
        let _ = 处理资源(Path::new(&path), 资源::Logo, || {
            println!("ASSET_LOCK_HELD");
            std::io::stdout().flush().unwrap();
            loop {
                std::thread::park();
            }
        });
    }

    #[test]
    fn 跨进程竞争与崩溃后锁释放() {
        let dir = 目录();
        let path = dir.join("cache.json");
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "lark_asset_store::tests::子进程夹具",
                "--nocapture",
            ])
            .env("TWINNY_ASSET_TEST_CACHE", &path)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        loop {
            line.clear();
            assert_ne!(
                out.read_line(&mut line).unwrap(),
                0,
                "child exited before dispatch"
            );
            if line.contains("ASSET_LOCK_HELD") {
                break;
            }
        }
        assert_eq!(
            处理资源(&path, 资源::Logo, || panic!("concurrent")),
            Err(资源错误::锁忙)
        );
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(
            处理资源(&path, 资源::Logo, || panic!("stale legacy lock")),
            Err(资源错误::锁忙)
        );
        fs::remove_dir(dir.join("cache.json.lock")).unwrap();
        assert_eq!(
            处理资源(&path, 资源::Logo, || panic!("after crash")),
            Err(资源错误::结果未知)
        );
        assert_eq!(
            处理资源(&path, 资源::Banner, || Ok("banner".into())),
            Ok("banner".into())
        );
        清理目录(dir);
    }

    #[test]
    fn 旧协议锁阻断新进程() {
        let dir = 目录();
        let path = dir.join("cache.json");
        fs::create_dir(dir.join("cache.json.lock")).unwrap();
        assert_eq!(
            处理资源(&path, 资源::Logo, || panic!("legacy owner")),
            Err(资源错误::锁忙)
        );
        fs::remove_dir(dir.join("cache.json.lock")).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn 在途锁和缓存替换不能导致重复派发() {
        let dir = 目录();
        let path = dir.join("cache.json");
        let result = 处理资源(&path, 资源::Logo, || {
            let lock_dir = dir.join("cache.json.lock");
            let owner = dir.join("cache.json.owner");
            let cache = dir.join("cache.json");
            let renamed_lock = dir.join("old.lock");
            let renamed_owner = dir.join("old.owner");
            let renamed_cache = dir.join("old.cache");
            let renamed_dir = dir.with_extension("renamed");
            assert!(fs::rename(&dir, &renamed_dir).is_err());
            assert!(fs::rename(&lock_dir, &renamed_lock).is_err());
            assert!(fs::rename(&owner, &renamed_owner).is_err());
            assert!(fs::rename(&cache, &renamed_cache).is_err());
            assert!(fs::write(&cache, b"{}").is_err());
            assert_eq!(
                处理资源(&path, 资源::Logo, || panic!("duplicate dispatch")),
                Err(资源错误::锁忙)
            );
            Err(上传错误::结果未知)
        });
        assert_eq!(result, Err(资源错误::结果未知));
        清理目录(dir);
    }
}
