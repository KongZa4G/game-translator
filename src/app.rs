//! Where the app keeps its files (next to the exe) and a tiny logger (the release build has no console).
use std::io::Write;
use std::path::PathBuf;

pub fn dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn path(name: &str) -> PathBuf {
    dir().join(name)
}

const LOG_FILE: &str = "game-translator.log";

/// Starts a fresh log for this run.
pub fn reset_log() {
    let _ = std::fs::write(path(LOG_FILE), "");
}

pub fn log(msg: &str) {
    println!("{msg}"); // visible when run from a terminal / debug build
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path(LOG_FILE)) {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[{:02}:{:02}:{:02}] {msg}", (secs / 3600) % 24, (secs / 60) % 60, secs % 60);
    }
}
