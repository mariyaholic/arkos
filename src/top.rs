//! Top files and directories query against a completed snapshot.

use crate::db::{map_db_err, read_tx};
use crate::exit::{Error, Result};
use crate::fmt::join_display;
use clap::ValueEnum;
use rusqlite::{params, Connection};
use serde::Serialize;

/// Sort dimension for `arkos top`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TopBy {
    Size,
    Mtime,
    Count,
}

/// Top entry row for JSON/table output.
#[derive(Debug, Serialize)]
pub struct TopItem {
    pub path: String,
    pub bytes: i64,
    pub files: Option<i64>,
    pub mtime: Option<i64>,
    pub ext: Option<String>,
}

/// Return top directories or top files inside `snapshot_id`.
pub fn query_top(
    conn: &Connection,
    snapshot_id: i64,
    dirs: bool,
    by: TopBy,
    limit: usize,
) -> Result<Vec<TopItem>> {
    read_tx(conn, || {
        query_top_inner(conn, snapshot_id, dirs, by, None, limit as i64)
    })
}

/// Return top entries, optionally limited to one file extension.
pub fn query_top_filtered(
    conn: &Connection,
    snapshot_id: i64,
    dirs: bool,
    by: TopBy,
    ext: Option<&str>,
    limit: usize,
) -> Result<Vec<TopItem>> {
    if dirs && ext.is_some() {
        return Err(Error::Cli("--ext cannot be combined with --dirs".into()));
    }
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    read_tx(conn, || {
        query_top_inner(conn, snapshot_id, dirs, by, ext, limit)
    })
}

fn query_top_inner(
    conn: &Connection,
    snapshot_id: i64,
    dirs: bool,
    by: TopBy,
    ext: Option<&str>,
    limit: i64,
) -> Result<Vec<TopItem>> {
    require_complete_snapshot(conn, snapshot_id)?;

    let (sql, extension) = if dirs {
        let order = match by {
            TopBy::Size => "bytes DESC, path ASC",
            TopBy::Count => "files DESC, bytes DESC",
            TopBy::Mtime => "mtime ASC, bytes DESC",
        };
        (
            format!(
                "SELECT path, NULL, bytes, files, mtime, NULL FROM arkos_dirs
             WHERE snapshot_id = ?1 ORDER BY {order} LIMIT ?2"
            ),
            None,
        )
    } else {
        let order = match by {
            TopBy::Size | TopBy::Count => "f.size DESC, d.path ASC, f.name ASC",
            TopBy::Mtime => "f.mtime ASC, f.size DESC",
        };
        let filter = if ext.is_some() { "AND f.ext IS ?3" } else { "" };
        (
            format!(
                "SELECT d.path, f.name, f.size, NULL, f.mtime, f.ext FROM arkos_files f
             JOIN arkos_dirs d ON d.id = f.dir_id WHERE f.snapshot_id = ?1 {filter}
             ORDER BY {order} LIMIT ?2"
            ),
            ext.map(normalize_extension_filter),
        )
    };

    let mut stmt = conn.prepare(&sql).map_err(map_db_err)?;
    let map = |row: &rusqlite::Row<'_>| {
        let mut path: String = row.get(0)?;
        if let Some(name) = row.get::<_, Option<String>>(1)? {
            path = join_display(&path, &name);
        }
        Ok(TopItem {
            path,
            bytes: row.get(2)?,
            files: row.get(3)?,
            mtime: row.get(4)?,
            ext: row.get(5)?,
        })
    };
    let rows = match extension {
        Some(ext) => stmt.query_map(params![snapshot_id, limit, ext], map),
        None => stmt.query_map(params![snapshot_id, limit], map),
    }
    .map_err(map_db_err)?;
    rows.collect::<rusqlite::Result<_>>().map_err(map_db_err)
}

pub(crate) fn require_complete_snapshot(conn: &Connection, snapshot_id: i64) -> Result<()> {
    let state: String = conn
        .query_row(
            "SELECT state FROM arkos_snapshots WHERE id = ?1",
            [snapshot_id],
            |r| r.get(0),
        )
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => {
                Error::Input(format!("snapshot {snapshot_id} does not exist"))
            }
            other => map_db_err(other),
        })?;
    if state != "complete" {
        return Err(Error::Input(format!(
            "snapshot {snapshot_id} is '{state}', not 'complete'"
        )));
    }
    Ok(())
}

pub(crate) fn normalize_extension_filter(ext: &str) -> Option<String> {
    let ext = ext.trim_start_matches('.').to_ascii_lowercase();
    match ext.as_str() {
        "" | "(none)" => None,
        _ => Some(ext),
    }
}
