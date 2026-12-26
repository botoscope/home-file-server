//! Minimal logger: one line per event with local time, written to
//! `fserver.log` next to the executable (and to stdout in console mode).

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

struct Logger {
    file: Option<File>,
    stdout: bool,
}

static LOGGER: OnceLock<Mutex<Logger>> = OnceLock::new();

/// The log is rotated once at start-up when it grows past this size.
const MAX_SIZE: u64 = 5 * 1024 * 1024;

pub fn log_path() -> PathBuf {
    crate::state::exe_dir().join("fserver.log")
}

pub fn init(stdout: bool) {
    let path = log_path();
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > MAX_SIZE {
            let _ = std::fs::rename(&path, crate::state::exe_dir().join("fserver.log.old"));
        }
    }
    let file = OpenOptions::new().create(true).append(true).open(&path).ok();
    let _ = LOGGER.set(Mutex::new(Logger { file, stdout }));
}

pub fn write(level: &str, msg: &str) {
    let line = format!("{} [{}] {}\n", timestamp(), level, msg);
    match LOGGER.get() {
        Some(logger) => {
            let mut guard = logger.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(file) = guard.file.as_mut() {
                let _ = file.write_all(line.as_bytes());
            }
            if guard.stdout {
                print!("{line}");
            }
        }
        None => eprint!("{line}"),
    }
}

fn timestamp() -> String {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: GetLocalTime only fills the structure passed to it.
    let t = unsafe {
        let mut t = std::mem::zeroed();
        GetLocalTime(&mut t);
        t
    };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

#[macro_export]
macro_rules! log_info {
    ($($arg:tt)*) => { $crate::logger::write("INFO", &format!($($arg)*)) };
}

#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)*) => { $crate::logger::write("WARN", &format!($($arg)*)) };
}

#[macro_export]
macro_rules! log_error {
    ($($arg:tt)*) => { $crate::logger::write("ERROR", &format!($($arg)*)) };
}
