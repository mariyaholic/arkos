//! Snapshot-to-snapshot comparison across directories and files (§4.6).

use crate::db::map_db_err;
use crate::exit::{Error, Result};
use crate::fmt::join_display;
use rusqlite::{params, Connection, Row, Rows};
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

/// Change classification for a directory or file between two snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Removed,
    Grown,
    Shrunk,
}

/// Directory delta entry returned by `arkos diff`.
#[derive(Debug, Serialize)]
pub struct DirDiff {
    pub path: String,
    pub kind: ChangeKind,
    pub before_bytes: i64,
    pub after_bytes: i64,
    pub delta_bytes: i64,
    pub delta_files: i64,
}

/// File delta entry returned by `arkos diff`.
#[derive(Debug, Serialize)]
pub struct FileDiff {
    pub path: String,
    pub kind: ChangeKind,
    pub before_size: i64,
    pub after_size: i64,
    pub delta_bytes: i64,
}

/// Full diff report across two snapshots.
#[derive(Debug, Serialize)]
pub struct DiffReport {
    pub snapshot_a: i64,
    pub snapshot_b: i64,
    pub volume: String,
    pub dirs: Vec<DirDiff>,
    pub files: Vec<FileDiff>,
}

/// Validate that both snapshots exist, belong to the same volume, and reached `complete` state.
pub fn validate_diff_pair(conn: &Connection, snap_a: i64, snap_b: i64) -> Result<String> {
    let fetch = |id: i64| -> Result<(String, String, String)> {
        conn.query_row(
            "SELECT volume, state, root FROM arkos_snapshots WHERE id = ?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => {
                Error::Input(format!("snapshot {id} does not exist"))
            }
            other => map_db_err(other),
        })
    };

    let (vol_a, state_a, root_a) = fetch(snap_a)?;
    let (vol_b, state_b, root_b) = fetch(snap_b)?;
    if state_a != "complete" {
        return Err(Error::Input(format!(
            "snapshot {snap_a} is '{state_a}' and cannot be diffed"
        )));
    }
    if state_b != "complete" {
        return Err(Error::Input(format!(
            "snapshot {snap_b} is '{state_b}' and cannot be diffed"
        )));
    }
    if vol_a != vol_b {
        return Err(Error::Input(format!(
            "snapshots {snap_a} ({vol_a}) and {snap_b} ({vol_b}) belong to different volumes"
        )));
    }
    if root_a != root_b {
        return Err(Error::Refused(format!(
            "snapshots {snap_a} (root {root_a}) and {snap_b} (root {root_b}) have different roots"
        )));
    }
    Ok(vol_a)
}

/// One entry of the shared ranking: a directory or a file change.
enum Change {
    Dir(DirDiff),
    File(FileDiff),
}

impl Change {
    fn delta(&self) -> i64 {
        match self {
            Change::Dir(d) => d.delta_bytes,
            Change::File(f) => f.delta_bytes,
        }
    }

    fn path(&self) -> &str {
        match self {
            Change::Dir(d) => &d.path,
            Change::File(f) => &f.path,
        }
    }
}

impl Ord for Change {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .delta()
            .unsigned_abs()
            .cmp(&self.delta().unsigned_abs())
            .then_with(|| self.path().cmp(other.path()))
            // A file can replace a directory at the same path between snapshots.
            .then_with(|| matches!(self, Change::File(_)).cmp(&matches!(other, Change::File(_))))
    }
}

