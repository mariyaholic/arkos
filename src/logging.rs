//! JSONL log with three rotated copies.

use crate::paths::{lock_file, parent_dir};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const MAX_LOG_BYTES: u64 = 1_048_576;
const LOG_KEEP: usize = 3;

/// Bounded rolling file logger under `<home>/logs/arkos.log`.
pub struct Logger {
    path: PathBuf,
}

impl Logger {
    pub fn new(logs_dir: &Path) -> Self {
        Self {
            path: logs_dir.join("arkos.log"),
        }
    }

    /// Append a log event when the log is writable.
    pub fn event(&self, kind: &str, message: &str) {
        let _ = self.try_event(kind, message);
    }

    fn try_event(&self, kind: &str, message: &str) -> io::Result<()> {
        fs::create_dir_all(parent_dir(&self.path))?;
        let _lock = lock_file(&self.path.with_extension("log.lock"))?;
        match fs::metadata(&self.path) {
            Ok(meta) if meta.len() >= MAX_LOG_BYTES => self.rotate()?,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let line = serde_json::json!({
            "at": crate::fmt::unix_now(),
            "kind": kind,
            "message": message,
        });
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?
            .write_all(format!("{line}\n").as_bytes())
    }

    fn rotate(&self) -> io::Result<()> {
        for idx in (0..LOG_KEEP).rev() {
            let src = if idx == 0 {
                self.path.clone()
            } else {
                self.path.with_extension(format!("log.{idx}"))
            };
            let dst = self.path.with_extension(format!("log.{}", idx + 1));
            match fs::rename(src, dst) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}
