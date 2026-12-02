//! Pin the data directory chain and check the fixed files before elevated writes.

use crate::exit::Result;
use crate::paths::{PathEnvironment, Paths};
use std::path::PathBuf;

#[derive(Default)]
pub struct PinnedDirs {
    active: bool,
    #[cfg(windows)]
    handles: Vec<std::fs::File>,
}

impl PinnedDirs {
    pub fn is_active(&self) -> bool {
        self.active
    }
    pub fn pinned_count(&self) -> usize {
        #[cfg(windows)]
        {
            self.handles.len()
        }
        #[cfg(not(windows))]
        {
            0
        }
    }
}

pub fn data_chain(paths: &Paths, env: &PathEnvironment) -> Vec<PathBuf> {
    let explicit = env.vars.get("ARKOS_HOME").is_some_and(|v| !v.is_empty());
    let local = env.vars.get("LOCALAPPDATA").filter(|v| !v.is_empty());
    let mut chain = vec![paths.home.clone(), paths.locks.clone(), paths.logs.clone()];
    if let Some(local) = local.filter(|_| env.windows && !explicit) {
        let local = PathBuf::from(local);
        let suite = local.join("mariyaholic");
        chain.splice(..1, [local, suite.clone(), suite.join("shimatsu")]);
    }
    chain
}

pub fn enter(paths: &Paths, chain: &[PathBuf]) -> Result<PinnedDirs> {
    if crate::volumes::is_elevated() {
        enter_forced(paths, chain)
    } else {
        Ok(PinnedDirs::default())
    }
}

#[doc(hidden)]
#[cfg(not(windows))]
pub fn enter_forced(_paths: &Paths, _chain: &[PathBuf]) -> Result<PinnedDirs> {
    Ok(PinnedDirs::default())
}
#[doc(hidden)]
#[cfg(windows)]
pub use win::enter_forced;

#[cfg(any(windows, test))]
fn normalize_for_compare(path: &str) -> String {
    let path = path.replace('/', "\\").to_lowercase();
    let (prefix, rest) = if let Some(unc) = path.strip_prefix(r"\\?\unc\") {
        (r"\\", unc)
    } else if let Some(local) = path.strip_prefix(r"\\?\") {
        ("", local)
    } else if let Some(unc) = path.strip_prefix(r"\\") {
        (r"\\", unc)
    } else {
        ("", path.as_str())
    };
    let mut parts = Vec::new();
    for part in rest.split('\\') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    format!("{prefix}{}", parts.join("\\"))
}

#[cfg(any(windows, test))]
fn final_path_matches(expected: &str, final_path: &str) -> bool {
    normalize_for_compare(expected) == normalize_for_compare(final_path)
}

