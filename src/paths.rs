//! Path resolution for Arkos (`ARKOS_HOME` or `%LOCALAPPDATA%\mariyaholic\shimatsu`).

use crate::exit::{Error, Result};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Testable environment snapshot for deterministic path resolution.
#[derive(Debug, Clone)]
pub struct PathEnvironment {
    pub windows: bool,
    pub vars: BTreeMap<String, OsString>,
}

impl PathEnvironment {
    pub fn capture() -> Self {
        let vars = ["ARKOS_HOME", "LOCALAPPDATA", "HOME", "XDG_DATA_HOME"]
            .into_iter()
            .filter_map(|k| std::env::var_os(k).map(|v| (k.to_owned(), v)))
            .collect();
        Self {
            windows: cfg!(windows),
            vars,
        }
    }
    fn absolute(&self, key: &str) -> Result<Option<PathBuf>> {
        let path = self
            .vars
            .get(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        match path {
            Some(path) if !path.is_absolute() => {
                Err(Error::Cli(format!("{key} must be an absolute path")))
            }
            path => Ok(path),
        }
    }
}

/// Resolved filesystem locations owned by Arkos and the Shimatsu ledger.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Paths {
    pub home: PathBuf,
    pub db: PathBuf,
    pub locks: PathBuf,
    pub config: PathBuf,
    pub logs: PathBuf,
}

impl Paths {
    pub fn resolve(env: &PathEnvironment) -> Result<Self> {
        let home = if let Some(explicit) = env.absolute("ARKOS_HOME")? {
            explicit
        } else if env.windows {
            env.absolute("LOCALAPPDATA")?
                .ok_or_else(|| Error::Cli("missing LOCALAPPDATA and ARKOS_HOME".into()))?
                .join("mariyaholic")
                .join("shimatsu")
        } else if let Some(xdg) = env.absolute("XDG_DATA_HOME")? {
            xdg.join("mariyaholic").join("shimatsu")
        } else {
            env.absolute("HOME")?
                .ok_or_else(|| Error::Cli("missing HOME and ARKOS_HOME".into()))?
                .join(".local/share/mariyaholic/shimatsu")
        };
        Ok(Self::from_home(home))
    }
    pub fn from_home(home: impl AsRef<Path>) -> Self {
        let home = home.as_ref().to_path_buf();
        Self {
            db: home.join("shimatsu.sqlite"),
            locks: home.join("locks"),
            config: home.join("arkos.toml"),
            logs: home.join("logs"),
            home,
        }
    }
    pub fn ensure_dirs(&self) -> Result<()> {
        for dir in [&self.home, &self.locks, &self.logs] {
            fs::create_dir_all(dir).map_err(Error::io("create arkos directory"))?;
        }
        Ok(())
    }
}

pub(crate) fn ignore_missing<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

pub(crate) fn temp_name(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{}-{nanos}-{seq}", std::process::id())
}

/// Sync a sibling temporary file before renaming it over `path`.
pub(crate) fn atomic_write(
    path: &Path,
    bytes: &[u8],
    prefix: &str,
    context: &'static str,
) -> Result<()> {
    let dir = parent_dir(path);
    fs::create_dir_all(dir).map_err(Error::io(context))?;
    let (temp, mut file) = loop {
        let temp = dir.join(temp_name(prefix));
        match create_new_file(&temp, false, "temporary file exists", context) {
            Ok(file) => break (temp, file),
            Err(Error::Refused(_)) => continue,
            Err(error) => return Err(error),
        }
    };
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(source) = written.and_then(|()| fs::rename(&temp, path)) {
        let _ = fs::remove_file(&temp);
        return Err(Error::io(context)(source));
    }
    // Make the rename durable on Unix; Windows has no portable directory fsync.
    #[cfg(unix)]
    if let Ok(dir) = File::open(dir) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Create a file exclusively, optionally creating parents first.
pub(crate) fn create_new_file(
    path: &Path,
    create_parent: bool,
    exists_label: &str,
    context: &'static str,
) -> Result<std::fs::File> {
    if create_parent {
        fs::create_dir_all(parent_dir(path)).map_err(Error::io(context))?;
    }
    File::create_new(path).map_err(|source| {
        if source.kind() == io::ErrorKind::AlreadyExists {
            Error::Refused(format!("{exists_label}: {}", path.display()))
        } else {
            Error::io(context)(source)
        }
    })
}

/// Hold a stable lock file across an operation that replaces another file.
pub(crate) fn lock_file(path: &Path) -> io::Result<File> {
    let file = open_lock_file(path, true)?;
    file.lock()?;
    Ok(file)
}

pub(crate) fn open_lock_file(path: &Path, create: bool) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(create)
        .truncate(false)
        .open(path)
}

#[cfg(windows)]
pub(crate) fn wide(value: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    value.as_ref().encode_wide().chain(Some(0)).collect()
}

#[cfg(windows)]
pub(crate) fn win_ok(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
pub(crate) struct TempDir {
    pub path: PathBuf,
}

#[cfg(test)]
impl TempDir {
    pub fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(temp_name(prefix));
        fs::create_dir_all(&path).expect("create test temp dir");
        Self { path }
    }
}

#[cfg(test)]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}
