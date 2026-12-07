use std::io::{self, BufRead, Write};

fn main() {
    let mut output = io::stdout().lock();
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
        if line.contains("\"method\":\"initialize\"") {
            writeln!(output, "{{\"id\":{},\"result\":{{}}}}", id()).unwrap();
        } else if line.contains("thread/goal/get") {
            pending = id().to_owned();
            writeln!(output, "{{\"method\":\"test/pending\"}}").unwrap();
        } else if line.contains("test/release") {
            writeln!(output, "{{\"id\":{pending},\"result\":{{\"goal\":{{\"threadId\":\"t\",\"status\":\"paused\"}}}}}}").unwrap();
            writeln!(output, "{{\"method\":\"test/released\"}}").unwrap();
        } else if line.contains("thread/goal/set") {
            writeln!(output, "{{\"id\":{},\"result\":{{\"goal\":{{\"threadId\":\"t\",\"status\":\"active\"}}}}}}", id()).unwrap();
        }
        output.flush().unwrap();
    }
}