#[cfg(windows)]
pub(crate) use win::file_info;
#[cfg(windows)]
mod win {
    use super::{final_path_matches, PinnedDirs};
    use crate::exit::{Error, Result};
    use crate::paths::{ignore_missing, wide, Paths};
    use std::fs::{self, File, OpenOptions};
    use std::io;
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use std::path::{Path, PathBuf};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, GetFinalPathNameByHandleW, GetLongPathNameW,
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
        FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, VOLUME_NAME_DOS,
    };

    pub fn enter_forced(paths: &Paths, chain: &[PathBuf]) -> Result<PinnedDirs> {
        let mut handles = Vec::new();
        if let Some(first) = chain.first() {
            let mut missing = Vec::new();
            for parent in first.ancestors().skip(1) {
                if parent
                    .try_exists()
                    .map_err(Error::io("check arkos parent directory"))?
                {
                    // Pin the existing ancestor before creating directories beneath it.
                    if !missing.is_empty() {
                        handles.push(pin_dir(parent)?);
                    }
                    break;
                }
                missing.push(parent);
            }
            for parent in missing.into_iter().rev() {
                handles.push(pin_dir(parent)?);
            }
        }
        for dir in chain {
            handles.push(pin_dir(dir)?);
        }
        check_fixed_files(paths)?;
        Ok(PinnedDirs {
            active: true,
            handles,
        })
    }
    fn open(path: &Path, access: u32, share: u32) -> io::Result<File> {
        OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES | access)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | share)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }
    pub(crate) fn file_info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
        // The Win32 output structure accepts zero initialization.
        let mut info = unsafe { std::mem::zeroed() };
        crate::paths::win_ok(unsafe {
            GetFileInformationByHandle(file.as_raw_handle(), &mut info)
        })?;
        Ok(info)
    }
    fn pin_dir(dir: &Path) -> Result<File> {
        if let Err(error) = fs::create_dir(dir) {
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(Error::io("create arkos directory")(error));
            }
        }
        // List access makes Windows enforce the sharing mode and hold the directory in place.
        let file = open(dir, FILE_LIST_DIRECTORY, 0).map_err(Error::io("pin arkos directory"))?;
        let attrs = file_info(&file)
            .map_err(Error::io("read directory attributes"))?
            .dwFileAttributes;
        if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(Error::Refused(format!(
                "{} is a reparse point (junction or symbolic link); elevated runs refuse to write through one. Remove it, or run Arkos from a prompt that is not elevated",
                dir.display()
            )));
        }
        if attrs & FILE_ATTRIBUTE_DIRECTORY == 0 {
            return Err(Error::Refused(format!(
                "{} is not a folder; elevated runs need a real folder there",
                dir.display()
            )));
        }
        let handle = file.as_raw_handle();
        let flags = FILE_NAME_NORMALIZED | VOLUME_NAME_DOS;
        let resolved =
            read_name(|buf, size| unsafe { GetFinalPathNameByHandleW(handle, buf, size, flags) })
                .map_err(Error::io("resolve directory path"))?;
        if !final_path_matches(&dir.to_string_lossy(), &resolved) {
            let name = wide(dir);
            let long = read_name(|buf, size| unsafe { GetLongPathNameW(name.as_ptr(), buf, size) });
            if !long.is_ok_and(|name| final_path_matches(&name, &resolved)) {
                return Err(Error::Refused(format!(
                    "{} resolves to {resolved}; elevated runs refuse to write through a redirected folder",
                    dir.display()
                )));
            }
        }
        Ok(file)
    }
    fn read_name(read: impl Fn(*mut u16, u32) -> u32) -> io::Result<String> {
        let mut buf = vec![0u16; 1024];
        loop {
            let len = read(buf.as_mut_ptr(), buf.len() as u32) as usize;
            match len {
                0 => return Err(io::Error::last_os_error()),
                len if len < buf.len() => return Ok(String::from_utf16_lossy(&buf[..len])),
                len => buf.resize(len + 1, 0),
            }
        }
    }
    fn check_file(path: &Path) -> Result<()> {
        const CONTEXT: &str = "check arkos file";
        let Some(file) =
            ignore_missing(open(path, 0, FILE_SHARE_DELETE)).map_err(Error::io(CONTEXT))?
        else {
            return Ok(());
        };
        let info = file_info(&file).map_err(Error::io(CONTEXT))?;
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(Error::Refused(format!(
                "{} is a reparse point (symbolic link or similar); elevated runs refuse to write through one",
                path.display()
            )));
        }
        if info.nNumberOfLinks > 1 {
            return Err(Error::Refused(format!(
                "{} has {} hard links; elevated runs refuse a file that is also reachable by another name",
                path.display(), info.nNumberOfLinks
            )));
        }
        Ok(())
    }
    fn check_fixed_files(paths: &Paths) -> Result<()> {
        for suffix in ["", "-wal", "-shm"] {
            let mut name = paths.db.as_os_str().to_owned();
            name.push(suffix);
            check_file(Path::new(&name))?;
        }
        check_file(&paths.config)?;
        check_file(&paths.config.with_extension("toml.lock"))?;
        for name in [
            "update-state.json",
            "update-state.json.lock",
            "schedule.json",
            "schedule.json.lock",
        ] {
            check_file(&paths.home.join(name))?;
        }
        for name in [
            "arkos.log",
            "arkos.log.1",
            "arkos.log.2",
            "arkos.log.3",
            "arkos.log.lock",
        ] {
            check_file(&paths.logs.join(name))?;
        }
        const CONTEXT: &str = "list locks directory";
        for entry in fs::read_dir(&paths.locks).map_err(Error::io(CONTEXT))? {
            check_file(&entry.map_err(Error::io(CONTEXT))?.path())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths_compare_after_windows_normalization() {
        for (expected, actual, matches) in [
            (r"C:\Users\Me\Data", r"\\?\c:\users\me\DATA", true),
            (r"C:\Users\Me\Data", r"\\?\C:\Users\Me\Data", true),
            (r"C:/Users/Me/Data", r"\\?\C:\Users\Me\Data\", true),
            (r"C:\Users\Me\.\Data", r"C:\Users\Me\Data", true),
            (r"C:\Users\x\..\Me\Data", r"\\?\C:\Users\Me\Data", true),
            (r"C:\", r"\\?\C:\", true),
            (r"\\host\share\dir", r"\\?\UNC\HOST\share\dir", true),
            (r"C:\Users\Me\Data", r"\\?\C:\Windows\System32", false),
            (r"C:\Users\Me\Data", r"\\?\D:\Users\Me\Data", false),
            (r"C:\a\b", r"\\?\C:\a\b\c", false),
            (r"\\host\share", r"\\?\C:\host\share", false),
        ] {
            assert_eq!(
                final_path_matches(expected, actual),
                matches,
                "{expected} vs {actual}"
            );
        }
    }
    #[test]
    fn data_chain_starts_at_arkos_home_or_local_app_data() {
        let base = std::env::temp_dir();
        let (home, local) = (base.join("h"), base.join("l"));
        let mut env = PathEnvironment {
            windows: true,
            vars: [
                ("ARKOS_HOME".into(), home.clone().into()),
                ("LOCALAPPDATA".into(), local.clone().into()),
            ]
            .into(),
        };
        let paths = Paths::resolve(&env).unwrap();
        assert_eq!(
            data_chain(&paths, &env),
            [home.clone(), home.join("locks"), home.join("logs")]
        );

        env.vars.remove("ARKOS_HOME");
        let paths = Paths::resolve(&env).unwrap();
        let suite = local.join("mariyaholic");
        let shimatsu = suite.join("shimatsu");
        let expected = [
            local,
            suite,
            shimatsu.clone(),
            shimatsu.join("locks"),
            shimatsu.join("logs"),
        ];
        assert_eq!(data_chain(&paths, &env), expected);
    }
}
