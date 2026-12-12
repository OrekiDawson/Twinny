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

#[cfg(all(windows, feature = "device-identity"))]
pub fn 发布目录内文件(
    目录: &cap_std::fs::Dir,
    暂存: &std::path::Path,
    目标: &std::path::Path,
    内容: &[&[u8]],
) -> std::io::Result<()> {
    use cap_std::fs::{OpenOptions, OpenOptionsExt};
    use std::io::Write;
    use windows_sys::Win32::{
        Foundation::GENERIC_WRITE,
        Storage::FileSystem::{DELETE, FILE_FLAG_OPEN_REPARSE_POINT, READ_CONTROL},
    };
    let mut 文件 = 目录
        .open_with(
            暂存,
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .access_mode(GENERIC_WRITE | DELETE | READ_CONTROL)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT),
        )?
        .into_std();
    let 结果 = (|| {
        核验设备存储权限(&文件)?;
        for 部分 in 内容 {
            文件.write_all(部分)?;
        }
        同目录替换文件(&文件, 目标.as_os_str())
    })();
    if 结果.is_err() {
        let _ = 关闭时删除文件(&文件);
    }
    结果
}

#[cfg(all(windows, feature = "device-identity"))]
fn 同目录替换文件(文件: &std::fs::File, 名称: &std::ffi::OsStr) -> std::io::Result<()> {
    use std::{
        io,
        os::windows::{ffi::OsStrExt, io::AsRawHandle},
        path::{Component, Path},
    };
    use windows_sys::{
        Wdk::Storage::FileSystem::{
            FILE_RENAME_INFORMATION, FileRenameInformation, NtSetInformationFile,
        },
        Win32::{Foundation::RtlNtStatusToDosError, System::IO::IO_STATUS_BLOCK},
    };

    #[repr(C)]
    struct 同目录重命名信息 {
        替换现有文件: u32,
        目标目录: *mut std::ffi::c_void,
        文件名字节数: u32,
        文件名: [u16; 256],
    }

    const {
        assert!(
            std::mem::offset_of!(同目录重命名信息, 文件名)
                == std::mem::offset_of!(FILE_RENAME_INFORMATION, FileName)
        );
    }

    let 宽名称: Vec<u16> = 名称.encode_wide().collect();
    if !matches!(Path::new(名称).components().next(), Some(Component::Normal(段)) if 段 == 名称)
        || 宽名称.len() > 255
        || 宽名称.iter().any(|字符| matches!(*字符, 0 | 47 | 58 | 92))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut 信息 = 同目录重命名信息 {
        替换现有文件: 1,
        目标目录: std::ptr::null_mut(),
        文件名字节数: (宽名称.len() * size_of::<u16>()) as u32,
        文件名: [0; 256],
    };
    信息.文件名[..宽名称.len()].copy_from_slice(&宽名称);
    let mut 状态块 = IO_STATUS_BLOCK::default();
    // SAFETY: 文件由发布目录内文件同步打开并保持有效，缓冲区符合 FILE_RENAME_INFORMATION ABI。
    // 裸文件名和空目录句柄使 NT 在源句柄所属目录内重命名。
    let 状态 = unsafe {
        NtSetInformationFile(
            文件.as_raw_handle(),
            &mut 状态块,
            std::ptr::from_ref(&信息).cast(),
            size_of::<同目录重命名信息>() as u32,
            FileRenameInformation,
        )
    };
    if 状态 == 0 {
        return Ok(());
    }
    // SAFETY: 将系统返回的 NTSTATUS 转成 Win32 错误码。
    Err(io::Error::from_raw_os_error(
        unsafe { RtlNtStatusToDosError(状态) } as i32,
    ))
}

#[cfg(all(windows, feature = "device-identity"))]
pub fn 删除目录内文件(
    目录: &cap_std::fs::Dir,
    名称: &std::path::Path,
) -> std::io::Result<()> {
    use cap_std::fs::{OpenOptions, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    };
    let 文件 = 目录
        .open_with(
            名称,
            OpenOptions::new()
                .access_mode(DELETE | FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT),
        )?
        .into_std();
    if !文件.metadata()?.is_file() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    关闭时删除文件(&文件)
}

#[cfg(all(windows, feature = "device-identity"))]
fn 关闭时删除文件(文件: &std::fs::File) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
    };
    let 信息 = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: 有效文件句柄和固定大小的 FILE_DISPOSITION_INFO 在调用期间存活。
    if unsafe {
        SetFileInformationByHandle(
            文件.as_raw_handle(),
            FileDispositionInfo,
            std::ptr::from_ref(&信息).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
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
