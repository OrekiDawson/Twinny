use cap_primitives::fs::FollowSymlinks;
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use std::io::{BufRead, Read};
use std::path::{Component, Path};
use std::time::Duration;

use crate::lark_asset_store::{self, 资源, 资源错误};
use crate::lark_upload::已验证文件;
use serde_json::{Value, json};

pub fn 执行(mut input: impl BufRead) -> Value {
    match 处理(&mut input) {
        Ok(key) => json!({"status":"ok","imageKey":key}),
        Err(资源错误::锁忙) => json!({"status":"busy"}),
        Err(资源错误::存储不可用) => json!({"status":"storage"}),
        Err(资源错误::结果未知) => json!({"status":"unknown"}),
        Err(资源错误::未派发) => json!({"status":"invalid"}),
        Err(资源错误::服务端拒绝) => json!({"status":"rejected"}),
        Err(资源错误::迁移阻断) => json!({"status":"migration_blocked"}),
    }
}

fn 处理(input: &mut impl BufRead) -> Result<String, 资源错误> {
    let mut header = Vec::new();
    input
        .by_ref()
        .take(16 * 1024 + 1)
        .read_until(b'\n', &mut header)
        .map_err(|_| 资源错误::未派发)?;
    if header.len() > 16 * 1024 || header.last() != Some(&b'\n') {
        return Err(资源错误::未派发);
    }
    let value: Value = serde_json::from_slice(&header).map_err(|_| 资源错误::未派发)?;
    let string = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_str)
            .ok_or(资源错误::未派发)
    };
    let home = Path::new(string("home")?);
    if !home.is_absolute()
        || home
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err(资源错误::未派发);
    }
    let root = Dir::open_ambient_dir(home, ambient_authority())
        .map_err(|_| 资源错误::存储不可用)?
        .into_std_file();
    let runtime = Dir::from_std_file(
        cap_primitives::fs::open_dir_nofollow(&root, Path::new("runtime"))
            .map_err(|_| 资源错误::存储不可用)?,
    );
    let asset = match string("asset")? {
        "logo" => 资源::Logo,
        "banner" => 资源::Banner,
        _ => return Err(资源错误::未派发),
    };
    let mut opts = OpenOptions::new();
    opts.read(true)._cap_fs_ext_follow(FollowSymlinks::No);
    #[cfg(windows)]
    {
        use cap_std::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        opts.share_mode(FILE_SHARE_READ);
    }
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        opts.custom_flags(nix::libc::O_NONBLOCK);
    }
    let mut marker = match runtime.open_with("lark-assets-migration-v1", &opts) {
        Ok(marker) => marker,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return lark_asset_store::读取已有资源(&runtime, asset);
        }
        Err(_) => return Err(资源错误::迁移阻断),
    };
    if !marker
        .metadata()
        .map_err(|_| 资源错误::存储不可用)?
        .is_file()
    {
        return Err(资源错误::存储不可用);
    }
    let mut marker_bytes = Vec::new();
    (&mut marker)
        .take(33)
        .read_to_end(&mut marker_bytes)
        .map_err(|_| 资源错误::存储不可用)?;
    if marker_bytes != b"old-instances-stopped-v1\n" {
        return Err(资源错误::迁移阻断);
    }
    let name = match asset {
        资源::Logo => "logo.png",
        资源::Banner => "banner.png",
    };
    let size = value
        .get("size")
        .and_then(Value::as_u64)
        .filter(|n| *n <= 30 * 1024 * 1024)
        .ok_or(资源错误::未派发)? as usize;
    let timeout = value
        .get("timeoutMs")
        .and_then(Value::as_u64)
        .filter(|n| (1..=120_000).contains(n))
        .ok_or(资源错误::未派发)?;
    let mut bytes = vec![0; size];
    input.read_exact(&mut bytes).map_err(|_| 资源错误::未派发)?;
    let file = 已验证文件::已读取字节(bytes).map_err(|_| 资源错误::未派发)?;
    lark_asset_store::上传资源目录(
        &runtime,
        asset,
        string("baseUrl")?,
        string("token")?,
        name,
        "image/png",
        file,
        Duration::from_millis(timeout),
    )
}
