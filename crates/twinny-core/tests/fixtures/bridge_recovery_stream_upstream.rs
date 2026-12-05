use std::io::{self, BufRead, Write};
use std::time::Duration;

fn main() {
    let mut pending = String::new();
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        let id = || {
            line.split("\"id\":")
                .nth(1)
                .unwrap()
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap()
        };
        if line.contains("initialize\"") {
            println!("{{\"id\":{},\"result\":{{}}}}", id());
        } else if line.contains("thread/goal/get") {
            pending = id().to_owned();
            println!(
                "{{\"method\":\"turn/started\",\"params\":{{\"threadId\":\"t\",\"turn\":{{\"id\":\"turn\",\"status\":\"inProgress\"}}}}}}"
            );
            println!(
                "{{\"id\":\"approval\",\"method\":\"item/commandExecution/requestApproval\",\"params\":{{\"threadId\":\"t\"}}}}"
            );
        } else if line.contains("approval") && line.contains("result") {
            let padding = if std::path::Path::new("large").exists() {
                "x".repeat(8192)
            } else {
                String::new()
            };
            for n in 0..30 {
                println!(
                    "{{\"method\":\"fixture/before\",\"params\":{{\"n\":{n},\"padding\":\"{padding}\"}}}}"
                );
            }
            println!(
                "{{\"id\":{pending},\"result\":{{\"goal\":{{\"threadId\":\"t\",\"status\":\"paused\"}}}}}}"
            );
            io::stdout().flush().unwrap();
            std::fs::write("prepared", "written").unwrap();
            std::thread::spawn(|| {
                let mut n = 0;
                while !std::path::Path::new("gate").exists() {
                    println!("{{\"method\":\"fixture/stream\",\"params\":{{\"n\":{n}}}}}");
                    io::stdout().flush().unwrap();
                    n += 1;
                    std::thread::sleep(Duration::from_millis(1));
                }
                println!("{{\"method\":\"fixture/end\"}}");
            });
        } else if line.contains("thread/goal/set") {
            println!(
                "{{\"id\":{},\"result\":{{\"goal\":{{\"threadId\":\"t\",\"status\":\"active\"}}}}}}",
                id()
            );
        }
        io::stdout().flush().unwrap();
    }
}
