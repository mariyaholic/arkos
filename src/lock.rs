//! Per-volume advisory lock file under `<home>/locks/volume-<hash12>.lock`.

use crate::exit::{Error, Result};
use crate::fmt::unix_now;
use crate::paths::{atomic_write, ignore_missing, open_lock_file};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_IDENTITY_RETRIES: usize = 5;

#[derive(Debug)]
pub struct VolumeLock {
    file: File,
    heartbeat: Heartbeat,
    pub path: PathBuf,
}

impl VolumeLock {
    pub fn acquire(locks_dir: &Path, volume: &str, timeout_ms: u64) -> Result<Self> {
        fs::create_dir_all(locks_dir).map_err(Error::io("create locks directory"))?;
        let path = lock_path_for(locks_dir, volume);
        let started = Instant::now();
        let timeout = Duration::from_millis(timeout_ms);
        for _ in 0..MAX_IDENTITY_RETRIES {
            let mut file = open_lock_file(&path, true).map_err(Error::io(OPEN_LOCK))?;
            loop {
                let Some(acquired) = lock_status(&file, &path)? else {
                    break;
                };
                if acquired {
                    let (pid, started_at) = (std::process::id(), unix_now());
                    let diag = serde_json::json!({
                        "holder": "arkos", "pid": pid, "volume": volume, "started_at": started_at,
                    });
                    // Diagnostic metadata is optional. The open file holds the lock.
                    let _ = file.set_len(0).and_then(|()| writeln!(file, "{diag}"));
                    let mut heartbeat = Heartbeat {
                        lock_path: Arc::new(Mutex::new(Some(path.clone()))),
                        started: unix_now(),
                        last: None,
                    };
                    heartbeat.beat(0);
                    return Ok(Self {
                        file,
                        heartbeat,
                        path,
                    });
                }
                let remaining = timeout.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    return Err(Error::Busy(busy_message(&path, volume, timeout_ms)));
                }
                std::thread::sleep(remaining.min(Duration::from_millis(25)));
            }
        }
        Err(Error::Busy(format!(
            "volume lock for {volume} kept changing identity; the lock file was replaced {MAX_IDENTITY_RETRIES} times"
        )))
    }
    pub fn heartbeat(&self) -> Heartbeat {
        Heartbeat {
            lock_path: Arc::clone(&self.heartbeat.lock_path),
            started: self.heartbeat.started,
            last: None,
        }
    }

    /// Confirm that the file this handle locks is still the file at the lock path.
    /// A wiped locks directory or a replaced lock file means exclusion was lost.
    pub fn verify(&self) -> Result<()> {
        let matches = same_file_as_path(&self.file, &self.path)
            .map_err(Error::io("check volume lock identity"))?;
        if matches {
            Ok(())
        } else {
            Err(Error::Busy(format!(
                "volume lock {} was removed or replaced during the scan",
                self.path.display()
            )))
        }
    }

    /// Probe the lock without waiting, creating a file, or writing holder metadata.
    pub fn is_free(locks_dir: &Path, volume: &str) -> Result<bool> {
        let path = lock_path_for(locks_dir, volume);
        for _ in 0..MAX_IDENTITY_RETRIES {
            let Some(file) =
                ignore_missing(open_lock_file(&path, false)).map_err(Error::io(OPEN_LOCK))?
            else {
                return Ok(true);
            };
            if let Some(acquired) = lock_status(&file, &path)? {
                return Ok(acquired);
            }
        }
        Ok(false)
    }
}

const OPEN_LOCK: &str = "open volume lock file";

fn lock_status(file: &File, path: &Path) -> Result<Option<bool>> {
    let acquired = try_lock_exclusive(file).map_err(Error::io("lock volume file"))?;
    let matches = same_file_as_path(file, path).map_err(Error::io("check volume lock identity"))?;
    Ok(matches.then_some(acquired))
}

/// A scan whose last beat is older than this many seconds counts as stalled.
pub const STALL_SECS: i64 = 120;

const BEAT_INTERVAL: Duration = Duration::from_secs(5);

