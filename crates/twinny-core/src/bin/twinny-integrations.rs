use std::{path::Path, process::ExitCode};

use twinny_core::codex::integration_inventory::读取能力目录;
use twinny_core::skill_import::导入技能;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let 参数: Vec<_> = std::env::args_os().skip(1).collect();
    match 参数.as_slice() {
        [动作, 引擎, 配置域, 项目] if 动作 == "inventory" => {
            match 读取能力目录(Path::new(引擎), Path::new(配置域), Path::new(项目)).await
            {
                Ok(结果) => println!("{结果}"),
                Err(错误) => {
                    eprintln!("{错误}");
                    return ExitCode::FAILURE;
                }
            }
        }
        [动作, 来源, 配置域] if 动作 == "import-skill" => {
            match 导入技能(Path::new(来源), Path::new(配置域)) {
                Ok(目标) => println!(
                    "已复制技能目录，运行时状态请通过 inventory 核验。{}",
                    目标.display()
                ),
                Err(错误) => {
                    eprintln!("未能导入技能。{错误}");
                    return ExitCode::FAILURE;
                }
            }
        }
        _ => {
            eprintln!("用法：twinny-integrations inventory <Codex 路径> <CODEX_HOME> <项目目录>");
            eprintln!("      twinny-integrations import-skill <已审核的技能目录> <CODEX_HOME>");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
