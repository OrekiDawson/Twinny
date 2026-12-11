#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(all(windows, feature = "device-identity"))]
pub mod device_identity;

#[cfg(windows)]
#[path = "Windows进程.rs"]
#[allow(non_snake_case)]
mod Windows进程;

#[cfg(windows)]
#[path = "Windows用户启动通道.rs"]
mod windows_user_launch;

#[cfg(all(windows, feature = "device-identity"))]
pub use windows_user_launch::{创建设备目录, 打开设备目录, 核验设备存储权限};
#[cfg(windows)]
pub use windows_user_launch::{启动入口, 用户启动通道};

#[cfg(all(windows, feature = "device-identity"))]
pub fn 文件身份(文件: &std::fs::File) -> std::io::Result<(u64, [u8; 16])> {
    use std::{mem::MaybeUninit, os::windows::io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };

    let mut 信息 = MaybeUninit::<FILE_ID_INFO>::uninit();
    // SAFETY: 文件句柄仍有效，缓冲区按 FileIdInfo ABI 分配，成功才读取。
    let 成功 = unsafe {
        GetFileInformationByHandleEx(
            文件.as_raw_handle(),
            FileIdInfo,
            信息.as_mut_ptr().cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if 成功 == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: 系统已成功写入整个 FILE_ID_INFO。
    let 信息 = unsafe { 信息.assume_init() };
    Ok((信息.VolumeSerialNumber, 信息.FileId.Identifier))
}

#[cfg(windows)]
pub use Windows进程::{
    DirectProcessHandle, capture_known_job_processes, job_is_empty, terminate_job_processes,
    wait_for_known_processes,
};

#[cfg(windows)]
pub fn 持久替换文件(源: &std::path::Path, 目标: &std::path::Path) -> std::io::Result<()> {
    持久移动文件(源, 目标, true)
}

#[cfg(windows)]
pub fn 持久发布新文件(
    源: &std::path::Path, 目标: &std::path::Path
) -> std::io::Result<()> {
    持久移动文件(源, 目标, false)
}

#[cfg(windows)]
fn 持久移动文件(
    源: &std::path::Path,
    目标: &std::path::Path,
    替换: bool,
) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    if !源.is_absolute() || 源.parent() != 目标.parent() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let 原生路径 = |路径: &std::path::Path| {
        let 缓冲 = 路径.as_os_str().encode_wide().collect::<Vec<_>>();
        if 缓冲.contains(&0) {
            return Err(std::io::ErrorKind::InvalidInput);
        }
        Ok(缓冲.into_iter().chain([0]).collect::<Vec<_>>())
    };
    let 父目录 = 源
        .parent()
        .ok_or(std::io::ErrorKind::InvalidInput)?
        .canonicalize()?;
    let 源名 = 源.file_name().ok_or(std::io::ErrorKind::InvalidInput)?;
    let 目标名 = 目标.file_name().ok_or(std::io::ErrorKind::InvalidInput)?;
    let 源 = 原生路径(&父目录.join(源名))?;
    let 目标 = 原生路径(&父目录.join(目标名))?;
    let 选项 = if 替换 {
        MOVEFILE_WRITE_THROUGH | MOVEFILE_REPLACE_EXISTING
    } else {
        MOVEFILE_WRITE_THROUGH
    };
    // SAFETY: 参数在调用期间有效，均为无嵌入空字符的 UTF-16 路径。
    if unsafe { MoveFileExW(源.as_ptr(), 目标.as_ptr(), 选项) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
pub fn 系统目录() -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    let mut 缓冲 = vec![0u16; 32768];
    // 缓冲区有效且容量以 UTF-16 代码单元计数，返回值不包含终止符。
    let 长度 = unsafe { GetSystemDirectoryW(缓冲.as_mut_ptr(), 缓冲.len() as u32) } as usize;
    if 长度 == 0 || 长度 >= 缓冲.len() {
        return None;
    }
    Some(std::path::PathBuf::from(std::ffi::OsString::from_wide(
        &缓冲[..长度],
    )))
}
