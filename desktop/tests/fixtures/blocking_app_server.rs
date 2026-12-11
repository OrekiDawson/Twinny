use std::io::{self, BufRead, Write};
use std::process::{Command, Stdio};

fn main() {
    let mode = std::env::var("TWINNY_FIXTURE_MODE").unwrap_or_default();
    let mut output = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let line = line.expect("request");
        let response = if line.contains("\"method\":\"initialize\"") {
            Some("{\"id\":1,\"result\":{}}")
        } else if line.contains("\"method\":\"thread/list\"") {
            if mode == "pages" && line.contains("\"cursor\":\"page-two\"") {
                Some("{\"id\":2,\"result\":{\"data\":[{\"id\":\"second\"}],\"nextCursor\":null}}")
            } else if mode == "pages" && line.contains("\"cursor\":null") {
                Some("{\"id\":2,\"result\":{\"data\":[{\"id\":\"first\"}],\"nextCursor\":\"page-two\"}}")
            } else if mode == "pages" {
                Some("{\"id\":2,\"error\":{\"code\":-32602,\"message\":\"bad cursor\"}}")
            } else {
                Some("{\"id\":2,\"result\":{\"data\":[{\"id\":\"fixture-session\",\"preview\":\"Fixture session\",\"status\":{\"type\":\"idle\"}},{\"id\":\"fixture-other\",\"preview\":\"Other fixture\",\"status\":{\"type\":\"idle\"}}]}}")
            }
        } else if line.contains("\"method\":\"thread/resume\"") {
            if mode == "resume_dispatch" {
                writeln!(output, "{{\"method\":\"turn/started\",\"params\":{{\"threadId\":\"fixture-session\",\"turn\":{{\"id\":\"queued-turn\"}}}}}}").unwrap();
                output.flush().unwrap();
                Some("{\"id\":2,\"result\":{\"thread\":{\"id\":\"fixture-session\"}}}")
            } else if mode == "resume_error" {
                Some("{\"id\":2,\"error\":{\"code\":-32000,\"message\":\"resume failed\"}}")
            } else {
                Some("{\"id\":2,\"result\":{\"thread\":{\"id\":\"fixture-session\"}}}")
            }
        } else if line.contains("\"method\":\"thread/read\"") {
            if mode == "cold_read" {
                Some("{\"id\":2,\"result\":{\"thread\":{\"id\":\"fixture-session\",\"status\":{\"type\":\"notLoaded\"},\"turns\":[]}}}")
            } else if (mode == "gui" || mode == "guiapproval") && line.contains("\"id\":3") {
                if line.contains("fixture-other") {
                    Some("{\"id\":3,\"result\":{\"thread\":{\"id\":\"fixture-other\",\"status\":{\"type\":\"idle\"},\"turns\":[]}}}")
                } else {
                    Some("{\"id\":3,\"result\":{\"thread\":{\"id\":\"fixture-session\",\"status\":{\"type\":\"idle\"},\"turns\":[]}}}")
                }
            } else if mode == "stream" || mode == "gui" {
                Some("{\"id\":4,\"result\":{\"thread\":{\"id\":\"fixture-session\",\"status\":{\"type\":\"idle\"},\"turns\":[{\"id\":\"fixture-turn\",\"status\":\"failed\",\"items\":[],\"error\":{\"message\":\"fixture failure\"}}]}}}")
            } else if mode == "recovery" {
                Some("{\"id\":2,\"result\":{\"thread\":{\"id\":\"fixture-session\",\"status\":{\"type\":\"notLoaded\"},\"turns\":[{\"id\":\"fixture-turn\",\"status\":\"failed\",\"completedAt\":123,\"items\":[],\"error\":{\"message\":\"fixture failure\"}}]}}}")
            } else {
                Some("{\"id\":3,\"result\":{\"thread\":{\"id\":\"fixture-session\",\"status\":{\"type\":\"idle\"},\"turns\":[]}}}")
            }
        } else if line.contains("\"method\":\"turn/start\"") {
            if mode == "resume_dispatch" { std::fs::write(std::env::var("TWINNY_FIXTURE_PIDS").unwrap(), "turn-started").unwrap(); }
            if mode == "stream" || mode == "gui" {
                writeln!(output, "{{\"id\":3,\"result\":{{\"turn\":{{\"id\":\"fixture-turn\"}}}}}}").unwrap();
                writeln!(output, "{{\"method\":\"item/agentMessage/delta\",\"params\":{{\"threadId\":\"fixture-session\",\"turnId\":\"fixture-turn\",\"itemId\":\"item-1\",\"delta\":\"first\"}}}}").unwrap();
                output.flush().unwrap();
                std::thread::sleep(std::time::Duration::from_secs(if mode == "gui" { 20 } else { 2 }));
                writeln!(output, "{{\"method\":\"turn/completed\",\"params\":{{\"threadId\":\"fixture-session\",\"turn\":{{\"id\":\"fixture-turn\",\"status\":\"failed\"}}}}}}").unwrap();
                output.flush().unwrap();
                None
            } else if mode == "approval" || mode == "guiapproval" {
                writeln!(output, "{{\"id\":3,\"result\":{{\"turn\":{{\"id\":\"fixture-turn\"}}}}}}").unwrap();
                writeln!(output, "{{\"id\":77,\"method\":\"item/commandExecution/requestApproval\",\"params\":{{}}}}").unwrap();
                output.flush().unwrap();
                std::thread::sleep(std::time::Duration::from_secs(600));
                return;
            } else if mode == "unknown" {
                Some("{\"id\":3,\"error\":{\"code\":-32000,\"message\":\"fixture error\"}}")
            } else {
                let child = Command::new(format!("{}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe", std::env::var("SystemRoot").expect("SystemRoot")))
                    .args(["-NoProfile", "-NonInteractive", "-Command", "Start-Sleep -Seconds 600"])
                    .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
                    .spawn().expect("fixture descendant");
                std::fs::write(std::env::var("TWINNY_FIXTURE_PIDS").expect("pid file"), format!("{} {}", std::process::id(), child.id())).expect("write pids");
                writeln!(output, "{{\"id\":3,\"result\":{{\"turn\":{{\"id\":\"fixture-turn\"}}}}}}").unwrap();
                output.flush().unwrap();
                std::thread::sleep(std::time::Duration::from_secs(600));
                return;
            }
        } else {
            None
        };
        if let Some(response) = response {
            writeln!(output, "{response}").unwrap();
            output.flush().unwrap();
        }
    }
}
