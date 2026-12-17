//! Snapshot retention, abandoned-scan sweeper, and bounded incremental vacuum.

use super::{map_db_err, table_exists, with_tx};
use crate::exit::Result;
use crate::lock::VolumeLock;
use rusqlite::{params, Connection, TransactionBehavior};
use serde::Serialize;
use std::path::Path;

const STALE_RUNNING_AGE_SECS: i64 = 24 * 3600;
const INCREMENTAL_VACUUM_THRESHOLD_BYTES: u64 = 32 * 1024 * 1024;

pub(crate) fn running_rows(conn: &Connection) -> Result<Vec<(i64, String, i64)>> {
    let mut stmt = conn
        .prepare("SELECT id, volume, started_at FROM arkos_snapshots WHERE state = 'running' ORDER BY id")
        .map_err(map_db_err)?;
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(map_db_err)?;
    rows.collect::<rusqlite::Result<_>>().map_err(map_db_err)
}

pub(crate) fn scan_is_running(locks: &Path, volume: &str, started: i64, now: i64) -> bool {
    VolumeLock::is_free(locks, volume).map_or_else(
        |_| started >= now.saturating_sub(STALE_RUNNING_AGE_SECS),
        |free| !free,
    )
}

/// Abandon rows with free volume locks. Use the row's age when probing a lock fails.
pub fn sweep_abandoned_with_locks(conn: &Connection, locks_dir: &Path, now: i64) -> Result<usize> {
    let is_dead = |(_, volume, started): &(i64, String, i64)| {
        !scan_is_running(locks_dir, volume, *started, now)
    };
    if !table_exists(conn, "arkos_snapshots")? || !running_rows(conn)?.iter().any(is_dead) {
        return Ok(0);
    }
    // Recheck under a write transaction because SQLite can reuse a deleted snapshot ID.
    with_tx(conn, TransactionBehavior::Immediate, || {
        let mut changed = 0;
        for (id, _, _) in running_rows(conn)?.into_iter().filter(is_dead) {
            if abandon_running_row(conn, id, now)? {
                changed += 1;
            }
        }
        Ok(changed)
    })
}

/// Mark one running row abandoned, and remove the partial directories and files it left.
/// Callers must hold a write transaction or an autocommit connection.
pub(crate) fn abandon_running_row(conn: &Connection, id: i64, now: i64) -> Result<bool> {
    let updated = conn
        .execute(
            "UPDATE arkos_snapshots SET state = 'abandoned', finished_at = ?1 WHERE id = ?2 AND state = 'running'",
            params![now, id],
        )
        .map_err(map_db_err)?;
    if updated == 1 {
        for table in ["arkos_files", "arkos_dirs"] {
            conn.execute(&format!("DELETE FROM {table} WHERE snapshot_id = ?1"), [id])
                .map_err(map_db_err)?;
        }
    }
    Ok(updated == 1)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PruneCandidate {
    pub id: i64,
    pub volume: String,
    pub root: String,
    pub state: String,
    pub started_at: i64,
    pub bytes: i64,
}

const PRUNE_PLAN: &str = "
    WITH ranked AS (
        SELECT id, volume, root, state, started_at, bytes, SUM(state = 'complete') OVER (
            PARTITION BY volume, root ORDER BY started_at DESC, id DESC
        ) AS completed
        FROM arkos_snapshots WHERE state <> 'running' AND (?1 IS NULL OR volume = ?1)
    ), candidates AS (
        SELECT id, volume, root, state, started_at, bytes FROM ranked
        WHERE state <> 'complete' OR completed > ?2
    )";

/// List failed and abandoned snapshots and completed ones beyond `keep` for each volume and root.
pub fn plan_prune(
    conn: &Connection,
    volume_filter: Option<&str>,
    keep: u32,
) -> Result<Vec<PruneCandidate>> {
    let mut stmt = conn
        .prepare(&format!(
            "{PRUNE_PLAN} SELECT * FROM candidates ORDER BY volume, root, started_at DESC, id DESC"
        ))
        .map_err(map_db_err)?;
    let rows = stmt
        .query_map(params![volume_filter, keep], |r| {
            Ok(PruneCandidate {
                id: r.get(0)?,
                volume: r.get(1)?,
                root: r.get(2)?,
                state: r.get(3)?,
                started_at: r.get(4)?,
                bytes: r.get(5)?,
            })
        })
        .map_err(map_db_err)?;
    rows.collect::<rusqlite::Result<_>>().map_err(map_db_err)
}

/// Use one statement so pruning evaluates and deletes candidates against the same ledger state.
pub fn prune_completed(conn: &Connection, volume_filter: Option<&str>, keep: u32) -> Result<usize> {
    let deleted = conn
        .execute(
            &format!(
                "{PRUNE_PLAN} DELETE FROM arkos_snapshots WHERE id IN (SELECT id FROM candidates)"
            ),
            params![volume_filter, keep],
        )
        .map_err(map_db_err)?;
    let pragma = |name| {
        conn.pragma_query_value::<u64, _>(None, name, |r| r.get(0))
            .map_err(map_db_err)
    };
    if deleted > 0
        && pragma("freelist_count")?.saturating_mul(pragma("page_size")?)
            > INCREMENTAL_VACUUM_THRESHOLD_BYTES
    {
        conn.execute_batch("PRAGMA incremental_vacuum(2048);")
            .map_err(map_db_err)?;
    }
    Ok(deleted)
}
