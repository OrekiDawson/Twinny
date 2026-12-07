use std::io::{self, BufRead, BufReader, Read, Write};
use std::time::Duration;

fn main() {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut prefix = [0; 64];
    input.read_exact(&mut prefix).unwrap();
    let prefix_text = String::from_utf8_lossy(&prefix);
    let id = prefix_text
        .split("\"id\":")
        .nth(1)
        .unwrap()
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .unwrap();
    let mut out = io::stdout().lock();
    writeln!(out, "{{\"id\":{id},\"result\":\"early\"}}").unwrap();
    writeln!(out, "{{\"method\":\"test/after\"}}").unwrap();
    writeln!(
        out,
        "{{\"id\":\"approval-id\",\"method\":\"test/approval\"}}"
    )
    .unwrap();
    out.flush().unwrap();
    std::fs::write("early", "ready").unwrap();
    while !std::path::Path::new("gate").exists() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut lines = BufReader::new(io::Cursor::new(prefix).chain(input)).lines();
    let _request = lines.next().unwrap().unwrap();
    for line in lines {
        let line = line.unwrap();
        if line.contains("approval-id") && line.contains("accept") {
            writeln!(out, "{{\"method\":\"test/approvalReceived\"}}").unwrap();
            out.flush().unwrap();
        }
    }
}
