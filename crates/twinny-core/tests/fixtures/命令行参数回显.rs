use std::io::{self, BufRead};

fn main() {
    let 参数 = std::env::args()
        .skip(1)
        .chain(std::iter::once(std::env::var("CODEX_HOME").unwrap()))
        .map(|项| {
            项.as_bytes()
                .iter()
                .map(|字节| format!("{字节:02x}"))
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("-");
    let mut 请求 = String::new();
    io::stdin().lock().read_line(&mut 请求).unwrap();
    println!(
        "{{\"id\":1,\"result\":{{\"args\":\"{参数}\",\"pid\":{}}}}}",
        std::process::id()
    );
    std::thread::sleep(std::time::Duration::from_secs(60));
}
