use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::time::Duration;

use windows_sys::Win32::Foundation::{WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};

/// A clonable handle to a direct child process, independent of the child wrapper's lifetime.
#[derive(Clone, Debug)]
pub struct DirectProcessHandle(Arc<OwnedHandle>);

impl DirectProcessHandle {
    pub fn open(process_id: u32) -> io::Result<Self> {
        // SAFETY: OpenProcess returns a new owned handle when non-null.
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, process_id) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: `handle` is a valid, newly opened process handle and is converted exactly once.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle.cast()) };
        Ok(Self(Arc::new(handle)))
    }

    /// Terminates the direct process and waits a bounded time for the OS process handle to signal.
    pub fn terminate_and_wait(&self, timeout: Duration) -> io::Result<()> {
        let handle = self.0.as_raw_handle().cast();
        // SAFETY: the owned handle remains alive for this call and grants PROCESS_TERMINATE.
        if unsafe { TerminateProcess(handle, 1) } == 0 {
            let terminate_error = io::Error::last_os_error();
            // A concurrent exit is already a successful cleanup outcome.
            // SAFETY: the owned handle remains alive and grants SYNCHRONIZE.
            if unsafe { WaitForSingleObject(handle, 0) } == WAIT_OBJECT_0 {
                return Ok(());
            }
            return Err(terminate_error);
        }

        let timeout_ms = timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32;
        // SAFETY: the owned handle remains alive and grants SYNCHRONIZE.
        match unsafe { WaitForSingleObject(handle, timeout_ms) } {
            WAIT_OBJECT_0 => Ok(()),
            WAIT_TIMEOUT => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("direct process did not exit within {timeout:?} after termination"),
            )),
            WAIT_FAILED => Err(io::Error::last_os_error()),
            result => Err(io::Error::other(format!(
                "unexpected process wait result: {result}"
            ))),
        }
    }
}
