use std::io::{self, BufRead, Write};

fn main() {
    let 工作目录 = std::env::current_dir().unwrap();
    let 夹具模式 = 工作目录.file_name().unwrap().to_str().unwrap();
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        let Some(id) = line.split("\"id\":").nth(1) else {
            continue;
        };
        let id = id.split(|c: char| !c.is_ascii_digit()).next().unwrap();
        let result = if line.contains("\"method\":\"initialize\"") {
            r#"{"userAgent":"goal-mutation-fixture"}"#
        } else if line.contains("\"method\":\"thread/read\"") {
            match 夹具模式 {
                "read" => {
                    std::fs::write(工作目录.join("read"), "dispatched").unwrap();
                    continue;
                }
                "cold" => {
                    r#"{"thread":{"id":"t","ephemeral":false,"status":{"type":"notLoaded"}}}"#
                }
                _ => r#"{"thread":{"id":"t","ephemeral":false,"status":{"type":"idle"}}}"#,
            }
        } else if line.contains("\"method\":\"thread/goal/get\"") {
            r#"{"goal":{"threadId":"t","objective":"old","status":"paused","timeUsedSeconds":2,"tokensUsed":3,"createdAt":4}}"#
        } else if line.contains("\"method\":\"thread/goal/clear\"") {
            if 夹具模式 == "valid" {
                writeln!(out, "{{\"method\":\"fixture/observed\"}}").unwrap();
                writeln!(out, "{{\"id\":{id},\"result\":{{\"cleared\":false}}}}").unwrap();
                out.flush().unwrap();
                continue;
            }
            std::fs::write(工作目录.join("write"), "dispatched").unwrap();
            continue;
        } else {
            panic!("unexpected RPC");
        };
        writeln!(out, "{{\"id\":{id},\"result\":{result}}}").unwrap();
        out.flush().unwrap();
    }
}
