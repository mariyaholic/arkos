//! Elevation-gated NTFS MFT accelerator (§5.2) with explicit refusal / unsupported exits.

use crate::exit::{Error, Result};
use crate::progress::Reporter;
use crate::scan::paths::normalize_display_path;
use crate::scan::walk::{walk_into_snapshot, ScanFilter};
use crate::scan::ScanOutcome;
use rusqlite::Connection;
use std::path::Path;

/// Check build support, filesystem support and elevation in that order.
pub fn check_ready(built: bool, ntfs: bool, elevated: bool) -> Result<()> {
    match (built, ntfs, elevated) {
        (false, _, _) => Err(Error::Unsupported(
            "mft mode requires a Windows build with the `mft` feature enabled".into(),
        )),
        (_, false, _) => Err(Error::Unsupported(
            "mft mode requires an NTFS volume (FAT32, exFAT and ReFS are walked instead)".into(),
        )),
        (_, _, false) => Err(Error::Refused(
            "--mode mft requires an elevated token on Windows; run unelevated with --mode walk or --mode auto".into(),
        )),
        _ => Ok(()),
    }
}

/// Check whether `--mode mft` can execute in the current build and privilege context.
pub fn ensure_mft_ready(root: &Path) -> Result<()> {
    use crate::volumes::{is_elevated, is_ntfs};
    let built = cfg!(all(windows, feature = "mft"));
    check_ready(built, built && is_ntfs(root), built && is_elevated())
}

/// The drive letter when `root` is a volume root such as `C:\`, `None` for any subtree.
///
/// USN enumeration covers a whole volume and cannot be scoped to a folder, so only a volume root
/// can use it.
pub fn volume_root_letter(root: &Path) -> Option<char> {
    let s = normalize_display_path(root);
    let mut chars = s.chars();
    let letter = chars.next().filter(char::is_ascii_alphabetic)?;
    if chars.next() != Some(':') {
        return None;
    }
    match chars.as_str() {
        "" | "\\" | "/" => Some(letter.to_ascii_uppercase()),
        _ => None,
    }
}

/// Read USN records on an elevated NTFS volume or walk a subtree.
/// Explicit MFT requests return an error if the volume cannot be opened or the directory limit is reached.
pub fn mft_into_snapshot(
    conn: &mut Connection,
    snapshot_id: i64,
    root: &Path,
    filter: ScanFilter<'_>,
    progress: &mut Reporter,
    explicit: bool,
) -> Result<ScanOutcome> {
    ensure_mft_ready(root)?;
    mft_into_snapshot_ready(conn, snapshot_id, root, filter, progress, explicit)
}

pub(super) fn mft_into_snapshot_ready(
    conn: &mut Connection,
    snapshot_id: i64,
    root: &Path,
    filter: ScanFilter<'_>,
    progress: &mut Reporter,
    explicit: bool,
) -> Result<ScanOutcome> {
    #[cfg(not(all(windows, feature = "mft")))]
    let note = {
        let _ = explicit;
        None
    };
    #[cfg(all(windows, feature = "mft"))]
    let note = Some(match volume_root_letter(root) {
        None => "mft needs a volume root; walked the subtree".to_owned(),
        Some(letter) => {
            use super::usn::{scan_with_source, UsnScan, DIR_LIMIT};
            match win::Volume::open(letter).and_then(|v| win::root_frn(root).map(|frn| (v, frn))) {
                Ok((volume, frn)) => match scan_with_source(
                    conn, snapshot_id, root, frn, &volume, filter, progress, DIR_LIMIT,
                )? {
                    UsnScan::Done(done) => {
                        let (stats, diag) = *done;
                        return Ok(ScanOutcome { stats, mode: "mft", note: Some(diag.to_string()) });
                    }
                    UsnScan::TooManyDirs if explicit => return Err(Error::Unsupported(format!(
                        "mft-slow: more than {DIR_LIMIT} directories; use --mode auto to walk instead"
                    ))),
                    UsnScan::TooManyDirs => format!(
                        "mft-slow: more than {DIR_LIMIT} directories; walked instead"
                    ),
                },
                Err(e) if explicit => return Err(Error::Unsupported(format!(
                    "mft-unavailable: cannot open the volume ({e}); use --mode auto to walk instead"
                ))),
                Err(e) => format!("mft-unavailable: {e}; walked instead"),
            }
        }
    });
    let stats = walk_into_snapshot(conn, snapshot_id, root, filter, progress)?;
    Ok(ScanOutcome {
        stats,
        mode: "walk",
        note,
    })
}

