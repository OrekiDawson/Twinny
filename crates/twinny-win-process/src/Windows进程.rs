use std::io;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::JobObjects::{
    IsProcessInJob, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_PROCESS_ID_LIST,
    JobObjectBasicAccountingInformation, JobObjectBasicProcessIdList, QueryInformationJobObject,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};

/// A clonable handle to a direct child process, independent of the child wrapper's lifetime.
#[derive(Clone, Debug)]
pub struct DirectProcessHandle(Arc<OwnedHandle>);

impl DirectProcessHandle {
    /// Returns the ID of the process represented by this owned handle.
    pub fn process_id(&self) -> io::Result<u32> {
        // SAFETY: the owned handle remains valid and grants query access.
        let id = unsafe { GetProcessId(self.0.as_raw_handle().cast()) };
        if id == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(id)
        }
    }

    /// Duplicates the process handle already owned by the child wrapper.
    pub fn duplicate(process: BorrowedHandle<'_>) -> io::Result<Self> {
        let current_process = unsafe { GetCurrentProcess() };
        let mut handle = std::ptr::null_mut();
        // SAFETY: both process handles are valid for this process and `handle` is writable.
        if unsafe {
            DuplicateHandle(
                current_process,
                process.as_raw_handle().cast(),
                current_process,
                &mut handle,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: DuplicateHandle returned a new owned process handle.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle.cast()) };
        Ok(Self(Arc::new(handle)))
    }

    pub fn open(process_id: u32) -> io::Result<Self> {
        // SAFETY: OpenProcess returns a new owned handle when non-null.
        let handle = unsafe {
            OpenProcess(
                PROCESS_TERMINATE | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                process_id,
            )
        };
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

    /// Waits for this exact process handle to be signaled without terminating it.
    pub fn wait_for_exit(&self, timeout: Duration) -> io::Result<()> {
        let timeout_ms = timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32;
        // SAFETY: the owned process handle remains valid for the entire wait.
        match unsafe { WaitForSingleObject(self.0.as_raw_handle().cast(), timeout_ms) } {
            WAIT_OBJECT_0 => Ok(()),
            WAIT_TIMEOUT => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "known process handle did not signal before the deadline",
            )),
            WAIT_FAILED => Err(io::Error::last_os_error()),
            result => Err(io::Error::other(format!(
                "unexpected process wait result: {result}"
            ))),
        }
    }

    /// Checks whether the exact process represented by this handle has exited.
    pub fn has_exited(&self) -> io::Result<bool> {
        let handle = self.0.as_raw_handle().cast();
        // SAFETY: the owned handle remains alive and grants SYNCHRONIZE.
        match unsafe { WaitForSingleObject(handle, 0) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            WAIT_FAILED => Err(io::Error::last_os_error()),
            result => Err(io::Error::other(format!(
                "unexpected process wait result: {result}"
            ))),
        }
    }

    /// Checks that the opened process handle still belongs to the intended Job Object.
    pub fn is_in_job(&self, job: BorrowedHandle<'_>) -> io::Result<bool> {
        let mut is_in_job = 0;
        let process_handle = self.0.as_raw_handle().cast();
        let job_handle = job.as_raw_handle().cast();
        // SAFETY: both handles remain valid for this synchronous membership query.
        if unsafe { IsProcessInJob(process_handle, job_handle, &mut is_in_job) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(is_in_job != 0)
    }
}

/// Waits for the exact, already-owned process handles using one shared deadline.
///
/// Success covers only these handles. It does not establish that they comprise all
/// processes ever assigned to a Job Object or that concurrent creation was prevented.
/// Empty sets are rejected, and any timeout or wait failure is returned to the caller.
pub fn wait_for_known_processes(
    processes: &[DirectProcessHandle],
    timeout: Duration,
) -> io::Result<()> {
    if processes.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no known process handles to confirm",
        ));
    }
    let deadline = std::time::Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "process wait deadline overflow",
            )
        })?;
    for process in processes {
        process.wait_for_exit(deadline.saturating_duration_since(std::time::Instant::now()))?;
    }
    Ok(())
}

/// Captures exact handles for one Job Object PID-list snapshot.
///
/// Failure to open or verify any listed member is an error. Success only identifies
/// these processes: an exited member may already be absent and concurrent creation
/// or external assignment can add other members. A caller must establish those
/// boundaries independently; this function never confirms whole-tree termination.
pub fn capture_known_job_processes(
    job: BorrowedHandle<'_>,
) -> io::Result<Vec<DirectProcessHandle>> {
    const MAX_MEMBERS: usize = 4096;
    let bytes = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList)
        + MAX_MEMBERS * std::mem::size_of::<usize>();
    let mut buffer = vec![0_u64; bytes.div_ceil(std::mem::size_of::<u64>())];
    // SAFETY: buffer is aligned and large enough for the declared byte count; job stays borrowed.
    if unsafe {
        QueryInformationJobObject(
            job.as_raw_handle().cast(),
            JobObjectBasicProcessIdList,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * std::mem::size_of::<u64>()) as u32,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful call initialized the header and the bounded list.
    let list = unsafe { &*buffer.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>() };
    let count = list.NumberOfProcessIdsInList as usize;
    if count == 0 || count > MAX_MEMBERS || list.NumberOfAssignedProcesses as usize != count {
        return Err(io::Error::other(
            "Job Object snapshot is empty or incomplete",
        ));
    }
    // SAFETY: count was checked against the allocated flexible-array capacity.
    let ids = unsafe {
        let first = buffer
            .as_ptr()
            .cast::<u8>()
            .add(std::mem::offset_of!(
                JOBOBJECT_BASIC_PROCESS_ID_LIST,
                ProcessIdList
            ))
            .cast::<usize>();
        std::slice::from_raw_parts(first, count)
    };
    let mut processes = Vec::with_capacity(count);
    for &id in ids {
        let id =
            u32::try_from(id).map_err(|_| io::Error::other("Job process ID is out of range"))?;
        let process = DirectProcessHandle::open(id).map_err(|error| {
            io::Error::other(format!(
                "opening captured Job process {id} failed; membership cannot be confirmed: {error}"
            ))
        })?;
        if !process.is_in_job(job)? {
            return Err(io::Error::other(format!(
                "captured process {id} no longer belongs to the Job Object"
            )));
        }
        processes.push(process);
    }
    Ok(processes)
}

