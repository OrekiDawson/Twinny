use std::io::{Read, Write};
use std::time::Duration;

#[cfg(windows)]
fn close_stdout() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(kind: u32) -> *mut std::ffi::c_void;
        fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
    }
    unsafe {
        assert_ne!(CloseHandle(GetStdHandle(-11i32 as u32)), 0);
    }
}

#[cfg(unix)]
fn close_stdout() {
    unsafe extern "C" {
        fn close(fd: i32) -> i32;
    }
    unsafe {
        assert_eq!(close(1), 0);
    }
}

fn main() {
    {
        let mut stdout = std::io::stdout().lock();
        writeln!(stdout, "{{\"method\":\"ready\"}}").unwrap();
        stdout.flush().unwrap();
        let mut bytes = [0; 4096];
        std::io::stdin().read_exact(&mut bytes).unwrap();
        if std::path::Path::new("early-response").exists() {
            writeln!(stdout, "{{\"id\":1,\"result\":{{\"early\":true}}}}").unwrap();
        }
        writeln!(stdout, "{{\"method\":\"before-close\"}}").unwrap();
        stdout.flush().unwrap();
    }
    close_stdout();
    std::thread::sleep(Duration::from_secs(60));
}
