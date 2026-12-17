//! Volume normalization, filesystem type checks, and elevation detection.

use crate::exit::{Error, Result};
use crate::scan::paths::normalize_display_path;
use std::path::{Path, PathBuf};
use std::{fs, io};

#[derive(Debug, Clone)]
pub struct ScanTarget {
    pub volume: String,
    pub root: PathBuf,
}

pub fn resolve_target(volume: &str, subpath: Option<&Path>) -> Result<ScanTarget> {
    let (volume, base_root) = parse_volume(volume.trim())?;
    let root = match subpath {
        Some(sub) => base_root.join(sub),
        None => base_root,
    };
    if is_network_path(&root) {
        return Err(Error::Unsupported(format!(
            "lock.unsupported_fs: network share not supported: {}",
            root.display()
        )));
    }
    let meta = fs::metadata(&root).map_err(|source| {
        if source.kind() == io::ErrorKind::NotFound {
            Error::Input(format!("scan root does not exist: {}", root.display()))
        } else {
            Error::io("read scan root")(source)
        }
    })?;
    if !meta.is_dir() {
        return Err(Error::Input(format!(
            "scan root is not a directory: {}",
            root.display()
        )));
    }
    Ok(ScanTarget { volume, root })
}

pub fn volume_key(input: &str) -> Result<String> {
    parse_volume(input.trim()).map(|(key, _)| key)
}

fn parse_volume(input: &str) -> Result<(String, PathBuf)> {
    if input.is_empty() {
        return Err(Error::Cli("--volume must not be empty".into()));
    }
    let cleaned = input.trim_end_matches(['\\', '/']);
    let bytes = cleaned.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let letter = (bytes[0] as char).to_ascii_uppercase();
        let vol = format!("{letter}:");
        let root = PathBuf::from(format!("{letter}:\\"));
        return Ok((vol, root));
    }
    if input.starts_with(r"\\?\Volume{") {
        let vol = cleaned.to_owned();
        let root = PathBuf::from(format!("{vol}\\"));
        return Ok((vol, root));
    }
    let path_text = input.strip_prefix("dir:").unwrap_or(input);
    let path = Path::new(path_text);
    if path.is_absolute() && is_network_path(path) {
        return Err(Error::Unsupported(format!(
            "lock.unsupported_fs: network share not supported: {}",
            path.display()
        )));
    }
    let root = match fs::canonicalize(path) {
        Ok(canonical) if canonical.is_dir() => {
            Some(PathBuf::from(normalize_display_path(&canonical)))
        }
        _ if path.is_absolute() => Some(path.components().collect()),
        Err(source)
            if !matches!(
                source.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Err(Error::io("resolve scan volume")(source));
        }
        _ => None,
    };
    if let Some(root) = root {
        return Ok((format!("dir:{}", root.display()), root));
    }
    Err(Error::Cli(format!(
        "unsupported --volume format (expected e.g. C: or an existing directory): {input}"
    )))
}

fn is_network_path(path: &Path) -> bool {
    #[cfg(windows)]
    if let Some(std::path::Component::Prefix(prefix)) = path.components().next() {
        match prefix.kind() {
            std::path::Prefix::UNC(..) | std::path::Prefix::VerbatimUNC(..) => return true,
            std::path::Prefix::Disk(letter) => {
                // A mapped network drive (Z:\\) is a network path even though it looks local.
                const DRIVE_REMOTE: u32 = 4;
                let root = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
                let kind = unsafe {
                    windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr())
                };
                if kind == DRIVE_REMOTE {
                    return true;
                }
            }
            _ => {}
        }
    }
    let s = path.to_string_lossy();
    s.starts_with(r"\\") && !s.starts_with(r"\\?\") && !s.starts_with(r"\\.\")
}

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    false
}

#[cfg(not(all(windows, feature = "mft")))]
pub fn is_ntfs(_root: &Path) -> bool {
    false
}

#[cfg(windows)]
pub fn is_elevated() -> bool {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr::{from_mut, null_mut};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut raw = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
        return false;
    }
    // OpenProcessToken transfers ownership of the returned handle.
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut returned = 0;
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            from_mut(&mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    };
    ok != 0 && elevation.TokenIsElevated != 0
}

#[cfg(all(windows, feature = "mft"))]
pub fn is_ntfs(root: &Path) -> bool {
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;

    let Some(first) = root.components().next() else {
        return false;
    };
    let mut vol_str = first.as_os_str().to_string_lossy().into_owned();
    if !vol_str.ends_with('\\') {
        vol_str.push('\\');
    }
    let wide = crate::paths::wide(vol_str);
    let mut fs_name = [0u16; 32];
    let ok = unsafe {
        GetVolumeInformationW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            fs_name.as_mut_ptr(),
            fs_name.len() as u32,
        )
    };
    let name = fs_name.split(|&c| c == 0).next().unwrap_or_default();
    ok != 0 && String::from_utf16_lossy(name).eq_ignore_ascii_case("NTFS")
}
