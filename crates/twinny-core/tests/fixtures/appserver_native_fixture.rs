use std::io::{self, BufRead, Write};
fn request_id(line: &str) -> &str {
    let value = line.split("\"id\":").nth(1).unwrap();
    if value.starts_with('"') {
        &value[..value[1..].find('"').unwrap() + 2]
    } else {
        value.split(|c: char| !c.is_ascii_digit()).next().unwrap()
    }
}
fn main() {
    let trace = std::env::var("TWINNY_FIXTURE_TRACE").unwrap();
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(trace).unwrap();
    writeln!(file, "START\nHOME={}", std::env::var("CODEX_HOME").unwrap()).unwrap();
    let args: Vec<_> = std::env::args().collect();
    for arg in &args { writeln!(file, "ARG={arg}").unwrap(); }
    let hook = args.iter().find(|arg| arg.starts_with("hooks.PreToolUse="))
        .and_then(|arg| arg.split("command=").nth(1))
        .and_then(|arg| arg.split(",timeout=").next())
        .expect("hook argument").to_owned();
    eprintln!("api_key=fixture-secret");
    let mut out = io::stdout().lock();
    let mut autorun_started = false;
    let recovery = std::env::var_os("TWINNY_FIXTURE_RECOVERY").is_some();
    let mut goal_status = "active";
    let mut goal_objective = "recover";
    let mut goal_updated_at = 1u64;
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        writeln!(file, "RPC={line}").unwrap();
        if line.contains("\"method\":\"test/large-invalid-thread-name\"") {
            let id = request_id(&line);
            let prefix = "{\"method\":\"thread/name/updated\",\"params\":{\"threadId\":\" \",\"name\":\"bad\"},\"extra\":\"";
            let suffix = "\"}";
            let extra = "x".repeat(8 * 1024 * 1024 - 256 - prefix.len() - suffix.len());
            writeln!(out, "{prefix}{extra}{suffix}").unwrap();
            writeln!(out, "{{\"id\":{id},\"result\":{{}}}}").unwrap();
            out.flush().unwrap();
            continue;
        }
        if line.contains("\"method\":\"test/large-thread-name\"") {
            let id = line.split("\"id\":").nth(1).unwrap().split(|c: char| !c.is_ascii_digit()).next().unwrap();
            let prefix = "{\"method\":\"thread/name/updated\",\"params\":{\"threadId\":\" t \",\"name\":\"";
            let suffix = "\"}}";
            let name = "x".repeat(8 * 1024 * 1024 - 256 - prefix.len() - suffix.len());
            writeln!(out, "{prefix}{name}{suffix}").unwrap();
            writeln!(out, "{{\"id\":{id},\"result\":{{}}}}").unwrap();
            out.flush().unwrap();
            continue;
        }
        if line.contains("\"method\":\"thread/rollback\"") {
            let id = line.split("\"id\":").nth(1).unwrap().split(|c: char| !c.is_ascii_digit()).next().unwrap();
            writeln!(out, "{{\"method\":\"thread/tokenUsage/updated\",\"params\":{{\"threadId\":\"t\",\"turnId\":\"turn\",\"tokenUsage\":{{\"total\":{{\"totalTokens\":42}}}}}}}}").unwrap();
            writeln!(out, "{{\"method\":\"thread/tokenUsage/updated\",\"params\":{{\"threadId\":\"other\",\"totalTokens\":99}}}}").unwrap();
            writeln!(out, "{{\"id\":{id},\"result\":{{\"thread\":{{\"id\":\"t\",\"turns\":[]}}}}}}").unwrap();
            out.flush().unwrap();
            continue;
        }
        if line.contains("\"method\":\"test/thread-name\"") {
            let id = line.split("\"id\":").nth(1).unwrap().split(|c: char| !c.is_ascii_digit()).next().unwrap();
            writeln!(out, "{{\"method\":\"thread/name/updated\",\"params\":{{\"threadId\":\" \",\"thread_id\":\" t \",\"thread_name\":\" Title \"}}}}").unwrap();
            writeln!(out, "{{\"method\":\"thread/name/updated\",\"params\":{{\"threadId\":\" \",\"name\":\"bad\"}}}}").unwrap();
            writeln!(out, "{{\"id\":{id},\"result\":{{}}}}").unwrap();
            out.flush().unwrap();
            continue;
        }
        if line.contains("\"method\":\"initialized\"") { writeln!(file, "INITIALIZED").unwrap(); }
        if line.contains("\"method\":\"thread/goal/clear\"") {
            let id = line.split("\"id\":").nth(1).unwrap()
                .split(|c: char| !c.is_ascii_digit()).next().unwrap();
            writeln!(out, "{{\"method\":\"thread/goal/cleared\",\"params\":{{\"threadId\":\"t\"}}}}").unwrap();
            writeln!(out, "{{\"id\":{id},\"result\":{{\"cleared\":true}}}}").unwrap();
            out.flush().unwrap();
            continue;
        }
        if recovery && line.contains("\"method\":\"thread/goal/get\"") && std::env::var_os("TWINNY_FIXTURE_MISSING_GOAL").is_some() {
            let id = line.split("\"id\":").nth(1).unwrap().split(|c: char| !c.is_ascii_digit()).next().unwrap();
            writeln!(out, "{{\"id\":{id},\"result\":{{\"goal\":null}}}}").unwrap();
            out.flush().unwrap();
            continue;
        }
        if recovery && (line.contains("\"method\":\"thread/goal/get\"") || line.contains("\"method\":\"thread/goal/set\"")) {
            let id = line.split("\"id\":").nth(1).unwrap()
                .split(|c: char| !c.is_ascii_digit()).next().unwrap();
            if line.contains("\"method\":\"thread/goal/set\"") {
                goal_status = if line.contains("\"status\":\"paused\"") { "paused" } else { "active" };
                if line.contains("\"objective\":\"new objective\"") { goal_objective = "new objective"; }
                goal_updated_at += 1;
            }
            writeln!(out, "{{\"id\":{id},\"result\":{{\"goal\":{{\"threadId\":\"t\",\"objective\":\"{goal_objective}\",\"status\":\"{goal_status}\",\"tokenBudget\":null,\"tokensUsed\":0,\"timeUsedSeconds\":0,\"createdAt\":1,\"updatedAt\":{goal_updated_at}}}}}}}").unwrap();
            if line.contains("\"method\":\"thread/goal/set\"") && line.contains("\"status\":\"active\"") {
                writeln!(out, "{{\"method\":\"turn/started\",\"params\":{{\"threadId\":\"t\",\"turn\":{{\"id\":\"current\",\"status\":\"inProgress\"}}}}}}").unwrap();
                writeln!(out, "{{\"id\":\"finish-id\",\"method\":\"item/tool/requestUserInput\",\"params\":{{\"threadId\":\"t\",\"turnId\":\"current\",\"itemId\":\"i\",\"questions\":[]}}}}").unwrap();
            }
        } else if line.contains("\"method\":\"initialize\"")
            || line.contains("\"method\":\"thread/goal/get\"")
        {
            let id = request_id(&line);
            if line.contains("initialize") && std::env::var_os("TWINNY_FIXTURE_FAIL_INITIALIZE").is_some() {
                writeln!(out, "{{\"id\":{id},\"error\":{{\"code\":-32603,\"message\":\"initialize rejected\"}}}}").unwrap();
            } else if line.contains("initialize") {
                writeln!(out, "{{\"id\":{id},\"result\":{{}}}}").unwrap();
            } else {
                if std::env::var_os("TWINNY_FIXTURE_TURN_BEFORE_GOAL").is_some() {
                    for 轮次标识 in ["old", "current"] {
                        writeln!(out, "{{\"method\":\"turn/started\",\"params\":{{\"threadId\":\"t\",\"turn\":{{\"id\":\"{轮次标识}\",\"status\":\"inProgress\"}}}}}}").unwrap();
                    }
                    out.flush().unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
                writeln!(out, "{{\"id\":{id},\"result\":{{\"goal\":{{\"threadId\":\"t\",\"status\":\"active\"}}}}}}").unwrap();
            }
        } else if line.contains("\"method\":\"turn/steer\"") || line.contains("\"method\":\"turn/interrupt\"") {
            let id = line.split("\"id\":").nth(1).unwrap()
                .split(|c: char| !c.is_ascii_digit()).next().unwrap();
            writeln!(out, "{{\"id\":{id},\"result\":{{}}}}").unwrap();
        } else if line.contains("\"method\":\"hooks/list\"")
            || line.contains("\"method\":\"thread/settings/update\"")
            || line.contains("\"method\":\"thread/resume\"") {
            let id = line.split("\"id\":").nth(1).unwrap()
                .split(|c: char| !c.is_ascii_digit()).next().unwrap();
            if line.contains("hooks/list") {
                writeln!(out, "{{\"id\":{id},\"result\":{{\"data\":[{{\"hooks\":[{{\"key\":\"context\",\"currentHash\":\"sha256:context\",\"command\":{hook},\"source\":\"sessionFlags\",\"matcher\":\"^Bash$\",\"enabled\":true}}]}}]}}}}").unwrap();
            } else if line.contains("thread/resume") {
                let provider = if std::env::var_os("TWINNY_FIXTURE_WRONG_PROVIDER").is_some() { "other-provider" } else { "test-provider" };
                writeln!(out, "{{\"id\":{id},\"result\":{{\"thread\":{{\"id\":\"t\"}},\"model\":\"test-model\",\"modelProvider\":\"{provider}\",\"reasoningEffort\":\"high\"}}}}").unwrap();
            } else if line.contains("collaborationMode") && std::env::var_os("TWINNY_FIXTURE_FAIL_DEFAULT").is_some() {
                writeln!(out, "{{\"id\":{id},\"error\":{{\"code\":-32603,\"message\":\"settings rejected\"}}}}").unwrap();
            } else if line.contains("thread/settings/update") && !line.contains("collaborationMode") && std::env::var_os("TWINNY_FIXTURE_FAIL_MODEL").is_some() {
                writeln!(out, "{{\"id\":{id},\"error\":{{\"code\":-32603,\"message\":\"model settings rejected\"}}}}").unwrap();
            } else {
                writeln!(out, "{{\"id\":{id},\"result\":{{}}}}").unwrap();
            }
        }
        if line.contains("\"method\":\"thread/goal/get\"") && std::env::var_os("TWINNY_FIXTURE_SHORT_TURNS").is_some() {
            writeln!(out, "{{\"method\":\"thread/goal/updated\",\"params\":{{\"threadId\":\"t\",\"goal\":{{\"threadId\":\"t\",\"status\":\"active\"}}}}}}").unwrap();
            for turn in ["one", "two", "three"] {
                writeln!(out, "{{\"method\":\"turn/started\",\"params\":{{\"threadId\":\"t\",\"turn\":{{\"id\":\"{turn}\"}}}}}}").unwrap();
                if turn == "three" {
                    writeln!(out, "{{\"method\":\"error\",\"params\":{{\"threadId\":\"t\",\"turnId\":\"three\",\"willRetry\":true,\"error\":{{\"message\":\"private-error\",\"codexErrorInfo\":{{\"responseStreamDisconnected\":{{\"httpStatusCode\":503}}}}}}}}}}").unwrap();
                }
                writeln!(out, "{{\"method\":\"turn/completed\",\"params\":{{\"threadId\":\"t\",\"turn\":{{\"id\":\"{turn}\",\"status\":\"completed\"}}}}}}").unwrap();
            }
            writeln!(out, "{{\"id\":\"finish-id\",\"method\":\"item/tool/requestUserInput\",\"params\":{{\"threadId\":\"t\",\"turnId\":\"three\",\"itemId\":\"i\",\"questions\":[]}}}}").unwrap();
        } else if line.contains("test/errors") || (line.contains("\"method\":\"thread/goal/get\"") && std::env::var_os("TWINNY_FIXTURE_AUTORUN").is_some() && !autorun_started) {
            autorun_started = true;
            if std::env::var_os("TWINNY_FIXTURE_TURN_BEFORE_GOAL").is_none() {
                for 轮次标识 in ["old", "current"] {
                    writeln!(out, "{{\"method\":\"turn/started\",\"params\":{{\"threadId\":\"t\",\"turn\":{{\"id\":\"{轮次标识}\",\"status\":\"inProgress\"}}}}}}").unwrap();
                }
            }
            for (thread, turn, message) in [
                ("other", "current", "other-thread"),
                ("t", "old", "old-turn"),
                ("t", "current", "accepted"),
            ] {
                writeln!(out, "{{\"method\":\"error\",\"params\":{{\"threadId\":\"{thread}\",\"turnId\":\"{turn}\",\"willRetry\":true,\"error\":{{\"message\":\"{message}\",\"codexErrorInfo\":{{\"kind\":\"network\"}}}},\"extra\":{{\"attempt\":2}}}}}}").unwrap();
            }
            writeln!(out, "{{\"id\":\"approval-id\",\"method\":\"item/commandExecution/requestApproval\",\"params\":{{\"threadId\":\"t\"}}}}").unwrap();
        } else if line.contains("\"id\":\"approval-id\"") {
            writeln!(file, "APPROVAL_REPLY={line}").unwrap();
            if std::env::var_os("TWINNY_FIXTURE_AUTORUN").is_some() {
                writeln!(out, "{{\"id\":\"finish-id\",\"method\":\"item/tool/requestUserInput\",\"params\":{{\"threadId\":\"t\",\"turnId\":\"current\",\"itemId\":\"i\",\"questions\":[]}}}}").unwrap();
            }
        } else if line.contains("\"id\":\"finish-id\"") {
            if recovery || std::env::var_os("TWINNY_FIXTURE_AUTORUN").is_some() || std::env::var_os("TWINNY_FIXTURE_SHORT_TURNS").is_some() {
                writeln!(out, "{{\"method\":\"thread/goal/cleared\",\"params\":{{\"threadId\":\"t\"}}}}").unwrap();
            }
        } else if line.contains("\"method\":\"test/finish\"") {
            writeln!(out, "{{\"method\":\"thread/goal/cleared\",\"params\":{{\"threadId\":\"t\"}}}}").unwrap();
        }
        out.flush().unwrap();
    }
}
