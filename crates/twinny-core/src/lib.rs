#![forbid(unsafe_code)]

pub mod codex;
pub mod process;

#[cfg(feature = "github-api")]
#[path = "GitHub服务.rs"]
pub mod github;
