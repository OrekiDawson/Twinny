use std::io::{self, BufRead, BufReader, Read, Write};
use std::time::Duration;
fn main() {
    let stdin = io::stdin();
    let mut input = BufReader::new(stdin.lock());
    let mut out = io::stdout().lock();
    let mut line = String::new();
    input.read_line(&mut line).unwrap();
    let id = line.split("\"id\":").nth(1).unwrap().split(|c: char| !c.is_ascii_digit()).next().unwrap();
    writeln!(out, "{{\"id\":{id},\"result\":{{}}}}").unwrap();
    out.flush().unwrap();
    line.clear(); input.read_line(&mut line).unwrap();
    let mut prefix = [0; 64]; input.read_exact(&mut prefix).unwrap();
    writeln!(out, "{{\"method\":\"fixture/partial\"}}").unwrap();
    writeln!(out, "{{\"id\":\"approval\",\"method\":\"fixture/approval\",\"params\":{{\"threadId\":\"t\"}}}}").unwrap();
    out.flush().unwrap();
    while !std::path::Path::new("gate").exists() { std::thread::sleep(Duration::from_millis(5)); }
    line.clear(); input.read_line(&mut line).unwrap();
    writeln!(out, "{{\"method\":\"fixture/drained\"}}").unwrap(); out.flush().unwrap();
    for line in input.lines() {
        let line = line.unwrap();
        if line.contains("approval") && line.contains("accept") {
            writeln!(out, "{{\"method\":\"fixture/approvalReceived\"}}").unwrap(); out.flush().unwrap();
        }
    }
}
