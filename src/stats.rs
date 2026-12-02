//! Extension and file age statistics for completed snapshots.

use crate::db::{map_db_err, read_tx};
use crate::exit::Result;
use crate::top::require_complete_snapshot;
use rusqlite::{params, Connection};
use serde::Serialize;

#[derive(Debug, PartialEq, Serialize)]
pub struct ExtStat {
    pub ext: String,
    pub files: i64,
    pub bytes: i64,
    pub share_pct: f64,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct AgeBucket {
    pub label: String,
    pub files: i64,
    pub bytes: i64,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct SnapshotStats {
    pub snapshot_id: i64,
    pub volume: String,
    pub root: String,
    pub total_files: i64,
    pub total_dirs: i64,
    pub total_bytes: i64,
    pub extensions: Vec<ExtStat>,
    pub age_buckets: Vec<AgeBucket>,
}

/// Summarize a completed snapshot and include the extensionless group when it has files.
pub fn query_stats(conn: &Connection, snapshot_id: i64, top_ext: usize) -> Result<SnapshotStats> {
    read_tx(conn, || {
        require_complete_snapshot(conn, snapshot_id)?;
        let (volume, root, total_files, total_dirs, total_bytes, reference_time) = conn
            .query_row(
                "SELECT volume, root, files, dirs, bytes, COALESCE(finished_at, started_at)
                 FROM arkos_snapshots WHERE id = ?1",
                [snapshot_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .map_err(map_db_err)?;

        Ok(SnapshotStats {
            snapshot_id,
            volume,
            root,
            total_files,
            total_dirs,
            total_bytes,
            extensions: extension_totals(conn, snapshot_id, top_ext, total_bytes)?,
            age_buckets: age_totals(conn, snapshot_id, reference_time)?,
        })
    })
}

fn extension_totals(
    conn: &Connection,
    snapshot_id: i64,
    top_ext: usize,
    total_bytes: i64,
) -> Result<Vec<ExtStat>> {
    let top_ext = i64::try_from(top_ext).unwrap_or(i64::MAX);
    let mut stmt = conn
        .prepare(
            "WITH totals AS (
                 SELECT ext, COUNT(*) AS files, SUM(size) AS bytes
                 FROM arkos_files WHERE snapshot_id = ?1 GROUP BY ext
             ), ranked AS (
                 SELECT ext, files, bytes FROM totals WHERE ext IS NOT NULL
                 ORDER BY bytes DESC, ext ASC LIMIT ?2
             )
             SELECT ext, files, bytes FROM ranked
             UNION ALL
             SELECT '(none)', files, bytes FROM totals WHERE ext IS NULL
             ORDER BY bytes DESC, ext ASC",
        )
        .map_err(map_db_err)?;
    let rows = stmt
        .query_map(params![snapshot_id, top_ext], |r| {
            let bytes: i64 = r.get(2)?;
            let share_pct = if total_bytes == 0 {
                0.0
            } else {
                bytes as f64 / total_bytes as f64 * 100.0
            };
            Ok(ExtStat {
                ext: r.get(0)?,
                files: r.get(1)?,
                bytes,
                share_pct,
            })
        })
        .map_err(map_db_err)?;
    rows.collect::<rusqlite::Result<_>>().map_err(map_db_err)
}

fn age_totals(conn: &Connection, snapshot_id: i64, reference_time: i64) -> Result<Vec<AgeBucket>> {
    let mut buckets: Vec<_> = ["<7d", "7-30d", "30-90d", "90-365d", ">1y", "future"]
        .into_iter()
        .map(|label| AgeBucket {
            label: label.to_owned(),
            files: 0,
            bytes: 0,
        })
        .collect();
    let mut stmt = conn
        .prepare(
            "SELECT CASE
                 WHEN mtime > ?2 THEN 5
                 WHEN ?2 - mtime < 7 * 86400 THEN 0
                 WHEN ?2 - mtime < 30 * 86400 THEN 1
                 WHEN ?2 - mtime < 90 * 86400 THEN 2
                 WHEN ?2 - mtime <= 365 * 86400 THEN 3
                 ELSE 4
             END AS bucket, COUNT(*), SUM(size)
             FROM arkos_files WHERE snapshot_id = ?1 GROUP BY bucket",
        )
        .map_err(map_db_err)?;
    let mut rows = stmt
        .query(params![snapshot_id, reference_time])
        .map_err(map_db_err)?;
    while let Some(row) = rows.next().map_err(map_db_err)? {
        let bucket = &mut buckets[row.get::<_, usize>(0).map_err(map_db_err)?];
        bucket.files = row.get(1).map_err(map_db_err)?;
        bucket.bytes = row.get(2).map_err(map_db_err)?;
    }
    if buckets[5].files == 0 {
        buckets.pop();
    }
    Ok(buckets)
}
