use std::io::{self, BufRead, Write};
fn main() {
    let mut out = io::stdout().lock();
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
            writeln!(out, "{{\"id\":{},\"result\":{{}}}}", id()).unwrap();
        } else if line.contains("thread/resume") {
            writeln!(out,"{{\"method\":\"turn/started\",\"params\":{{\"threadId\":\"t\",\"turn\":{{\"id\":\"resume-turn\",\"status\":\"inProgress\"}}}}}}").unwrap();
            writeln!(out,"{{\"id\":{},\"result\":{{\"thread\":{{\"id\":\"t\"}}}}}}",id()).unwrap();
        } else if line.contains("thread/goal/get") {
            pending = id().to_owned();
            writeln!(out,"{{\"method\":\"turn/started\",\"params\":{{\"threadId\":\"t\",\"turn\":{{\"id\":\"turn\",\"status\":\"inProgress\"}}}}}}").unwrap();
            writeln!(out,"{{\"id\":\"approval-original\",\"method\":\"item/commandExecution/requestApproval\",\"params\":{{\"threadId\":\"t\"}}}}").unwrap();
            writeln!(out, "{{\"method\":\"test/pending\"}}").unwrap();
        } else if line.contains("thread/goal/set") {
            writeln!(out,"{{\"id\":{},\"result\":{{\"goal\":{{\"threadId\":\"t\",\"status\":\"active\"}}}}}}",id()).unwrap();
        } else if line.contains("approval-original") {
            writeln!(out, "{{\"method\":\"test/approval-received\"}}").unwrap();
        } else if line.contains("test/release") {
            writeln!(out,"{{\"id\":{},\"result\":{{\"goal\":{{\"threadId\":\"t\",\"status\":\"paused\"}}}}}}",pending).unwrap();
            writeln!(out, "{{\"method\":\"test/released\"}}").unwrap();
        } else if line.contains("test/ping") {
            writeln!(out, "{{\"id\":{},\"result\":{{\"ok\":true}}}}", id()).unwrap();
        }
        out.flush().unwrap();
    }
}
