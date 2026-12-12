use std::path::Path;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let 参数: Vec<_> = std::env::args().skip(1).collect();
    let [仓库, 编号] = 参数.as_slice() else {
        eprintln!("用法：twinny-pr-review <owner/repo> <PR 编号>");
        std::process::exit(2);
    };
    let Ok(编号) = 编号.parse::<u64>() else {
        std::process::exit(2)
    };
    let 目录 = std::env::current_dir().expect("current directory");
    let 审查工具 = if cfg!(windows) { "kodus.cmd" } else { "kodus" };
    let 证据 = twinny_core::pr_review_gate::核对(
        Path::new("gh"),
        Path::new(审查工具),
        &目录,
        仓库,
        编号,
    )
    .await;
    println!("{证据}");
}
