//! USN record parsing and two-phase MFT scanning through a platform-independent source.

use crate::db::map_db_err;
use crate::exit::{Error, Result};
use crate::progress::Reporter;
use crate::scan::paths::{
    attrs_are_placeholder, matches_any_exclude, normalize_display_path, normalize_ext,
};
use crate::scan::walk::{
    commit_due, modified_epoch, ScanFilter, WalkStats, INSERT_DIR, INSERT_FILE, MAX_LOGGED_NAMES,
};
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::time::Instant;

/// More directories than this and the FRN map no longer fits the memory gate; the scan falls
/// back to the walk (logged as `mft-slow`).
pub const DIR_LIMIT: usize = 1_000_000;

const ATTR_DIRECTORY: u32 = 0x0010;
const ATTR_REPARSE_POINT: u32 = 0x0400;

/// MFT record number of `$Extend`, the directory that holds `$Quota`, `$ObjId`, `$Reparse`,
/// `$UsnJrnl` and the `$RmMetadata` tree.
const MFT_RECORD_EXTEND: u64 = 11;

/// The low 48 bits of a file reference number are the MFT record number; the high 16 bits are a
/// sequence number that changes when the record is reused.
const FRN_SEGMENT_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;

/// Seconds between 1601-01-01 (FILETIME epoch) and 1970-01-01.
const FILETIME_UNIX_DIFF_SECS: i64 = 11_644_473_600;

/// Convert a FILETIME (100 ns ticks since 1601) to Unix seconds.
pub fn filetime_to_unix(ft: u64) -> i64 {
    (ft / 10_000_000) as i64 - FILETIME_UNIX_DIFF_SECS
}

/// One `USN_RECORD_V2` from `FSCTL_ENUM_USN_DATA`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsnRecord {
    pub frn: u64,
    pub parent: u64,
    /// Update sequence number of the record.
    pub usn: i64,
    pub attrs: u32,
    /// USN record time as a FILETIME. This is the time of the last change, not of the last write.
    pub timestamp: u64,
    /// The name, in lossy form when it was not valid UTF-16.
    pub name: String,
    pub valid_unicode: bool,
}

impl UsnRecord {
    pub fn is_dir(&self) -> bool {
        self.attrs & ATTR_DIRECTORY != 0
    }

    pub fn is_reparse(&self) -> bool {
        self.attrs & ATTR_REPARSE_POINT != 0
    }
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// Parse one `FSCTL_ENUM_USN_DATA` output buffer: an 8-byte next-FRN followed by records.
///
/// Calls `f` for every version 2 record and returns the FRN to resume from, plus whether `f`
/// asked to stop. Records of other versions are skipped by length, and a malformed length ends
/// the buffer.
pub fn parse_usn_buffer(
    buf: &[u8],
    f: &mut dyn FnMut(UsnRecord) -> bool,
) -> io::Result<(u64, bool)> {
    let (header, mut rest) = buf.split_first_chunk::<8>().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "USN buffer shorter than its header",
        )
    })?;
    let next = u64::from_le_bytes(*header);
    while rest.len() >= 60 {
        let len = u32_at(rest, 0) as usize;
        let Some((record, tail)) = rest.split_at_checked(len).filter(|_| len >= 60) else {
            break;
        };
        rest = tail;
        let (start, len) = (
            usize::from(u16_at(record, 58)),
            usize::from(u16_at(record, 56)),
        );
        if u16_at(record, 4) != 2 || len & 1 != 0 || start + len > record.len() {
            continue;
        }
        let units: Vec<u16> = record[start..start + len]
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect();
        let (name, valid_unicode) = match String::from_utf16(&units) {
            Ok(name) => (name, true),
            Err(_) => (String::from_utf16_lossy(&units), false),
        };
        if !f(UsnRecord {
            frn: u64_at(record, 8),
            parent: u64_at(record, 16),
            usn: u64_at(record, 24) as i64,
            attrs: u32_at(record, 52),
            timestamp: u64_at(record, 32),
            name,
            valid_unicode,
        }) {
            return Ok((next, true));
        }
    }
    Ok((next, false))
}

