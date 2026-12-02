//! USN record parsing and two-phase MFT scanning through a platform-independent source.

use super::SnapshotWriter;
use crate::db::map_db_err;
use crate::exit::{Error, Result};
use crate::progress::Reporter;
use crate::scan::paths::{
    attrs_are_placeholder, matches_any_exclude, normalize_display_path, normalize_ext,
};
use crate::scan::walk::{
    commit_due, modified_epoch, root_name, ScanFilter, WalkStats, MAX_LOGGED_NAMES,
};
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::fmt;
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

fn bytes<const N: usize>(buf: &[u8], offset: usize) -> [u8; N] {
    buf[offset..offset + N].try_into().unwrap()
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
        let len = u32::from_le_bytes(bytes(rest, 0)) as usize;
        let Some((record, tail)) = rest.split_at_checked(len).filter(|_| len >= 60) else {
            break;
        };
        rest = tail;
        let start = u16::from_le_bytes(bytes(record, 58)) as usize;
        let len = u16::from_le_bytes(bytes(record, 56)) as usize;
        if u16::from_le_bytes(bytes(record, 4)) != 2 || len & 1 != 0 || start + len > record.len() {
            continue;
        }
        let units = record[start..start + len].as_chunks::<2>().0;
        let mut valid_unicode = true;
        let name = char::decode_utf16(units.iter().copied().map(u16::from_le_bytes))
            .map(|ch| {
                ch.unwrap_or_else(|_| {
                    valid_unicode = false;
                    char::REPLACEMENT_CHARACTER
                })
            })
            .collect();
        if !f(UsnRecord {
            frn: u64::from_le_bytes(bytes(record, 8)),
            parent: u64::from_le_bytes(bytes(record, 16)),
            usn: i64::from_le_bytes(bytes(record, 24)),
            attrs: u32::from_le_bytes(bytes(record, 52)),
            timestamp: u64::from_le_bytes(bytes(record, 32)),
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

pub trait UsnSource {
    /// Visit every record on the volume, in FRN order. The visitor returns `false` to stop early.
    fn enumerate(&self, f: &mut dyn FnMut(UsnRecord) -> bool) -> io::Result<()>;
    /// Logical size and last-write time of the file with this FRN. USN records carry neither.
    fn stat(&self, frn: u64) -> io::Result<FileStat>;
}

#[derive(Debug)]
pub enum UsnScan {
    Done(Box<(WalkStats, MftDiag)>),
    /// The directory map passed the limit; nothing was written and the caller should walk.
    TooManyDirs,
}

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

const MAX_ORPHAN_SAMPLE: usize = 10;

impl fmt::Display for MftDiag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let usn = match (self.usn_min, self.usn_max) {
            (Some(lo), Some(hi)) => format!("{lo}..{hi}"),
            _ => "none".to_owned(),
        };
        let orphans: Vec<_> = self
            .orphan_parents
            .iter()
            .map(|p| format!("{p:#x}"))
            .collect();
        write!(f, "mft_diag usn_seen={usn} usn_asked=0..max")?;
        macro_rules! fields {
            ($($field:ident),* $(,)?) => {
                $(write!(f, concat!(" ", stringify!($field), "={}"), self.$field)?;)*
            };
        }
        fields!(records_phase1, records_phase2, dirs, orphan_dirs);
        write!(f, " orphan_parent_frns=[{}]", orphans.join(","))?;
        fields!(
            late_files,
            phase1_ms,
            resolve_ms,
            dirs_ms,
            phase2_ms,
            finalize_ms
        );
        Ok(())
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
    let mut stats = WalkStats::default();

    let mut nodes = HashMap::new();
    let mut bad_names: Vec<(u64, u64, String)> = Vec::new();
    let mut diag = MftDiag::default();
    let mut phase = Instant::now();
    let mut phase_ms = || {
        std::mem::replace(&mut phase, Instant::now())
            .elapsed()
            .as_millis() as u64
    };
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
    .map_err(Error::io("enumerate MFT"))?;
    diag.phase1_ms = phase_ms();
    if nodes.len() > dir_limit {
        return Ok(UsnScan::TooManyDirs);
    }

    // Resolve every directory to a path, counting each excluded or orphaned directory once.
    let root_display = normalize_display_path(root);
    let root_name = root_name(root, &root_display);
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

    diag.resolve_ms = phase_ms();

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
    let mut writer = SnapshotWriter::new(conn)?;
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
        let dir_id =
            writer.insert_dir(params![snapshot_id, parent, path, name, depth, mtime, 0, 0])?;
        dir_ids.insert(frn, dir_id);
        stats.dirs += 1;
        if depth > 0 {
            progress.tick(stats.files, stats.dirs, stats.bytes);
            wrote()?;
        }
    }
    drop(nodes);

    diag.dirs = stats.dirs;
    diag.dirs_ms = phase_ms();

    let mut totals: HashMap<i64, (i64, i64)> = HashMap::new();
    let mut db_err = None;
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
        let write = writer.insert_file(params![snapshot_id, dir_id, rec.name, size, mtime, ext]);
        let write = write.and_then(|_| wrote());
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
    .map_err(Error::io("enumerate MFT"))?;
    if let Some(e) = db_err {
        return Err(e);
    }
    diag.phase2_ms = phase_ms();

    let mut update = conn
        .prepare_cached("UPDATE arkos_dirs SET bytes = ?1, files = ?2 WHERE id = ?3")
        .map_err(map_db_err)?;
    for (dir_id, (bytes, files)) in totals {
        update
            .execute(params![bytes, files, dir_id])
            .map_err(map_db_err)?;
    }
    tx.commit().map_err(map_db_err)?;
    diag.finalize_ms = phase_ms();

    stats.non_unicode.sort();
    Ok(UsnScan::Done(Box::new((stats, diag))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db::migrate, top::collect_rows};
    use rusqlite::{types::FromSql, Params};

    const ROOT: u64 = 5;
    const DIR: u32 = ATTR_DIRECTORY;
    const FILE: u32 = 0x20;
    const REPARSE: u32 = ATTR_REPARSE_POINT;
    const TIMESTAMP: u64 = 132_000_000_000_000_000;

    #[test]
    fn parses_records_and_resume_frn() {
        let ascii: Vec<_> = "a.txt".encode_utf16().collect();
        let invalid = [0x0062, 0xD800, 0x0063];
        let mut buf = 777u64.to_le_bytes().to_vec();
        for (version, frn, attrs, name) in [
            (2u16, 10u64, FILE, ascii.as_slice()),
            (2, 11, DIR, &invalid),
            (3, 12, FILE, &ascii),
        ] {
            let name_bytes = name.len() * 2;
            let len = (60 + name_bytes).next_multiple_of(8);
            let mut record = vec![0; len];
            record[..4].copy_from_slice(&(len as u32).to_le_bytes());
            record[4..6].copy_from_slice(&version.to_le_bytes());
            record[8..16].copy_from_slice(&frn.to_le_bytes());
            record[16..24].copy_from_slice(&ROOT.to_le_bytes());
            record[32..40].copy_from_slice(&TIMESTAMP.to_le_bytes());
            record[52..56].copy_from_slice(&attrs.to_le_bytes());
            record[56..58].copy_from_slice(&(name_bytes as u16).to_le_bytes());
            record[58..60].copy_from_slice(&60u16.to_le_bytes());
            for (slot, unit) in record[60..].as_chunks_mut::<2>().0.iter_mut().zip(name) {
                *slot = unit.to_le_bytes();
            }
            buf.extend(record);
        }
        let mut seen = Vec::new();
        let result = parse_usn_buffer(&buf, &mut |record| {
            seen.push(record);
            true
        });
        assert_eq!(result.unwrap(), (777, false));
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
        assert!(parse_usn_buffer(&buf, &mut |_| false).unwrap().1);
        assert!(parse_usn_buffer(&[0; 4], &mut |_| true).is_err());
    }

    #[test]
    fn filetime_converts_to_unix_seconds() {
        for seconds in [0, 86_400] {
            let ticks = 116_444_736_000_000_000 + 10_000_000 * seconds;
            assert_eq!(filetime_to_unix(ticks), seconds as i64);
        }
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

    // Each row holds the FRN, parent FRN, attributes, name (or its lossy form), and stat size.
    type Record = (
        u64,
        u64,
        u32,
        std::result::Result<&'static str, &'static str>,
        Option<i64>,
    );

    struct Fake<'a>(&'a [Record]);

    impl UsnSource for Fake<'_> {
        fn enumerate(&self, f: &mut dyn FnMut(UsnRecord) -> bool) -> io::Result<()> {
            for &(frn, parent, attrs, name, _) in self.0 {
                if !f(UsnRecord {
                    frn,
                    parent,
                    attrs,
                    usn: frn as i64,
                    timestamp: TIMESTAMP,
                    name: name.unwrap_or_else(|lossy| lossy).to_owned(),
                    valid_unicode: name.is_ok(),
                }) {
                    break;
                }
            }
            Ok(())
        }

        fn stat(&self, frn: u64) -> io::Result<FileStat> {
            let size = self.0.iter().find(|row| row.0 == frn).and_then(|row| row.4);
            size.map(|size| FileStat {
                size,
                mtime: 1_700_000_000,
            })
            .ok_or_else(|| io::ErrorKind::PermissionDenied.into())
        }
    }

    const RECORDS: &[Record] = &[
        (10, ROOT, DIR, Ok("a"), None),
        (17, 10, DIR, Ok("b"), None),
        (12, ROOT, DIR, Ok("node_modules"), None),
        (13, 12, DIR, Ok("x"), None),
        (14, ROOT, DIR | REPARSE, Ok("link"), None),
        (15, 99, DIR, Ok("lost-dir"), None),
        (16, 15, DIR, Ok("below-lost"), None),
        (20, 10, FILE, Ok("f1.txt"), Some(100)),
        (21, 17, FILE, Ok("g.tar.GZ"), Some(200)),
        (22, 13, FILE, Ok("hidden.bin"), Some(999)),
        (23, 50, FILE, Ok("late.txt"), None),
        (24, 10, FILE, Ok("cannot-stat"), None),
        (30, 10, FILE, Err("b\u{fffd}d"), None),
        (26, 10, FILE, Ok("skip.tmp"), Some(1)),
        (27, 16, FILE, Ok("in-lost.txt"), Some(5)),
    ];

    fn setup() -> (Connection, i64) {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        migrate(&conn).unwrap();
        conn.execute(
            r"INSERT INTO arkos_snapshots(volume, root, mode, elevated, state, started_at)
             VALUES('C:', 'C:\', 'mft', 1, 'running', 0)",
            [],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        (conn, id)
    }

    fn scan(
        conn: &Connection,
        id: i64,
        records: &[Record],
        globs: &[String],
        limit: usize,
    ) -> Result<UsnScan> {
        let filter = ScanFilter {
            globs,
            ..Default::default()
        };
        scan_with_source(
            conn,
            id,
            Path::new(r"C:\"),
            ROOT,
            &Fake(records),
            filter,
            &mut Reporter::off(),
            limit,
        )
    }

    fn done(result: Result<UsnScan>) -> (WalkStats, MftDiag) {
        match result.unwrap() {
            UsnScan::Done(done) => *done,
            UsnScan::TooManyDirs => panic!("expected a finished scan"),
        }
    }

    fn value<T: FromSql>(conn: &Connection, sql: &str, args: impl Params) -> T {
        conn.query_row(sql, args, |row| row.get(0)).unwrap()
    }

    #[test]
    fn two_phase_scan_writes_dirs_files_and_counts() {
        let globs = ["node_modules", "*.tmp"].map(str::to_owned);
        let (conn, id) = setup();
        let (stats, diag) = done(scan(&conn, id, RECORDS, &globs, DIR_LIMIT));

        let dirs: Vec<(String, bool)> = collect_rows(
            &conn,
            "SELECT path, parent_id IS NOT NULL FROM arkos_dirs
                    WHERE snapshot_id = ?1 ORDER BY depth, path",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
        let expected = [(r"C:\", false), (r"C:\a", true), (r"C:\a\b", true)];
        assert_eq!(
            dirs,
            expected.map(|(path, has_parent)| (path.to_owned(), has_parent))
        );

        let files: Vec<(String, i64, Option<String>)> = collect_rows(
            &conn,
            "SELECT d.path || '|' || f.name, f.size, f.ext FROM arkos_files f
                    JOIN arkos_dirs d ON d.id = f.dir_id ORDER BY 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
        let expected = [
            (r"C:\a\b|g.tar.GZ", 200, Some("tar.gz")),
            (r"C:\a|f1.txt", 100, Some("txt")),
            (r"C:\|link", 0, None),
        ];
        assert_eq!(
            files,
            expected.map(|(path, size, ext)| (path.to_owned(), size, ext.map(str::to_owned)))
        );
        let totals: (i64, i64) = conn
            .query_row(
                r"SELECT bytes, files FROM arkos_dirs WHERE path = 'C:\a'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(totals, (100, 1));

        assert_eq!((stats.dirs, stats.files, stats.bytes), (3, 3, 300));
        assert_eq!((stats.denied, stats.skipped), (4, 3));
        assert_eq!(stats.non_unicode, ["C:\\a\\b\u{fffd}d"]);
        assert_eq!((diag.records_phase1, diag.records_phase2), (15, 15));
        assert_eq!((diag.usn_min, diag.usn_max), (Some(10), Some(30)));
        assert_eq!((diag.orphan_dirs, diag.late_files), (1, 2));
        assert_eq!(diag.orphan_parents, [99]);
        let line = diag.to_string();
        for field in ["orphan_parent_frns=[0x63]", "usn_seen=10..30"] {
            assert!(line.contains(field), "{line}");
        }
    }

    #[test]
    fn ntfs_metafiles_below_extend_are_skipped_without_counts() {
        const EXTEND: u64 = 0x000b_0000_0000_000b;
        let records = [
            (10, ROOT, DIR, Ok("a"), None),
            (40, EXTEND, DIR, Ok("$RmMetadata"), None),
            (43, 40, DIR, Ok("$Txf"), None),
            (20, 10, FILE, Ok("ok.txt"), Some(5)),
            (41, EXTEND, FILE, Ok("$Quota"), Some(1)),
            (42, 40, FILE, Ok("$Repair"), Some(1)),
            (44, 43, FILE, Ok("$TxfLog"), Some(1)),
            (23, 50, FILE, Ok("late.txt"), None),
            (24, 10, FILE, Ok("cannot-stat"), None),
        ];
        let (conn, id) = setup();
        let (stats, diag) = done(scan(&conn, id, &records, &[], DIR_LIMIT));
        assert_eq!((stats.dirs, stats.files, stats.bytes), (2, 1, 5));
        assert_eq!((stats.denied, stats.skipped), (2, 0));
        assert_eq!((diag.orphan_dirs, diag.late_files), (0, 1));
        assert!(diag.orphan_parents.is_empty());
    }

    #[test]
    fn a_cloud_placeholder_keeps_its_logical_size_and_is_counted() {
        const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
        let records = [
            (10, ROOT, DIR, Ok("docs"), None),
            (
                20,
                10,
                FILE | REPARSE | RECALL_ON_DATA_ACCESS,
                Ok("online.docx"),
                Some(4096),
            ),
            (21, 10, FILE | REPARSE, Ok("link.lnk"), Some(77)),
        ];
        let (conn, id) = setup();
        let (stats, _) = done(scan(&conn, id, &records, &[], DIR_LIMIT));
        assert_eq!((stats.files, stats.bytes, stats.placeholders), (2, 4096, 1));
        let sql = "SELECT ext FROM arkos_files WHERE name = 'online.docx'";
        assert_eq!(
            value::<Option<String>>(&conn, sql, []).as_deref(),
            Some("docx")
        );
    }

    #[test]
    fn too_many_directories_writes_nothing_and_asks_for_the_walk() {
        let (conn, id) = setup();
        assert!(matches!(
            scan(&conn, id, RECORDS, &[], 3).unwrap(),
            UsnScan::TooManyDirs
        ));
        let sql = "SELECT count(*) FROM arkos_dirs WHERE snapshot_id = ?1";
        assert_eq!(value::<i64>(&conn, sql, [id]), 0);
    }

    #[test]
    fn a_failed_insert_rolls_back_the_transaction() {
        let (conn, id) = setup();
        let trigger = "CREATE TRIGGER boom BEFORE INSERT ON arkos_files
                       BEGIN SELECT RAISE(ABORT, 'disk full'); END;";
        conn.execute_batch(trigger).unwrap();
        assert!(scan(&conn, id, RECORDS, &[], DIR_LIMIT).is_err());
        conn.execute_batch("BEGIN; COMMIT;").unwrap();
        assert_eq!(
            value::<i64>(&conn, "SELECT count(*) FROM arkos_dirs", []),
            0
        );
    }
}
