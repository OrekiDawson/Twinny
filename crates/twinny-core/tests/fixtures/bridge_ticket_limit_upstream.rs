use std::io::{self, BufRead, Write};

fn main() {
    if std::env::args().any(|arg| arg == "--never-read") {
        std::thread::sleep(std::time::Duration::from_secs(60));
        return;
    }
    let mut count = 0;
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        if line.contains("test/request") {
            count += 1;
            std::fs::write("requests", count.to_string()).unwrap();
            if count == 32 {
                println!("{{\"id\":\"approval\",\"method\":\"test/approval\"}}");
                io::stdout().flush().unwrap();
            }
        } else if line.contains("approval") && line.contains("result") {
            std::fs::write("approval", "received").unwrap();
        }
    }
}
