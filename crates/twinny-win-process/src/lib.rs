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
