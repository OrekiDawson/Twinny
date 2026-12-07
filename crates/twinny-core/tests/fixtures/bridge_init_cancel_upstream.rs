use std::io::{self, BufRead, BufReader, Read, Write};
use std::time::{Duration, Instant};

fn request_id(line: &str) -> &str {
    line.split("\"id\":")
        .nth(1)
        .unwrap()
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .unwrap()
}

fn main() {
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut prefix = [0; 64];
    input.read_exact(&mut prefix).unwrap();
    let first = String::from_utf8_lossy(&prefix);
    let old = request_id(&first).to_owned();
    let mut out = io::stdout().lock();
    let early = std::path::Path::new("early-mode").exists();
    if early {
        writeln!(out, "{{\"id\":{old},\"result\":{{\"ready\":\"old\"}}}}").unwrap();
        writeln!(
            out,
            "{{\"method\":\"fixture/fill\",\"params\":{{\"padding\":\"{}\"}}}}",
            "x".repeat(2 * 1024 * 1024)
        )
        .unwrap();
        out.flush().unwrap();
    }
    std::fs::write("early", "ready").unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !std::path::Path::new("gate").exists() {
        if Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut lines = BufReader::new(io::Cursor::new(prefix).chain(input)).lines();
    let _ = lines.next().unwrap().unwrap();
    writeln!(out, "{{\"method\":\"fixture/written\"}}").unwrap();
    out.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !std::path::Path::new("release-old").exists() {
        if Instant::now() >= deadline { return; }
        std::thread::sleep(Duration::from_millis(5));
    }
    if !early {
        writeln!(out, "{{\"id\":{old},\"result\":{{\"ready\":\"old\"}}}}").unwrap();
    }
    writeln!(out, "{{\"method\":\"fixture/oldReleased\"}}").unwrap();
    out.flush().unwrap();
    for line in lines {
        let line = line.unwrap();
        if line.contains("\"method\":\"initialize\"") {
            writeln!(
                out,
                "{{\"id\":{},\"result\":{{\"ready\":\"new\"}}}}",
                request_id(&line)
            )
            .unwrap();
        } else if line.contains("\"method\":\"fixture/probe\"") {
            writeln!(out, "{{\"id\":{},\"result\":{{\"probe\":true}}}}", request_id(&line)).unwrap();
        } else if line.contains("thread/goal/get") {
            writeln!(
                out,
                "{{\"id\":{},\"result\":{{\"goal\":null}}}}",
                request_id(&line)
            )
            .unwrap();
        }
        out.flush().unwrap();
    }
}