/// Windows volume and file handles for USN enumeration.
#[cfg(all(windows, feature = "mft"))]
mod win {
    use crate::scan::usn::{filetime_to_unix, parse_usn_buffer, FileStat, UsnRecord, UsnSource};
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use std::ptr;
    use windows_sys::Win32::Foundation::{
        ERROR_HANDLE_EOF, GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FileIdType, GetFileInformationByHandle, OpenFileById,
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_DESCRIPTOR,
        FILE_ID_DESCRIPTOR_0, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Ioctl::{FSCTL_ENUM_USN_DATA, MFT_ENUM_DATA_V0};
    use windows_sys::Win32::System::IO::DeviceIoControl;

    /// Output buffer for one `FSCTL_ENUM_USN_DATA` call.
    const BUF_BYTES: usize = 64 * 1024;
    const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

    fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // CreateFileW and OpenFileById return an owned handle on success.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    fn open(path: &str, access: u32, share: u32, flags: u32) -> io::Result<OwnedHandle> {
        let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
        owned(unsafe {
            CreateFileW(
                wide.as_ptr(),
                access,
                share,
                ptr::null(),
                OPEN_EXISTING,
                flags,
                ptr::null_mut(),
            )
        })
    }

    fn file_info(handle: OwnedHandle) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
        let mut info = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info)
    }

    fn join_halves(high: u32, low: u32) -> u64 {
        (u64::from(high) << 32) | u64::from(low)
    }

    pub(super) struct Volume(OwnedHandle);

    impl Volume {
        pub(super) fn open(letter: char) -> io::Result<Self> {
            open(
                &format!(r"\\.\{letter}:"),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                0,
            )
            .map(Self)
        }
    }

    pub(super) fn root_frn(root: &Path) -> io::Result<u64> {
        let info = file_info(open(
            &root.to_string_lossy(),
            FILE_READ_ATTRIBUTES,
            SHARE_ALL,
            FILE_FLAG_BACKUP_SEMANTICS,
        )?)?;
        Ok(join_halves(info.nFileIndexHigh, info.nFileIndexLow))
    }

    impl UsnSource for Volume {
        fn enumerate(&self, f: &mut dyn FnMut(UsnRecord) -> bool) -> io::Result<()> {
            let mut input = MFT_ENUM_DATA_V0 {
                StartFileReferenceNumber: 0,
                LowUsn: 0,
                HighUsn: i64::MAX,
            };
            // u64 elements keep the buffer 8-byte aligned, as the records expect.
            let mut buf = vec![0u64; BUF_BYTES / 8];
            loop {
                let mut returned = 0u32;
                let ok = unsafe {
                    DeviceIoControl(
                        self.0.as_raw_handle(),
                        FSCTL_ENUM_USN_DATA,
                        &input as *const MFT_ENUM_DATA_V0 as *const c_void,
                        std::mem::size_of::<MFT_ENUM_DATA_V0>() as u32,
                        buf.as_mut_ptr() as *mut c_void,
                        BUF_BYTES as u32,
                        &mut returned,
                        ptr::null_mut(),
                    )
                };
                if ok == 0 {
                    let error = io::Error::last_os_error();
                    return if error.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) {
                        Ok(())
                    } else {
                        Err(error)
                    };
                }
                let bytes = unsafe {
                    std::slice::from_raw_parts(buf.as_ptr() as *const u8, returned as usize)
                };
                let (next, stopped) = parse_usn_buffer(bytes, f)?;
                if stopped {
                    return Ok(());
                }
                input.StartFileReferenceNumber = next;
            }
        }

        fn stat(&self, frn: u64) -> io::Result<FileStat> {
            let id = FILE_ID_DESCRIPTOR {
                dwSize: std::mem::size_of::<FILE_ID_DESCRIPTOR>() as u32,
                Type: FileIdType,
                Anonymous: FILE_ID_DESCRIPTOR_0 { FileId: frn as i64 },
            };
            let handle = owned(unsafe {
                OpenFileById(
                    self.0.as_raw_handle(),
                    &id,
                    FILE_READ_ATTRIBUTES,
                    SHARE_ALL,
                    ptr::null(),
                    FILE_FLAG_BACKUP_SEMANTICS,
                )
            })?;
            let info = file_info(handle)?;
            let mtime = info.ftLastWriteTime;
            Ok(FileStat {
                size: join_halves(info.nFileSizeHigh, info.nFileSizeLow) as i64,
                mtime: filetime_to_unix(join_halves(mtime.dwHighDateTime, mtime.dwLowDateTime)),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_volume_root_can_use_usn() {
        assert_eq!(volume_root_letter(Path::new("C:\\")), Some('C'));
        assert_eq!(volume_root_letter(Path::new("d:")), Some('D'));
        assert_eq!(volume_root_letter(Path::new("C:\\Users")), None);
        assert_eq!(volume_root_letter(Path::new("/tmp")), None);
        assert_eq!(volume_root_letter(Path::new("\\\\server\\share")), None);
    }

    #[test]
    fn readiness_table() {
        assert!(check_ready(true, true, true).is_ok());
        assert!(matches!(
            check_ready(false, true, true),
            Err(Error::Unsupported(_))
        ));
        assert!(matches!(
            check_ready(true, false, true),
            Err(Error::Unsupported(_))
        ));
        assert!(matches!(
            check_ready(true, true, false),
            Err(Error::Refused(_))
        ));
    }
}