pub fn heartbeat_path(lock_path: &Path) -> PathBuf {
    let mut path = lock_path.as_os_str().to_owned();
    path.push(".hb");
    path.into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeartbeatInfo {
    pub pid: u32,
    pub started: i64,
    pub beat: i64,
    pub files: u64,
}

impl HeartbeatInfo {
    pub fn stalled_for(&self, now: i64) -> Option<i64> {
        let age = now.saturating_sub(self.beat);
        (age > STALL_SECS).then_some(age)
    }
    fn parse(text: &str) -> Option<Self> {
        let (mut pid, mut started, mut beat, mut files) = (None, None, None, None);
        for part in text.split_whitespace() {
            let (k, v) = part.split_once('=')?;
            match k {
                "pid" => pid = v.parse().ok(),
                "started" => started = v.parse().ok(),
                "beat" => beat = v.parse().ok(),
                "files" => files = v.parse().ok(),
                _ => {}
            }
        }
        Some(Self {
            pid: pid?,
            started: started?,
            beat: beat?,
            files: files?,
        })
    }
}

/// Read the sidecar for the lock file at `lock_path`. A missing, partial or unparsable file
/// reads as `None` ("unknown"). Only trust the result while the lock is held.
pub fn read_heartbeat(lock_path: &Path) -> Option<HeartbeatInfo> {
    HeartbeatInfo::parse(&fs::read_to_string(heartbeat_path(lock_path)).ok()?)
}

pub fn read_heartbeat_for(locks_dir: &Path, volume: &str) -> Option<HeartbeatInfo> {
    read_heartbeat(&lock_path_for(locks_dir, volume))
}

/// Write a heartbeat from the scan loop at most once every five seconds.
#[derive(Debug)]
pub struct Heartbeat {
    lock_path: Arc<Mutex<Option<PathBuf>>>,
    started: i64,
    last: Option<Instant>,
}

impl Heartbeat {
    pub fn beat(&mut self, files: u64) {
        if self.last.is_some_and(|last| last.elapsed() < BEAT_INTERVAL) {
            return;
        }
        let lock_path = self.lock_path.lock().unwrap_or_else(|e| e.into_inner());
        let Some(path) = lock_path.as_deref() else {
            return;
        };
        self.last = Some(Instant::now());
        let (pid, started, beat) = (std::process::id(), self.started, unix_now());
        let line = format!("pid={pid} started={started} beat={beat} files={files}\n");
        let _ = atomic_write(
            &heartbeat_path(path),
            line.as_bytes(),
            "arkos-heartbeat",
            "write heartbeat",
        );
    }
}

fn busy_message(path: &Path, volume: &str, timeout_ms: u64) -> String {
    let mut msg = format!("volume lock for {volume} is held past {timeout_ms}ms");
    if let Some(hb) = read_heartbeat(path) {
        msg.push_str(&format!(" by a scan reporting pid {}", hb.pid));
        if let Some(age) = hb.stalled_for(unix_now()) {
            msg.push_str(&format!(
                "; that scan has not progressed for {age}s and looks stalled; check that pid {} is arkos before ending it if it is hung",
                hb.pid
            ));
        }
    } else {
        let holder = fs::read_to_string(path).unwrap_or_default();
        if !holder.trim().is_empty() {
            msg.push_str(&format!(": {}", holder.trim()));
        }
    }
    msg
}

impl Drop for VolumeLock {
    fn drop(&mut self) {
        let mut path = self
            .heartbeat
            .lock_path
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(path) = path
            .take()
            .filter(|path| same_file_as_path(&self.file, path).unwrap_or(false))
        {
            let _ = fs::remove_file(heartbeat_path(&path));
        }
    }
}

pub fn lock_path_for(locks_dir: &Path, volume: &str) -> PathBuf {
    let hash = fnv64(&lock_key(volume));
    locks_dir.join(format!("volume-{:012x}.lock", hash >> 16))
}

/// Case-fold drive letters and volume GUID paths, which Windows treats as case-insensitive. A
/// `dir:` key folds only on Windows; on Unix `/data/A` and `/data/a` are different directories.
fn lock_key(volume: &str) -> String {
    let is_drive = volume.len() == 2 && volume.ends_with(':');
    let is_guid = volume.starts_with(r"\\?\Volume{");
    if is_drive || is_guid || (cfg!(windows) && volume.starts_with("dir:")) {
        volume.to_ascii_uppercase()
    } else {
        volume.to_owned()
    }
}

fn fnv64(input: &str) -> u64 {
    input.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(windows)]
fn try_lock_exclusive(file: &File) -> std::io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
    use windows_sys::Win32::Storage::FileSystem::{
        LockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    // Keep the diagnostic bytes at offset zero available while holding the lock.
    let mut range: OVERLAPPED = unsafe { std::mem::zeroed() };
    range.Anonymous.Anonymous.Offset = 0x4000_0000;
    let flags = LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY;
    match crate::paths::win_ok(unsafe {
        LockFileEx(file.as_raw_handle(), flags, 0, 1, 0, &mut range)
    }) {
        Ok(()) => Ok(true),
        Err(err) if err.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) => Ok(false),
        Err(err) => Err(err),
    }
}

// Unix releases the whole-file flock with the last descriptor for the open file.
#[cfg(not(windows))]
fn try_lock_exclusive(file: &File) -> std::io::Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(fs::TryLockError::WouldBlock) => Ok(false),
        Err(fs::TryLockError::Error(err)) => Err(err),
    }
}

#[cfg(not(windows))]
fn same_file_as_path(file: &File, path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let Some(current) = ignore_missing(fs::metadata(path))? else {
        return Ok(false);
    };
    let opened = file.metadata()?;
    Ok((opened.dev(), opened.ino()) == (current.dev(), current.ino()))
}

#[cfg(windows)]
fn same_file_as_path(file: &File, path: &Path) -> io::Result<bool> {
    let Some(fresh) = ignore_missing(File::open(path))? else {
        return Ok(false);
    };
    Ok(file_identity(file)? == file_identity(&fresh)?)
}

#[cfg(windows)]
fn file_identity(file: &File) -> io::Result<(u32, u32, u32)> {
    let info = crate::elevated::file_info(file)?;
    Ok((
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
    ))
}
