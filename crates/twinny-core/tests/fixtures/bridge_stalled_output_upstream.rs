use std::io::{self, Read, Write};

fn main() {
    let mut out = io::stdout().lock();
    let data = "x".repeat(1024 * 1024);
    writeln!(
        out,
        "{{\"method\":\"test/large\",\"params\":{{\"data\":\"{data}\"}}}}"
    )
    .unwrap();
    out.flush().unwrap();
    std::fs::write("sent", "yes").unwrap();
    let _ = io::stdin().read_to_end(&mut Vec::new());
}
