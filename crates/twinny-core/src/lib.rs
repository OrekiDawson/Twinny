#![forbid(unsafe_code)]

#[allow(non_snake_case)]
#[path = "Kody服务.rs"]
pub mod Kody服务;
pub mod codex;
pub mod command_router;
pub mod file_dialog;
pub mod process;
pub mod workspace_file;

#[cfg(windows)]
pub use twinny_win_process::{启动入口, 用户启动通道};

#[path = "Kody外观设置.rs"]
pub mod kody_appearance;

#[path = "个人助理目录.rs"]
pub mod personal_workspace;
#[path = "项目目录.rs"]
pub mod project_directory;

#[path = "供应商目录.rs"]
pub mod provider_catalog;
