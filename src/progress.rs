//! Throttled scan progress on stderr.

use crate::exit::Result;
use crate::lock::{Heartbeat, VolumeLock};
use std::io::{IsTerminal, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_millis(500);

/// Show throttled progress on a single line while updating the scan's heartbeat.
pub struct Reporter {
    sink: Option<Box<dyn Write + Send>>,
    interval: Duration,
    last_line: Option<(Instant, usize)>,
    heartbeat: Option<Heartbeat>,
    lock: Option<Arc<VolumeLock>>,
}

impl Reporter {
    pub fn off() -> Self {
        Self {
            sink: None,
            interval: INTERVAL,
            last_line: None,
            heartbeat: None,
            lock: None,
        }
    }

    /// Print to stderr when it is a terminal and `json` output is not requested.
    pub fn auto(json: bool) -> Self {
        if !json && std::io::stderr().is_terminal() {
            Self::to_writer(Box::new(std::io::stderr()), INTERVAL)
        } else {
            Self::off()
        }
    }
    pub fn to_writer(sink: Box<dyn Write + Send>, interval: Duration) -> Self {
        Self {
            sink: Some(sink),
            interval,
            ..Self::off()
        }
    }
    pub fn set_heartbeat(&mut self, heartbeat: Heartbeat) {
        self.heartbeat = Some(heartbeat);
    }
    pub fn clear_heartbeat(&mut self) {
        self.heartbeat = None;
    }
    pub fn set_lock(&mut self, lock: Arc<VolumeLock>) {
        self.lock = Some(lock);
    }
    pub fn clear_lock(&mut self) {
        self.lock = None;
    }
    /// Fail if the volume lock file was removed or replaced while the scan runs.
    pub fn verify_lock(&self) -> Result<()> {
        match &self.lock {
            Some(lock) => lock.verify(),
            None => Ok(()),
        }
    }
    pub fn tick(&mut self, files: u64, dirs: u64, bytes: u64) {
        if let Some(hb) = self.heartbeat.as_mut() {
            hb.beat(files);
        }
        let Some(sink) = self.sink.as_mut() else {
            return;
        };
        let now = Instant::now();
        let mut width = 0;
        if let Some((last, previous_width)) = self.last_line {
            if now.duration_since(last) < self.interval {
                return;
            }
            width = previous_width;
        }
        let size = crate::fmt::format_size(bytes.min(i64::MAX as u64) as i64);
        let line = format!("scanned {files} files, {dirs} dirs, {size}");
        let width = width.max(line.len());
        self.last_line = Some((now, width));
        let out = format!("\r{line:<width$}");
        let _ = sink.write_all(out.as_bytes()).and_then(|()| sink.flush());
    }
    pub fn finish(&mut self) {
        if let (Some(sink), Some((_, width))) = (self.sink.as_mut(), self.last_line.take()) {
            let clear = format!("\r{:width$}\r", "");
            let _ = sink.write_all(clear.as_bytes()).and_then(|()| sink.flush());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Shared(Arc<Mutex<Vec<u8>>>);
    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    fn capture(interval: Duration) -> (Reporter, impl Fn() -> String) {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let reporter = Reporter::to_writer(Box::new(Shared(bytes.clone())), interval);
        (reporter, move || {
            String::from_utf8(bytes.lock().unwrap().clone()).unwrap()
        })
    }
    #[test]
    fn off_reporter_prints_nothing() {
        let mut r = Reporter::off();
        r.tick(1, 1, 1);
        r.finish();
    }
    #[test]
    fn ticks_inside_the_interval_are_dropped() {
        let (mut r, text) = capture(Duration::from_secs(3600));
        r.tick(10, 2, 2048);
        r.tick(20, 4, 4096);
        let out = text();
        assert_eq!(out.matches("scanned").count(), 1);
        assert!(out.contains("scanned 10 files, 2 dirs, 2.0 KiB"));
    }
    #[test]
    fn zero_interval_prints_every_tick_and_finish_clears() {
        let (mut r, text) = capture(Duration::ZERO);
        r.tick(1, 1, 0);
        r.tick(2, 1, 0);
        assert_eq!(text().matches("scanned").count(), 2);
        r.finish();
        let out = text();
        assert!(out.ends_with('\r'));
        assert!(!out.contains('\x1b'));
        let clear = out.rsplit("\r").nth(1).unwrap();
        assert!(clear.len() >= "scanned 2 files, 1 dirs, 0 B".len() && clear.trim().is_empty());
    }
}
