use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

fn main() {
    if std::env::args().any(|arg| arg == "hold-pipes") {
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    let _child = Command::new(std::env::current_exe().unwrap())
        .arg("hold-pipes")
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{{\"method\":\"ready\"}}").unwrap();
    stdout.flush().unwrap();
    let mut bytes = [0; 4096];
    std::io::stdin().read_exact(&mut bytes).unwrap();
    if std::path::Path::new("early-response").exists() {
        writeln!(stdout, "{{\"id\":1,\"result\":{{\"early\":true}}}}").unwrap();
    }
    writeln!(stdout, "{{\"method\":\"before-exit\"}}").unwrap();
    stdout.flush().unwrap();
    std::process::exit(7);
}