/// Attempts to terminate enumerable Job members; zero count does not prove whole-tree exit.
///
/// This is the fallback for when the direct Job Object termination call fails after the root
/// process has already exited, making `taskkill /T` unable to find the descendants.
pub fn terminate_job_processes(job: BorrowedHandle<'_>, timeout: Duration) -> io::Result<()> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if std::time::Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Job Object processes did not exit before the cleanup deadline",
            ));
        }
        let raw_job = job.as_raw_handle().cast();
        let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: `accounting` is writable for its full declared size and `job` remains borrowed.
        if unsafe {
            QueryInformationJobObject(
                raw_job,
                JobObjectBasicAccountingInformation,
                (&mut accounting as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                std::mem::size_of_val(&accounting) as u32,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::other(format!(
                "querying Job Object process accounting failed: {}",
                io::Error::last_os_error()
            )));
        }
        if accounting.ActiveProcesses == 0 {
            return Ok(());
        }

        let capacity = accounting.ActiveProcesses as usize;
        let bytes = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList)
            .saturating_add(capacity.saturating_mul(std::mem::size_of::<usize>()));
        let mut buffer = vec![0_u64; bytes.div_ceil(std::mem::size_of::<u64>())];
        // SAFETY: the aligned buffer covers the header and all PIDs from the accounting snapshot.
        if unsafe {
            QueryInformationJobObject(
                raw_job,
                JobObjectBasicProcessIdList,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * std::mem::size_of::<u64>()) as u32,
                std::ptr::null_mut(),
            )
        } == 0
        {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(122) {
                continue;
            }
            return Err(io::Error::other(format!(
                "querying Job Object process IDs failed: {error}"
            )));
        }

        // SAFETY: a successful query initialized the flexible-array header in the supplied buffer.
        let list = unsafe { &*buffer.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>() };
        let count = list.NumberOfProcessIdsInList as usize;
        if count == 0 {
            continue;
        }
        if count > capacity {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Job Object process ID list exceeded the query buffer capacity",
            ));
        }
        // SAFETY: the PID array begins at this offset in `buffer`, sized for `capacity` entries.
        let process_ids = unsafe {
            let first = buffer
                .as_ptr()
                .cast::<u8>()
                .add(std::mem::offset_of!(
                    JOBOBJECT_BASIC_PROCESS_ID_LIST,
                    ProcessIdList
                ))
                .cast::<usize>();
            std::slice::from_raw_parts(first, count)
        };
        let mut access_denied = false;
        for process_id in process_ids {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Job Object processes did not exit before the cleanup deadline",
                ));
            }
            let process_id = u32::try_from(*process_id).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Job Object process ID is out of range",
                )
            })?;
            match DirectProcessHandle::open(process_id) {
                Ok(process) if !process.is_in_job(job)? => {}
                Ok(process) => match process.terminate_and_wait(remaining) {
                    Ok(()) => {}
                    Err(error) if error.raw_os_error() == Some(5) => {
                        if job_process_count(raw_job)? == 0 {
                            return Ok(());
                        }
                        access_denied = true;
                    }
                    Err(error) => {
                        return Err(io::Error::other(format!(
                            "terminating Job Object process {process_id} failed: {error}"
                        )));
                    }
                },
                // ERROR_INVALID_PARAMETER means this snapshot PID exited before it could be opened.
                Err(error) if error.raw_os_error() == Some(87) => {}
                Err(error) if error.raw_os_error() == Some(5) => {
                    if job_process_count(raw_job)? == 0 {
                        return Ok(());
                    }
                    access_denied = true;
                }
                Err(error) => {
                    return Err(io::Error::other(format!(
                        "opening Job Object process {process_id} failed: {error}"
                    )));
                }
            }
        }
        if access_denied {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Returns whether every process assigned to the Windows Job Object has exited.
pub fn job_is_empty(job: BorrowedHandle<'_>) -> io::Result<bool> {
    Ok(job_process_count(job.as_raw_handle().cast())? == 0)
}

fn job_process_count(job: windows_sys::Win32::Foundation::HANDLE) -> io::Result<u32> {
    let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    // SAFETY: `accounting` is writable for its full size and `job` is held by the caller.
    if unsafe {
        QueryInformationJobObject(
            job,
            JobObjectBasicAccountingInformation,
            (&mut accounting as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
            std::mem::size_of_val(&accounting) as u32,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(accounting.ActiveProcesses)
}
