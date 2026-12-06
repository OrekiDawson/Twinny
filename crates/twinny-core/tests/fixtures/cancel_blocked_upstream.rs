use std::io::{self, BufRead, BufReader, Read, Write};
use std::time::Duration;

fn main() {
    let mut out = io::stdout().lock();
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut prefix = [0; 64];
    input.read_exact(&mut prefix).unwrap();
    std::fs::write("blocked", "ready").unwrap();
    writeln!(out, "{{\"method\":\"test/blocked\"}}").unwrap();
    out.flush().unwrap();
    while !std::path::Path::new("gate").exists() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut old = String::new();
    for line in BufReader::new(io::Cursor::new(prefix).chain(input)).lines() {
        let line = line.unwrap();
        if line.contains("test/hold") {
            old = line
                .split("\"id\":")
                .nth(1)
                .unwrap()
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap()
                .to_owned();
            writeln!(out, "{{\"method\":\"test/held\"}}").unwrap();
        } else if line.contains("test/new") {
            let id = line
                .split("\"id\":")
                .nth(1)
                .unwrap()
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap();
            writeln!(out, "{{\"id\":{id},\"result\":\"new\"}}").unwrap();
        } else if line.contains("test/release") {
            writeln!(out, "{{\"id\":{old},\"result\":\"old\"}}").unwrap();
            writeln!(out, "{{\"method\":\"test/released\"}}").unwrap();
        }
        out.flush().unwrap();
    }
}
