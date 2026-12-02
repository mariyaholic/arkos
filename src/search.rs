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
        let sql = if opts.dirs {
            "SELECT path, name, bytes, files, mtime, NULL FROM arkos_dirs
             WHERE snapshot_id = ?1 AND bytes BETWEEN ?2 AND ?3 ORDER BY bytes DESC"
        } else {
            "SELECT d.path, f.name, f.size, NULL, f.mtime, f.ext FROM arkos_files f
             JOIN arkos_dirs d ON d.id = f.dir_id WHERE f.snapshot_id = ?1
             AND f.size BETWEEN ?2 AND ?3 AND (NOT ?4 OR f.ext IS ?5) ORDER BY f.size DESC"
        };
        let has_ext = opts.ext.is_some();
        let ext = opts.ext.as_deref().and_then(normalize_extension_filter);
        let args = params![snapshot_id, opts.min_size, max_size, has_ext, ext];
        let mut stmt = conn.prepare(sql).map_err(map_db_err)?;
        let mut rows = stmt
            .query(if opts.dirs { &args[..3] } else { args })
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
        let mut best = BinaryHeap::<(Reverse<i64>, _, _, _, _)>::new();
        while let Some(row) = rows.next().map_err(map_db_err)? {
            let bytes: i64 = row.get(2).map_err(map_db_err)?;
            if best.len() == opts.limit && bytes < best.peek().unwrap().0 .0 {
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
                best.push((
                    Reverse(bytes),
                    path,
                    row.get(3).map_err(map_db_err)?,
                    row.get(4).map_err(map_db_err)?,
                    row.get(5).map_err(map_db_err)?,
                ));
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
    })
}
