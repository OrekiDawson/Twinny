use std::io::{self, BufRead, Write};
fn main() {
    let mut out = io::stdout().lock();
    let mut requested = false;
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        if line.contains("\"method\":\"initialize\"")
            || line.contains("\"method\":\"thread/resume\"")
            || line.contains("\"method\":\"thread/settings/update\"")
            || line.contains("\"method\":\"thread/goal/get\"")
        {
            let id = line
                .split("\"id\":")
                .nth(1)
                .unwrap()
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap();
            if line.contains("initialize") || line.contains("thread/settings/update") {
                writeln!(out, "{{\"id\":{id},\"result\":{{}}}}").unwrap();
            } else if line.contains("thread/resume") {
                writeln!(out, "{{\"id\":{id},\"result\":{{\"thread\":{{\"id\":\"t\"}},\"model\":\"m\",\"modelProvider\":\"p\"}}}}").unwrap();
            } else {
                writeln!(out, "{{\"id\":{id},\"result\":{{\"goal\":{{\"threadId\":\"t\",\"status\":\"active\"}}}}}}").unwrap();
                if !requested {
                    requested = true;
                    writeln!(out, "{{\"id\":\"finish-id\",\"method\":\"item/tool/requestUserInput\",\"params\":{{\"threadId\":\"t\",\"turnId\":\"current\",\"itemId\":\"i\",\"questions\":[]}}}}").unwrap();
                }
            }
        } else if line.contains("\"id\":\"finish-id\"") {
            for turn in ["old", "current"] {
                writeln!(out, "{{\"method\":\"turn/started\",\"params\":{{\"threadId\":\"t\",\"turn\":{{\"id\":\"{turn}\",\"status\":\"inProgress\"}}}}}}").unwrap();
            }
            for (thread, turn, message) in [
                ("other", "current", "other-thread"),
                ("t", "old", "old-turn"),
                ("t", "current", "accepted"),
            ] {
                writeln!(out, "{{\"method\":\"error\",\"params\":{{\"threadId\":\"{thread}\",\"turnId\":\"{turn}\",\"willRetry\":true,\"error\":{{\"message\":\"{message}\",\"codexErrorInfo\":{{\"kind\":\"network\"}}}},\"extra\":{{\"attempt\":2}}}}}}").unwrap();
            }
            writeln!(
                out,
                "{{\"method\":\"thread/goal/cleared\",\"params\":{{\"threadId\":\"t\"}}}}"
            )
            .unwrap();
        }
        out.flush().unwrap();
    }
}
