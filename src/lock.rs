//! Per-volume advisory lock file under `<home>/locks/volume-<hash12>.lock`.

use crate::exit::{Error, Result};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_IDENTITY_RETRIES: usize = 5;

/// Advisory volume lock held for the lifetime of a mutating scan.
#[derive(Debug)]
pub struct VolumeLock {
    file: File,
    heartbeat: Heartbeat,
    pub path: PathBuf,
}

impl VolumeLock {
    /// Acquire the exclusive advisory lock for `volume`, waiting up to `timeout_ms` before returning `Busy`.
    pub fn acquire(locks_dir: &Path, volume: &str, timeout_ms: u64) -> Result<Self> {
        std::fs::create_dir_all(locks_dir).map_err(|source| Error::Io {
            context: "create locks directory",
            source,
        })?;
        let path = lock_path_for(locks_dir, volume);
        let started = Instant::now();
        let timeout = Duration::from_millis(timeout_ms);
        for _ in 0..MAX_IDENTITY_RETRIES {
            let mut file = open_lock(&path, true)?;
            loop {
                let acquired = try_lock(&file)?;
                if !same_file_as_path(&file, &path).map_err(lock_identity_error)? {
                    break;
                }
                if acquired {
                    let diag = serde_json::json!({
                        "holder": "arkos",
                        "pid": std::process::id(),
                        "volume": volume,
                        "started_at": crate::fmt::unix_now(),
                    });
                    // Diagnostic metadata is optional. The open file holds the lock.
                    let _ = file.set_len(0).and_then(|()| writeln!(file, "{diag}"));
                    let mut heartbeat = Heartbeat {
                        lock_path: Arc::new(Mutex::new(Some(path.clone()))),
                        started: crate::fmt::unix_now(),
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

    /// Write progress while this lock is held.
    pub fn heartbeat(&self) -> Heartbeat {
        Heartbeat {
            lock_path: Arc::clone(&self.heartbeat.lock_path),
            started: self.heartbeat.started,
            last: None,
        }
    }

    /// Probe the lock without waiting, creating a file, or writing holder metadata.
    pub fn is_free(locks_dir: &Path, volume: &str) -> Result<bool> {
        let path = lock_path_for(locks_dir, volume);
        for _ in 0..MAX_IDENTITY_RETRIES {
            let file = match open_lock(&path, false) {
                Ok(file) => file,
                Err(Error::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
                    return Ok(true);
                }
                Err(error) => return Err(error),
            };
            let acquired = try_lock(&file)?;
            if same_file_as_path(&file, &path).map_err(lock_identity_error)? {
                return Ok(acquired);
            }
        }
        Ok(false)
    }
}

fn open_lock(path: &Path, create: bool) -> Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(create)
        .truncate(false)
        .open(path)
        .map_err(|source| Error::Io {
            context: "open volume lock file",
            source,
        })
}

fn try_lock(file: &File) -> Result<bool> {
    try_lock_exclusive(file).map_err(|source| Error::Io {
        context: "lock volume file",
        source,
    })
}

fn lock_identity_error(source: io::Error) -> Error {
    Error::Io {
        context: "check volume lock identity",
        source,
    }
}

/// A scan whose last beat is older than this many seconds counts as stalled.
pub const STALL_SECS: i64 = 120;

/// Smallest gap between two beat writes.
const BEAT_INTERVAL: Duration = Duration::from_secs(5);

/// Sidecar path `<lock file>.hb` next to a lock file.
pub fn heartbeat_path(lock_path: &Path) -> PathBuf {
    let mut name = lock_path.as_os_str().to_owned();
    name.push(".hb");
    PathBuf::from(name)
}

/// What the sidecar says about the scan that holds a lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeartbeatInfo {
    pub pid: u32,
    pub started: i64,
    pub beat: i64,
    pub files: u64,
}

impl HeartbeatInfo {
    /// Seconds since the last beat when that is past [`STALL_SECS`], else `None`.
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
    HeartbeatInfo::parse(&std::fs::read_to_string(heartbeat_path(lock_path)).ok()?)
}

/// Heartbeat for a volume as `status` sees it, from the locks directory.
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
        let line = format!(
            "pid={} started={} beat={} files={files}\n",
            std::process::id(),
            self.started,
            crate::fmt::unix_now(),
        );
        let _ = crate::paths::atomic_write(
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
        if let Some(age) = hb.stalled_for(crate::fmt::unix_now()) {
            msg.push_str(&format!(
                "; that scan has not progressed for {age}s and looks stalled; check that pid {} is arkos before ending it if it is hung",
                hb.pid
            ));
        }
    } else {
        let holder = std::fs::read_to_string(path).unwrap_or_default();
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
            let _ = std::fs::remove_file(heartbeat_path(&path));
        }
    }
}

/// Compute the deterministic lock file path `volume-<hex12>.lock` for a volume identifier.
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
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in input.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[cfg(windows)]
fn try_lock_exclusive(file: &File) -> std::io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
    use windows_sys::Win32::Storage::FileSystem::{
        LockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    // Lock byte at offset 0x4000_0000 so offset 0 stays readable/writable by diagnostic inspection.
    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
    overlapped.Anonymous.Anonymous.Offset = 0x4000_0000;
    let ok = unsafe {
        LockFileEx(
            file.as_raw_handle(),
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut overlapped,
        )
    };
    if ok != 0 {
        return Ok(true);
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
        Ok(false)
    } else {
        Err(err)
    }
}

// Unix releases the whole-file flock with the last descriptor for the open file.
#[cfg(not(windows))]
fn try_lock_exclusive(file: &File) -> std::io::Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(std::fs::TryLockError::WouldBlock) => Ok(false),
        Err(std::fs::TryLockError::Error(err)) => Err(err),
    }
}

#[cfg(not(windows))]
fn same_file_as_path(file: &File, path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let current = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err),
    };
    let opened = file.metadata()?;
    Ok((opened.dev(), opened.ino()) == (current.dev(), current.ino()))
}

#[cfg(windows)]
fn same_file_as_path(file: &File, path: &Path) -> io::Result<bool> {
    let fresh = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err),
    };
    Ok(file_identity(file)? == file_identity(&fresh)?)
}

#[cfg(windows)]
fn file_identity(file: &File) -> io::Result<(u32, u32, u32)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
    ))
}
