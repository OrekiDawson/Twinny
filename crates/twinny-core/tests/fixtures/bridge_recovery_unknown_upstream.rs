use std::io::{self, BufRead, Write};

fn main() {
    let mut out = io::stdout().lock();
    let mut pending_id = None;
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        if line.contains("\"method\":\"initialize\"") {
            let id = line.split("\"id\":").nth(1).unwrap().split(|c: char| !c.is_ascii_digit()).next().unwrap();
            writeln!(out, "{{\"id\":{id},\"result\":{{}}}}").unwrap();
        } else if line.contains("thread/goal/get") && std::path::Path::new("quota-mode").exists() {
            // Hold every recovery request without a response to exercise bridge bounds.
        } else if line.contains("thread/goal/get") {
            pending_id = Some(line.split("\"id\":").nth(1).unwrap().split(|c: char| !c.is_ascii_digit()).next().unwrap().to_owned());
            writeln!(out, "{{\"method\":\"fixture/pending\"}}").unwrap();
            writeln!(out, "{{\"id\":\"approval\",\"method\":\"fixture/approval\",\"params\":{{\"threadId\":\"t\"}}}}").unwrap();
        } else if line.contains("fixture/release") {
            let id = pending_id.take().unwrap();
            writeln!(out, "{{\"id\":{id},\"result\":{{\"goal\":{{\"threadId\":\"t\",\"status\":\"active\"}}}}}}").unwrap();
            writeln!(out, "{{\"method\":\"fixture/released\"}}").unwrap();
        } else if line.contains("\"id\":\"approval\"") {
            writeln!(out, "{{\"method\":\"fixture/approvalReceived\"}}").unwrap();
        }
        out.flush().unwrap();
    }
}
