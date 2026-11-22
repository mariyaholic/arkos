//! Name and path search for completed snapshots.

use crate::db::{map_db_err, read_tx};
use crate::exit::{Error, Result};
use crate::fmt::join_display;
use crate::scan::paths::matches_any_exclude;
use crate::top::{normalize_extension_filter, require_complete_snapshot};
use rusqlite::{params, Connection};
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

#[derive(Debug, Clone)]
pub struct SearchOptions {
    pub pattern: String,
    pub dirs: bool,
    /// Filter file rows by extension. An empty string or `(none)` selects extensionless files.
    pub ext: Option<String>,
    pub min_size: i64,
    pub max_size: Option<i64>,
    pub limit: usize,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct SearchHit {
    pub path: String,
    pub bytes: i64,
    pub files: Option<i64>,
    pub mtime: Option<i64>,
    pub ext: Option<String>,
}

/// Find matching files or directories, ordered by decreasing size and then by path.
pub fn search_snapshot(
    conn: &Connection,
    snapshot_id: i64,
    opts: &SearchOptions,
) -> Result<Vec<SearchHit>> {
    if opts.dirs && opts.ext.is_some() {
        return Err(Error::Cli("--ext cannot be combined with --dirs".into()));
    }
    let max_size = opts.max_size.unwrap_or(i64::MAX);
    if opts.min_size < 0 {
        return Err(Error::Cli("minimum size must be nonnegative".into()));
    }
    if max_size < opts.min_size {
        return Err(Error::Cli(
            "maximum size must be at least minimum size".into(),
        ));
    }
    read_tx(conn, || {
        require_complete_snapshot(conn, snapshot_id)?;
        if opts.limit == 0 {
            return Ok(Vec::new());
        }
        search_rows(conn, snapshot_id, opts, max_size)
    })
}

fn search_rows(
    conn: &Connection,
    snapshot_id: i64,
    opts: &SearchOptions,
    max_size: i64,
) -> Result<Vec<SearchHit>> {
    let extension = opts.ext.as_deref().and_then(normalize_extension_filter);
    let sql = if opts.dirs {
        "SELECT path, name, bytes, files, mtime, NULL
         FROM arkos_dirs WHERE snapshot_id = ?1 AND bytes BETWEEN ?2 AND ?3
         ORDER BY bytes DESC"
            .to_owned()
    } else {
        let extension_clause = if opts.ext.is_some() {
            "AND f.ext IS ?4"
        } else {
            ""
        };
        format!(
            "SELECT d.path, f.name, f.size, NULL, f.mtime, f.ext
             FROM arkos_files f JOIN arkos_dirs d ON d.id = f.dir_id
             WHERE f.snapshot_id = ?1 AND f.size BETWEEN ?2 AND ?3 {extension_clause}
             ORDER BY f.size DESC"
        )
    };
    let mut stmt = conn.prepare(&sql).map_err(map_db_err)?;
    let mut rows = if !opts.dirs && opts.ext.is_some() {
        stmt.query(params![snapshot_id, opts.min_size, max_size, extension])
    } else {
        stmt.query(params![snapshot_id, opts.min_size, max_size])
    }
    .map_err(map_db_err)?;

    let pattern = opts.pattern.to_lowercase();
    let glob = pattern.contains(['*', '?']);
    let matches = |text: &str| {
        let text = text.to_lowercase();
        if glob {
            matches_any_exclude(&text, &text, std::slice::from_ref(&pattern))
        } else {
            text.contains(&pattern)
        }
    };

    // The heap retains the best paths among rows tied at the size limit.
    type RankedHit = (
        Reverse<i64>,
        String,
        Option<i64>,
        Option<i64>,
        Option<String>,
    );
    let mut best = BinaryHeap::<RankedHit>::new();
    while let Some(row) = rows.next().map_err(map_db_err)? {
        let bytes: i64 = row.get(2).map_err(map_db_err)?;
        if best.len() == opts.limit
            && best
                .peek()
                .is_some_and(|(Reverse(cutoff), ..)| bytes < *cutoff)
        {
            break;
        }

        let dir_path: String = row.get(0).map_err(map_db_err)?;
        let name: String = row.get(1).map_err(map_db_err)?;
        let path = if opts.dirs {
            dir_path
        } else {
            join_display(&dir_path, &name)
        };
        if matches(&name) || matches(&path) {
            let files: Option<i64> = row.get(3).map_err(map_db_err)?;
            let mtime: Option<i64> = row.get(4).map_err(map_db_err)?;
            let ext: Option<String> = row.get(5).map_err(map_db_err)?;
            best.push((Reverse(bytes), path, files, mtime, ext));
            if best.len() > opts.limit {
                best.pop();
            }
        }
    }

    Ok(best
        .into_sorted_vec()
        .into_iter()
        .map(|(Reverse(bytes), path, files, mtime, ext)| SearchHit {
            path,
            bytes,
            files,
            mtime,
            ext,
        })
        .collect())
}
