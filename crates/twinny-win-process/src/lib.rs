#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(windows)]
#[path = "Windows进程.rs"]
#[allow(non_snake_case)]
mod Windows进程;

#[cfg(windows)]
pub use Windows进程::{
    DirectProcessHandle, capture_known_job_processes, job_is_empty, terminate_job_processes,
    wait_for_known_processes,
};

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