/// Size and last-write time of one file, read through its handle.
#[derive(Debug, Clone, Copy)]
pub struct FileStat {
    pub size: i64,
    pub mtime: i64,
}

/// What the scan needs from a volume: enumeration and per-file stat by FRN.
pub trait UsnSource {
    /// Visit every record on the volume, in FRN order. The visitor returns `false` to stop early.
    fn enumerate(&self, f: &mut dyn FnMut(UsnRecord) -> bool) -> io::Result<()>;
    /// Logical size and last-write time of the file with this FRN. USN records carry neither.
    fn stat(&self, frn: u64) -> io::Result<FileStat>;
}

/// Result of an MFT scan attempt.
#[derive(Debug)]
pub enum UsnScan {
    Done(Box<(WalkStats, MftDiag)>),
    /// The directory map passed the limit; nothing was written and the caller should walk.
    TooManyDirs,
}

/// What the MFT reader saw, for the scan log of an experimental run.
#[derive(Debug, Default, Clone)]
pub struct MftDiag {
    /// Lowest and highest USN among the records seen in phase 1, with the range asked for.
    pub usn_min: Option<i64>,
    pub usn_max: Option<i64>,
    pub records_phase1: u64,
    pub records_phase2: u64,
    pub dirs: u64,
    /// Directories whose parent chain does not reach the root, and a sample of the parent FRNs.
    pub orphan_dirs: u64,
    pub orphan_parents: Vec<u64>,
    /// Files whose parent directory did not exist after phase 1.
    pub late_files: u64,
    pub phase1_ms: u64,
    pub resolve_ms: u64,
    pub dirs_ms: u64,
    pub phase2_ms: u64,
    pub finalize_ms: u64,
}

/// Most orphan parent FRNs kept for the log.
const MAX_ORPHAN_SAMPLE: usize = 10;

impl std::fmt::Display for MftDiag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let usn = match (self.usn_min, self.usn_max) {
            (Some(lo), Some(hi)) => format!("{lo}..{hi}"),
            _ => "none".to_owned(),
        };
        let orphans: Vec<String> = self
            .orphan_parents
            .iter()
            .map(|p| format!("{p:#x}"))
            .collect();
        write!(
            f,
            "mft_diag usn_seen={usn} usn_asked=0..max records_phase1={} records_phase2={} dirs={} \
             orphan_dirs={} orphan_parent_frns=[{}] late_files={} phase1_ms={} resolve_ms={} \
             dirs_ms={} phase2_ms={} finalize_ms={}",
            self.records_phase1,
            self.records_phase2,
            self.dirs,
            self.orphan_dirs,
            orphans.join(","),
            self.late_files,
            self.phase1_ms,
            self.resolve_ms,
            self.dirs_ms,
            self.phase2_ms,
            self.finalize_ms
        )
    }
}

#[derive(Debug, Clone)]
enum Res {
    Dir(String, i32),
    /// Matched an exclude, was not valid Unicode, or sits below one that did.
    Excluded,
    /// The parent chain does not reach the root.
    Orphan,
}

/// The walk omits the NTFS metafiles below `$Extend`.
fn is_extend_frn(frn: u64) -> bool {
    frn & FRN_SEGMENT_MASK == MFT_RECORD_EXTEND
}

fn join_win(dir: &str, name: &str) -> String {
    let separator = if dir.ends_with('\\') { "" } else { "\\" };
    format!("{dir}{separator}{name}")
}

fn is_excluded(filter: &ScanFilter<'_>, name: &str, path: &str) -> bool {
    filter.excludes_exact(Path::new(path)) || matches_any_exclude(name, path, filter.globs)
}

fn note_non_unicode(stats: &mut WalkStats, parent_path: &str, name: &str) {
    stats.skipped += 1;
    stats.non_unicode_total += 1;
    if stats.non_unicode.len() < MAX_LOGGED_NAMES {
        stats.non_unicode.push(join_win(parent_path, name));
    }
}

