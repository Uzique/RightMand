//! A minimal `log` backend: stderr plus `~/Library/Logs/RightMand/rightmand.log`.
//!
//! RightMand logs a handful of lines per day (start-up, permission changes,
//! tap recoveries, failed launches), so the logger favours simplicity over
//! throughput. Nothing on the event tap thread ever logs.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use log::{LevelFilter, Log, Metadata, Record};

/// Start a fresh log file once the old one passes this size.
const MAX_LOG_BYTES: u64 = 512 * 1024;
/// Set to `debug` or `trace` for more detail.
const LEVEL_ENV: &str = "RIGHTMAND_LOG";

struct Logger {
    file: Mutex<Option<File>>,
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or_default();
        let line = format!("{seconds} {:<5} {}\n", record.level(), record.args());
        eprint!("{line}");
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(file) = file.as_mut() {
            let _ = file.write_all(line.as_bytes());
        }
    }

    fn flush(&self) {
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(file) = file.as_mut() {
            let _ = file.flush();
        }
    }
}

/// Installs the logger. Call once, first thing in `main`.
pub fn init() {
    let level = match std::env::var(LEVEL_ENV).as_deref() {
        Ok("trace") => LevelFilter::Trace,
        Ok("debug") => LevelFilter::Debug,
        Ok("warn") => LevelFilter::Warn,
        Ok("off") => LevelFilter::Off,
        _ => LevelFilter::Info,
    };
    let logger = Box::leak(Box::new(Logger {
        file: Mutex::new(open_log_file()),
    }));
    if log::set_logger(logger).is_ok() {
        log::set_max_level(level);
    }
}

fn open_log_file() -> Option<File> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let dir = home.join("Library/Logs/RightMand");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("rightmand.log");
    let oversized = std::fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_LOG_BYTES);
    if oversized {
        let _ = std::fs::rename(&path, dir.join("rightmand.previous.log"));
    }
    OpenOptions::new().create(true).append(true).open(path).ok()
}