impl PartialOrd for Change {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Change {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Change {}

/// Compute the top `top` changes between `snap_a` and `snap_b`.
///
/// Directories and files share one ranking by absolute delta (ties by path). `min_size` filters
/// before the cut, and `dirs` and `files` in the report hold the entries that survived it.
pub fn diff_snapshots(
    conn: &Connection,
    snap_a: i64,
    snap_b: i64,
    min_size: i64,
    top: usize,
) -> Result<DiffReport> {
    crate::db::read_tx(conn, || {
        diff_snapshots_inner(conn, snap_a, snap_b, min_size, top)
    })
}

fn diff_snapshots_inner(
    conn: &Connection,
    snap_a: i64,
    snap_b: i64,
    min_size: i64,
    top: usize,
) -> Result<DiffReport> {
    let volume = validate_diff_pair(conn, snap_a, snap_b)?;
    let mut report = DiffReport {
        snapshot_a: snap_a,
        snapshot_b: snap_b,
        volume,
        dirs: Vec::new(),
        files: Vec::new(),
    };
    if top == 0 {
        return Ok(report);
    }

    let mut changes = BinaryHeap::new();
    let mut record = |change| {
        if changes.len() < top {
            changes.push(change);
        } else {
            let mut worst = changes.peek_mut().expect("the heap is full");
            if change < *worst {
                *worst = change;
            }
        }
    };
    let before = dir_rows(conn, snap_a)?;
    let mut after: HashMap<_, _> = dir_rows(conn, snap_b)?.into_iter().collect();
    let mut files_a = conn.prepare(FILES_BY_DIR_SQL).map_err(map_db_err)?;
    let mut files_b = conn.prepare(FILES_BY_DIR_SQL).map_err(map_db_err)?;

    for (path, a) in before {
        let b = after.remove(&path);
        record_dir_change(&mut record, &path, Some(a), b, min_size);
        diff_dir_files(
            &mut record,
            &path,
            files_a.query(params![snap_a, a.id]).map_err(map_db_err)?,
            files_b
                .query(params![snap_b, b.map(|d| d.id)])
                .map_err(map_db_err)?,
            min_size,
        )?;
    }
    for (path, b) in after {
        record_dir_change(&mut record, &path, None, Some(b), min_size);
        diff_dir_files(
            &mut record,
            &path,
            files_a
                .query(params![snap_a, None::<i64>])
                .map_err(map_db_err)?,
            files_b.query(params![snap_b, b.id]).map_err(map_db_err)?,
            min_size,
        )?;
    }

    for change in changes.into_sorted_vec() {
        match change {
            Change::Dir(d) => report.dirs.push(d),
            Change::File(f) => report.files.push(f),
        }
    }

    Ok(report)
}

#[derive(Clone, Copy)]
struct DirTotals {
    id: i64,
    bytes: i64,
    files: i64,
}

fn dir_rows(conn: &Connection, snapshot: i64) -> Result<Vec<(String, DirTotals)>> {
    let mut stmt = conn
        .prepare("SELECT id, path, bytes, files FROM arkos_dirs WHERE snapshot_id = ?1")
        .map_err(map_db_err)?;
    let rows = stmt
        .query_map([snapshot], |r| {
            Ok((
                r.get(1)?,
                DirTotals {
                    id: r.get(0)?,
                    bytes: r.get(2)?,
                    files: r.get(3)?,
                },
            ))
        })
        .map_err(map_db_err)?;
    rows.collect::<rusqlite::Result<_>>().map_err(map_db_err)
}

fn size_change(before: i64, after: i64) -> Option<(ChangeKind, i64, i64)> {
    match (before, after) {
        (-1, new) => Some((ChangeKind::Added, 0, new)),
        (old, -1) => Some((ChangeKind::Removed, old, 0)),
        (old, new) if new > old => Some((ChangeKind::Grown, old, new)),
        (old, new) if new < old => Some((ChangeKind::Shrunk, old, new)),
        _ => None,
    }
}

fn record_dir_change(
    record: &mut impl FnMut(Change),
    path: &str,
    a: Option<DirTotals>,
    b: Option<DirTotals>,
    min_size: i64,
) {
    let Some((kind, before_bytes, after_bytes)) =
        size_change(a.map_or(-1, |d| d.bytes), b.map_or(-1, |d| d.bytes))
    else {
        return;
    };
    let delta_bytes = after_bytes - before_bytes;
    if delta_bytes.abs() >= min_size {
        let a_files = a.map_or(0, |d| d.files);
        let b_files = b.map_or(0, |d| d.files);
        let delta_files = match kind {
            ChangeKind::Added => b_files,
            ChangeKind::Removed => -a_files,
            _ => b_files - a_files,
        };
        record(Change::Dir(DirDiff {
            path: path.to_owned(),
            kind,
            before_bytes,
            after_bytes,
            delta_bytes,
            delta_files,
        }));
    }
}

const FILES_BY_DIR_SQL: &str =
    "SELECT name, size FROM arkos_files WHERE snapshot_id = ?1 AND dir_id = ?2 ORDER BY name";

fn file_row<'a>(row: &'a Row<'_>) -> Result<(&'a str, i64)> {
    let name = row.get_ref(0).map_err(map_db_err)?;
    let name = name.as_str().map_err(|error| {
        map_db_err(rusqlite::Error::FromSqlConversionFailure(
            0,
            name.data_type(),
            Box::new(error),
        ))
    })?;
    Ok((name, row.get(1).map_err(map_db_err)?))
}

fn diff_dir_files(
    record: &mut impl FnMut(Change),
    path: &str,
    mut a: Rows<'_>,
    mut b: Rows<'_>,
    min_size: i64,
) -> Result<()> {
    // Both cursors walk primary-key ranges. Names are borrowed from SQLite until each cursor moves.
    let mut a_row = a.next().map_err(map_db_err)?;
    let mut b_row = b.next().map_err(map_db_err)?;
    loop {
        let before = a_row.map(file_row).transpose()?;
        let after = b_row.map(file_row).transpose()?;
        let (name, a_size, b_size, order) = match (before, after) {
            (Some((a_name, a_size)), Some((b_name, b_size))) => match a_name.cmp(b_name) {
                Ordering::Less => (a_name, a_size, -1, Ordering::Less),
                Ordering::Equal => (a_name, a_size, b_size, Ordering::Equal),
                Ordering::Greater => (b_name, -1, b_size, Ordering::Greater),
            },
            (Some((name, size)), None) => (name, size, -1, Ordering::Less),
            (None, Some((name, size))) => (name, -1, size, Ordering::Greater),
            (None, None) => return Ok(()),
        };
        if let Some((kind, before_size, after_size)) = size_change(a_size, b_size) {
            let delta_bytes = after_size - before_size;
            if delta_bytes.abs() >= min_size {
                record(Change::File(FileDiff {
                    path: join_display(path, name),
                    kind,
                    before_size,
                    after_size,
                    delta_bytes,
                }));
            }
        }
        if order != Ordering::Greater {
            a_row = a.next().map_err(map_db_err)?;
        }
        if order != Ordering::Less {
            b_row = b.next().map_err(map_db_err)?;
        }
    }
}
