use std::io::{self, BufRead, Write};
fn main() {
    let mut output = io::stdout().lock();
    let mut old = None;
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        if line.contains("test/hold") {
            let id = line.split("\"id\":").nth(1).unwrap().split(|c: char| !c.is_ascii_digit()).next().unwrap();
            if old.is_none() { old = Some(id.to_owned()); }
            writeln!(output, "{{\"method\":\"test/held\"}}").unwrap();
        } else if line.contains("test/release") {
            writeln!(output, "{{\"id\":{},\"result\":\"old\"}}", old.take().unwrap()).unwrap();
            writeln!(output, "{{\"method\":\"test/released\"}}").unwrap();
        } else if line.contains("test/new") {
            let id = line.split("\"id\":").nth(1).unwrap().split(|c: char| !c.is_ascii_digit()).next().unwrap();
            writeln!(output, "{{\"id\":{id},\"result\":\"new\"}}").unwrap();
        }
        output.flush().unwrap();
    }
}
