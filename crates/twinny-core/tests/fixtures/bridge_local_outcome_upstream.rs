use std::io::{self, BufRead, BufReader, Read, Write};
use std::time::Duration;

fn id(line: &str) -> &str {
    line.split("\"id\":")
        .nth(1)
        .unwrap()
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .unwrap()
}

fn main() {
    let stdin = io::stdin();
    let mut input = BufReader::new(stdin.lock());
    let mut out = io::stdout().lock();
    let mut line = String::new();
    input.read_line(&mut line).unwrap();
    writeln!(
        out,
        "{{\"id\":{},\"result\":{{\"ready\":true}}}}",
        id(&line)
    )
    .unwrap();
    out.flush().unwrap();
    line.clear();
    input.read_line(&mut line).unwrap();
    line.clear();
    input.read_line(&mut line).unwrap();
    assert!(line.contains("thread/goal/get"));
    let goal_id = id(&line).to_owned();
    writeln!(out, "{{\"method\":\"fixture/goalPending\"}}").unwrap();
    out.flush().unwrap();
    let mut prefix = [0; 64];
    input.read_exact(&mut prefix).unwrap();
    let prefix_text = String::from_utf8_lossy(&prefix);
    let external_id = id(&prefix_text).to_owned();
    writeln!(out, "{{\"id\":{external_id},\"result\":\"external\"}}").unwrap();
    writeln!(
        out,
        "{{\"method\":\"fixture/notice\",\"params\":{{\"threadId\":\"t\"}}}}"
    )
    .unwrap();
    writeln!(
        out,
        "{{\"id\":\"approval\",\"method\":\"fixture/approval\",\"params\":{{\"threadId\":\"t\"}}}}"
    )
    .unwrap();
    writeln!(
        out,
        "{{\"id\":{goal_id},\"result\":{{\"goal\":{{\"threadId\":\"t\",\"status\":\"active\"}}}}}}"
    )
    .unwrap();
    out.flush().unwrap();
    std::fs::write("ready", "ready").unwrap();
    while !std::path::Path::new("gate").exists() {
        std::thread::sleep(Duration::from_millis(5));
    }
    line.clear();
    input.read_line(&mut line).unwrap();
    for line in input.lines() {
        let line = line.unwrap();
        if line.contains("approval") && line.contains("accept") {
            writeln!(out, "{{\"method\":\"fixture/approvalReceived\"}}").unwrap();
            out.flush().unwrap();
        }
    }
}