/// Resolve directories first, then write files under the ledger ID of each parent.
#[allow(clippy::too_many_arguments)]
pub fn scan_with_source(
    conn: &Connection,
    snapshot_id: i64,
    root: &Path,
    root_frn: u64,
    src: &dyn UsnSource,
    filter: ScanFilter<'_>,
    progress: &mut Reporter,
    dir_limit: usize,
) -> Result<UsnScan> {
    let enum_err = |source| Error::Io {
        context: "enumerate MFT",
        source,
    };
    let mut stats = WalkStats::default();

    let mut nodes = HashMap::new();
    let mut bad_names: Vec<(u64, u64, String)> = Vec::new();
    let mut diag = MftDiag::default();
    let t_phase1 = Instant::now();
    src.enumerate(&mut |rec| {
        diag.records_phase1 += 1;
        diag.usn_min = Some(diag.usn_min.map_or(rec.usn, |m| m.min(rec.usn)));
        diag.usn_max = Some(diag.usn_max.map_or(rec.usn, |m| m.max(rec.usn)));
        if rec.is_dir() && !rec.is_reparse() && rec.frn != root_frn && !is_extend_frn(rec.frn) {
            if rec.valid_unicode {
                nodes.insert(rec.frn, (rec.parent, rec.name));
            } else {
                bad_names.push((rec.frn, rec.parent, rec.name));
            }
        }
        nodes.len() <= dir_limit
    })
    .map_err(enum_err)?;
    diag.phase1_ms = t_phase1.elapsed().as_millis() as u64;
    if nodes.len() > dir_limit {
        return Ok(UsnScan::TooManyDirs);
    }
    let t_resolve = Instant::now();

    // Resolve every directory to a path, counting each excluded or orphaned directory once.
    let root_display = normalize_display_path(root);
    let root_name = root
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| root_display.clone());
    let mut resolved = HashMap::with_capacity(nodes.len() + 1);
    resolved.insert(root_frn, Res::Dir(root_display.clone(), 0));
    let mut frns: Vec<_> = nodes.keys().copied().collect();
    frns.sort_unstable();
    let mut chain = Vec::new();
    for mut frn in frns {
        let mut base = loop {
            if let Some(result) = resolved.get(&frn) {
                break result.clone();
            }
            if is_extend_frn(frn) {
                break Res::Excluded;
            }
            let Some((parent, _)) = nodes.get(&frn).filter(|_| chain.len() <= nodes.len()) else {
                stats.denied += 1;
                diag.orphan_dirs += 1;
                if diag.orphan_parents.len() < MAX_ORPHAN_SAMPLE {
                    diag.orphan_parents.push(frn);
                }
                break Res::Orphan;
            };
            chain.push(frn);
            frn = *parent;
        };
        while let Some(frn) = chain.pop() {
            if let Res::Dir(path, depth) = &base {
                let name = &nodes[&frn].1;
                let child = join_win(path, name);
                base = if is_excluded(&filter, name, &child) {
                    stats.skipped += 1;
                    Res::Excluded
                } else {
                    Res::Dir(child, depth + 1)
                };
            }
            resolved.insert(frn, base.clone());
        }
    }
    for (frn, parent, name) in bad_names {
        let parent_path = match resolved.get(&parent) {
            Some(Res::Dir(path, _)) => path,
            _ => "",
        };
        note_non_unicode(&mut stats, parent_path, &name);
        resolved.insert(frn, Res::Excluded);
    }

    diag.resolve_ms = t_resolve.elapsed().as_millis() as u64;
    let t_dirs = Instant::now();

    let mut dirs: Vec<_> = resolved
        .iter()
        .filter_map(|(&frn, result)| match result {
            Res::Dir(path, depth) => Some((*depth, path, frn)),
            _ => None,
        })
        .collect();
    dirs.sort_unstable();

    let tx = conn.unchecked_transaction().map_err(map_db_err)?;
    let mut since = Instant::now();
    let mut ops = 0;
    let mut wrote = || -> Result<()> {
        ops += 1;
        if commit_due(ops, since) {
            since = Instant::now();
            ops = 0;
            conn.execute_batch("COMMIT; BEGIN").map_err(map_db_err)?;
        }
        Ok(())
    };
    let mut insert_dir = conn.prepare_cached(INSERT_DIR).map_err(map_db_err)?;
    let mut dir_ids = HashMap::with_capacity(dirs.len());
    for (depth, path, frn) in dirs {
        let (parent, name, mtime) = match nodes.get(&frn) {
            Some((parent, name)) => (dir_ids.get(parent).copied(), name.as_str(), None),
            None => (
                None,
                root_name.as_str(),
                std::fs::metadata(root)
                    .ok()
                    .and_then(|m| modified_epoch(&m)),
            ),
        };
        insert_dir
            .execute(params![snapshot_id, parent, path, name, depth, mtime, 0, 0])
            .map_err(map_db_err)?;
        dir_ids.insert(frn, conn.last_insert_rowid());
        stats.dirs += 1;
        if depth > 0 {
            progress.tick(stats.files, stats.dirs, stats.bytes);
            wrote()?;
        }
    }
    drop(nodes);

    diag.dirs = stats.dirs;
    diag.dirs_ms = t_dirs.elapsed().as_millis() as u64;
    let t_phase2 = Instant::now();

    let mut totals: HashMap<i64, (i64, i64)> = HashMap::new();
    let mut db_err = None;
    let mut insert_file = conn.prepare_cached(INSERT_FILE).map_err(map_db_err)?;
    src.enumerate(&mut |rec| {
        diag.records_phase2 += 1;
        if rec.frn == root_frn || (rec.is_dir() && !rec.is_reparse()) || is_extend_frn(rec.parent) {
            return true;
        }
        let (parent_path, dir_id) = match resolved.get(&rec.parent) {
            Some(Res::Dir(path, _)) => (path, dir_ids[&rec.parent]),
            Some(Res::Excluded) => return true,
            _ => {
                stats.denied += 1;
                diag.late_files += 1;
                return true;
            }
        };
        if !rec.valid_unicode {
            note_non_unicode(&mut stats, parent_path, &rec.name);
            return true;
        }
        let full = join_win(parent_path, &rec.name);
        if is_excluded(&filter, &rec.name, &full) {
            stats.skipped += 1;
            return true;
        }
        // A cloud placeholder is a reparse point that is still an ordinary file with a size.
        let placeholder = attrs_are_placeholder(rec.attrs);
        let (size, mtime, ext) = if rec.is_reparse() && !placeholder {
            (0, filetime_to_unix(rec.timestamp), None)
        } else {
            let Ok(stat) = src.stat(rec.frn) else {
                stats.denied += 1;
                return true;
            };
            (stat.size, stat.mtime, normalize_ext(&rec.name))
        };
        let write = insert_file
            .execute(params![snapshot_id, dir_id, rec.name, size, mtime, ext])
            .map_err(map_db_err)
            .and_then(|_| wrote());
        if let Err(e) = write {
            db_err = Some(e);
            return false;
        }
        let (bytes, files) = totals.entry(dir_id).or_default();
        *bytes += size;
        *files += 1;
        stats.files += 1;
        stats.bytes += size as u64;
        stats.placeholders += u64::from(placeholder);
        progress.tick(stats.files, stats.dirs, stats.bytes);
        true
    })
    .map_err(enum_err)?;
    if let Some(e) = db_err {
        return Err(e);
    }
    diag.phase2_ms = t_phase2.elapsed().as_millis() as u64;
    let t_finalize = Instant::now();

    let mut update = conn
        .prepare_cached("UPDATE arkos_dirs SET bytes = ?1, files = ?2 WHERE id = ?3")
        .map_err(map_db_err)?;
    for (dir_id, (bytes, files)) in totals {
        update
            .execute(params![bytes, files, dir_id])
            .map_err(map_db_err)?;
    }
    tx.commit().map_err(map_db_err)?;
    diag.finalize_ms = t_finalize.elapsed().as_millis() as u64;

    stats.non_unicode.sort();
    Ok(UsnScan::Done(Box::new((stats, diag))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::migrate;

    const ROOT: u64 = 5;

    fn record_bytes(frn: u64, parent: u64, attrs: u32, name: &[u16]) -> Vec<u8> {
        let name_bytes = name.len() * 2;
        let len = (60 + name_bytes).div_ceil(8) * 8;
        let mut b = vec![0u8; len];
        b[0..4].copy_from_slice(&(len as u32).to_le_bytes());
        b[4..6].copy_from_slice(&2u16.to_le_bytes());
        b[8..16].copy_from_slice(&frn.to_le_bytes());
        b[16..24].copy_from_slice(&parent.to_le_bytes());
        b[32..40].copy_from_slice(&132_000_000_000_000_000u64.to_le_bytes());
        b[52..56].copy_from_slice(&attrs.to_le_bytes());
        b[56..58].copy_from_slice(&(name_bytes as u16).to_le_bytes());
        b[58..60].copy_from_slice(&60u16.to_le_bytes());
        for (i, u) in name.iter().enumerate() {
            b[60 + i * 2..62 + i * 2].copy_from_slice(&u.to_le_bytes());
        }
        b
    }

    #[test]
    fn parses_records_and_resume_frn() {
        let mut buf = 777u64.to_le_bytes().to_vec();
        let n: Vec<u16> = "a.txt".encode_utf16().collect();
        buf.extend(record_bytes(10, ROOT, 0x20, &n));
        let bad = [0x0062u16, 0xD800, 0x0063]; // unpaired surrogate
        buf.extend(record_bytes(11, ROOT, 0x10, &bad));
        // A version 3 record is skipped by length.
        let mut v3 = record_bytes(12, ROOT, 0x20, &n);
        v3[4..6].copy_from_slice(&3u16.to_le_bytes());
        buf.extend(v3);

        let mut seen = Vec::new();
        let (next, stopped) = parse_usn_buffer(&buf, &mut |r| {
            seen.push(r);
            true
        })
        .unwrap();
        assert_eq!(next, 777);
        assert!(!stopped);
        assert_eq!(seen.len(), 2);
        for (record, expected) in seen
            .iter()
            .zip([("a.txt", true, false), ("b\u{fffd}c", false, true)])
        {
            assert_eq!(
                (record.name.as_str(), record.valid_unicode, record.is_dir()),
                expected
            );
        }
        assert_eq!((seen[0].frn, seen[0].parent), (10, ROOT));

        let (_, stopped) = parse_usn_buffer(&buf, &mut |_| false).unwrap();
        assert!(stopped);
        assert!(parse_usn_buffer(&[0u8; 4], &mut |_| true).is_err());
    }

    #[test]
    fn filetime_converts_to_unix_seconds() {
        for seconds in [0, 86_400] {
            assert_eq!(
                filetime_to_unix(116_444_736_000_000_000 + 10_000_000 * seconds),
                seconds as i64
            );
        }
    }

    struct Fake {
        records: Vec<UsnRecord>,
        sizes: HashMap<u64, i64>,
    }

    impl UsnSource for Fake {
        fn enumerate(&self, f: &mut dyn FnMut(UsnRecord) -> bool) -> io::Result<()> {
            for r in &self.records {
                if !f(r.clone()) {
                    break;
                }
            }
            Ok(())
        }

        fn stat(&self, frn: u64) -> io::Result<FileStat> {
            match self.sizes.get(&frn) {
                Some(&size) => Ok(FileStat {
                    size,
                    mtime: 1_700_000_000,
                }),
                None => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            }
        }
    }

    fn rec(frn: u64, parent: u64, attrs: u32, name: &str) -> UsnRecord {
        UsnRecord {
            frn,
            parent,
            usn: frn as i64,
            attrs,
            timestamp: 132_000_000_000_000_000,
            name: name.to_owned(),
            valid_unicode: true,
        }
    }

    fn fake() -> Fake {
        let dir = 0x10;
        let file = 0x20;
        let reparse_dir = 0x10 | 0x400;
        let mut bad = rec(30, 10, file, "b\u{fffd}d");
        bad.valid_unicode = false;
        Fake {
            records: vec![
                rec(10, ROOT, dir, "a"),
                rec(17, 10, dir, "b"), // record 11 is $Extend, so not 11
                rec(12, ROOT, dir, "node_modules"),
                rec(13, 12, dir, "x"),
                rec(14, ROOT, reparse_dir, "link"),
                rec(15, 99, dir, "lost-dir"),
                rec(16, 15, dir, "below-lost"),
                rec(20, 10, file, "f1.txt"),
                rec(21, 17, file, "g.tar.GZ"),
                rec(22, 13, file, "hidden.bin"),
                rec(23, 50, file, "late.txt"),
                rec(24, 10, file, "cannot-stat"),
                bad,
                rec(26, 10, file, "skip.tmp"),
                rec(27, 16, file, "in-lost.txt"),
            ],
            sizes: HashMap::from([(20, 100), (21, 200), (22, 999), (26, 1), (27, 5)]),
        }
    }

    fn setup() -> (Connection, i64) {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        migrate(&conn).unwrap();
        conn.execute(
            "INSERT INTO arkos_snapshots(volume, root, mode, elevated, state, started_at)
             VALUES('C:', 'C:\\', 'mft', 1, 'running', 0)",
            [],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        (conn, id)
    }

    fn scan(
        conn: &Connection,
        id: i64,
        src: &Fake,
        globs: &[String],
        limit: usize,
    ) -> Result<UsnScan> {
        let filter = ScanFilter {
            globs,
            ..ScanFilter::default()
        };
        scan_with_source(
            conn,
            id,
            Path::new("C:\\"),
            ROOT,
            src,
            filter,
            &mut Reporter::off(),
            limit,
        )
    }

    fn done(scan: Result<UsnScan>) -> (WalkStats, MftDiag) {
        let UsnScan::Done(done) = scan.unwrap() else {
            panic!("expected a finished scan")
        };
        *done
    }

    #[test]
    fn two_phase_scan_writes_dirs_files_and_counts() {
        let globs = vec!["node_modules".to_owned(), "*.tmp".to_owned()];
        let (conn, id) = setup();
        let (stats, diag) = done(scan(&conn, id, &fake(), &globs, DIR_LIMIT));

        let dirs: Vec<(String, i32, Option<i64>)> = conn
            .prepare("SELECT path, depth, parent_id FROM arkos_dirs WHERE snapshot_id = ?1 ORDER BY depth, path")
            .unwrap()
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        let paths: Vec<&str> = dirs.iter().map(|d| d.0.as_str()).collect();
        assert_eq!(paths, vec!["C:\\", "C:\\a", "C:\\a\\b"]);
        assert!(dirs[0].2.is_none() && dirs[1].2.is_some() && dirs[2].2.is_some());

        let mut files: Vec<(String, i64, Option<String>)> = conn
            .prepare(
                "SELECT d.path || '|' || f.name, f.size, f.ext FROM arkos_files f
                 JOIN arkos_dirs d ON d.id = f.dir_id ORDER BY 1",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        files.sort();
        assert_eq!(
            files,
            vec![
                (
                    "C:\\a\\b|g.tar.GZ".to_owned(),
                    200,
                    Some("tar.gz".to_owned())
                ),
                ("C:\\a|f1.txt".to_owned(), 100, Some("txt".to_owned())),
                ("C:\\|link".to_owned(), 0, None),
            ]
        );
        let a: (i64, i64) = conn
            .query_row(
                "SELECT bytes, files FROM arkos_dirs WHERE path = 'C:\\a'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(a, (100, 1));

        assert_eq!((stats.dirs, stats.files, stats.bytes), (3, 3, 300));
        // denied: the orphan directory, late.txt (unknown parent), cannot-stat, and in-lost.txt.
        assert_eq!(stats.denied, 4);
        // skipped: node_modules (once, not its children), the non-Unicode name, and skip.tmp.
        assert_eq!(stats.skipped, 3);
        assert_eq!(stats.non_unicode, vec!["C:\\a\\b\u{fffd}d".to_owned()]);

        assert_eq!(diag.records_phase1, 15);
        assert_eq!(diag.records_phase2, 15);
        assert_eq!((diag.usn_min, diag.usn_max), (Some(10), Some(30)));
        assert_eq!(diag.orphan_dirs, 1);
        assert_eq!(diag.orphan_parents, vec![99]);
        assert_eq!(diag.late_files, 2);
        let line = diag.to_string();
        assert!(line.contains("orphan_parent_frns=[0x63]"), "{line}");
        assert!(line.contains("usn_seen=10..30"), "{line}");
    }

    #[test]
    fn extend_is_matched_by_record_number_and_not_by_sequence() {
        for (frn, expected) in [
            (11, true),
            (0x000b_0000_0000_000b, true),
            (0xffff_0000_0000_000b, true),
            (0x000b_0000_0000_000c, false),
            (0x000b_0000_0000_0000, false),
        ] {
            assert_eq!(is_extend_frn(frn), expected, "{frn:#x}");
        }
    }

    #[test]
    fn ntfs_metafiles_below_extend_are_skipped_without_counts() {
        let (conn, id) = setup();
        let (dir, file) = (0x10, 0x20);
        let extend = 0x000b_0000_0000_000b; // FRN with sequence 0xb, record 11
        let src = Fake {
            records: vec![
                rec(10, ROOT, dir, "a"),
                rec(40, extend, dir, "$RmMetadata"),
                rec(43, 40, dir, "$Txf"),
                rec(20, 10, file, "ok.txt"),
                rec(41, extend, file, "$Quota"),
                rec(42, 40, file, "$Repair"),
                rec(44, 43, file, "$TxfLog"),
                rec(23, 50, file, "late.txt"),
                rec(24, 10, file, "cannot-stat"),
            ],
            sizes: HashMap::from([(20, 5), (41, 1), (42, 1), (44, 1)]),
        };
        let (stats, diag) = done(scan(&conn, id, &src, &[], DIR_LIMIT));
        assert_eq!((stats.dirs, stats.files, stats.bytes), (2, 1, 5));
        // denied: late.txt (unknown parent 50) and cannot-stat; no metafile counts.
        assert_eq!(stats.denied, 2);
        assert_eq!(stats.skipped, 0);
        assert_eq!(diag.orphan_dirs, 0);
        assert!(diag.orphan_parents.is_empty());
        assert_eq!(diag.late_files, 1);
    }

    #[test]
    fn a_cloud_placeholder_keeps_its_logical_size_and_is_counted() {
        let (conn, id) = setup();
        let file = 0x20;
        let src = Fake {
            records: vec![
                rec(10, ROOT, 0x10, "docs"),
                // Reparse point with RECALL_ON_DATA_ACCESS: a OneDrive style placeholder.
                rec(20, 10, file | 0x400 | 0x40_0000, "online.docx"),
                // A plain reparse point is still a size-0 entry.
                rec(21, 10, file | 0x400, "link.lnk"),
            ],
            sizes: HashMap::from([(20, 4096), (21, 77)]),
        };
        let (stats, _) = done(scan(&conn, id, &src, &[], DIR_LIMIT));
        assert_eq!((stats.files, stats.bytes, stats.placeholders), (2, 4096, 1));
        let ext: Option<String> = conn
            .query_row(
                "SELECT ext FROM arkos_files WHERE name = 'online.docx'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ext.as_deref(), Some("docx"));
    }

    #[test]
    fn too_many_directories_writes_nothing_and_asks_for_the_walk() {
        let (conn, id) = setup();
        assert!(matches!(
            scan(&conn, id, &fake(), &[], 3).unwrap(),
            UsnScan::TooManyDirs
        ));
        let n: i64 = conn
            .query_row(
                "SELECT count(*) FROM arkos_dirs WHERE snapshot_id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn a_failed_insert_rolls_back_the_transaction() {
        let (conn, id) = setup();
        conn.execute_batch(
            "CREATE TRIGGER boom BEFORE INSERT ON arkos_files
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .unwrap();
        assert!(scan(&conn, id, &fake(), &[], DIR_LIMIT).is_err());
        conn.execute_batch("BEGIN; COMMIT;").unwrap();
        let n: i64 = conn
            .query_row("SELECT count(*) FROM arkos_dirs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }
}
