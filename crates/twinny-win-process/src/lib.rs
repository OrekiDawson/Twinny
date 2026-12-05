#![deny(unsafe_op_in_unsafe_fn)]

#[cfg(windows)]
mod windows_process;

#[cfg(windows)]
pub use windows_process::{DirectProcessHandle, job_is_empty, terminate_job_processes};
