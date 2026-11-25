//! Growth alerts: directories that grew past a size and a percent threshold between two completed
//! snapshots of the same volume and root.
//!
//! Folder sizes in `arkos_dirs` are cumulative, so growth in one folder also shows in every
//! ancestor. An alert names the deepest folder that explains the growth: a folder that passes the
//! thresholds is left out when one of its children also passes them and holds at least half of its
//! growth. A folder whose growth is spread over many children stays.

use crate::db::{map_db_err, read_tx};
use crate::diff::validate_diff_pair;
use crate::exit::{Error, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::collections::HashMap;

/// Thresholds for one alert run. A folder alerts when it grew by at least `min_bytes` and by at
/// least `min_percent` of its earlier size. A folder that did not exist before passes the percent
/// test.
#[derive(Debug, Clone, Copy)]
pub struct AlertOptions {
    pub min_bytes: i64,
    pub min_percent: u32,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GrowthAlert {
    pub path: String,
    pub before_bytes: i64,
    pub after_bytes: i64,
    pub delta_bytes: i64,
    pub delta_files: i64,
    /// Growth as a percent of the earlier size; `None` for a folder that is new in the later
    /// snapshot.
    pub percent: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AlertReport {
    pub snapshot_a: i64,
    pub snapshot_b: i64,
    pub volume: String,
    pub root: String,
    pub min_bytes: i64,
    pub min_percent: u32,
    pub alerts: Vec<GrowthAlert>,
    /// Alerts left out by `limit`.
    pub more: usize,
}

/// The two newest completed snapshots of one volume and root, older first. With `volume` and
/// `root` unset, the pair is taken from the volume and root of the newest completed snapshot.
pub fn latest_pair(
    conn: &Connection,
    volume: Option<&str>,
    root: Option<&str>,
) -> Result<Option<(i64, i64)>> {
    let newest: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT id, volume, root FROM arkos_snapshots
             WHERE state = 'complete' AND (?1 IS NULL OR volume = ?1) AND (?2 IS NULL OR root = ?2)
             ORDER BY started_at DESC, id DESC LIMIT 1",
            params![volume, root],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(map_db_err)?;
    let Some((b, _volume, _root)) = newest else {
        return Ok(None);
    };
    Ok(previous_of(conn, b)?.map(|a| (a, b)))
}

/// The completed snapshot of the same volume and root that came right before `snapshot`.
pub fn previous_of(conn: &Connection, snapshot: i64) -> Result<Option<i64>> {
    conn.query_row(
        "SELECT p.id FROM arkos_snapshots p, arkos_snapshots s
         WHERE s.id = ?1 AND p.state = 'complete' AND p.volume = s.volume AND p.root = s.root
           AND p.id <> s.id AND (p.started_at, p.id) < (s.started_at, s.id)
         ORDER BY p.started_at DESC, p.id DESC LIMIT 1",
        [snapshot],
        |r| r.get(0),
    )
    .optional()
    .map_err(map_db_err)
}

struct Dir {
    id: i64,
    parent_id: Option<i64>,
    bytes: i64,
    files: i64,
}

fn dirs(conn: &Connection, snapshot: i64) -> Result<HashMap<String, Dir>> {
    let mut stmt = conn
        .prepare("SELECT id, parent_id, path, bytes, files FROM arkos_dirs WHERE snapshot_id = ?1")
        .map_err(map_db_err)?;
    let rows = stmt
        .query_map([snapshot], |r| {
            Ok((
                r.get::<_, String>(2)?,
                Dir {
                    id: r.get(0)?,
                    parent_id: r.get(1)?,
                    bytes: r.get(3)?,
                    files: r.get(4)?,
                },
            ))
        })
        .map_err(map_db_err)?;
    rows.collect::<rusqlite::Result<_>>().map_err(map_db_err)
}

fn passes(before: Option<i64>, delta: i64, opts: &AlertOptions) -> bool {
    if delta <= 0 || delta < opts.min_bytes {
        return false;
    }
    match before {
        None | Some(0) => true,
        Some(before) => (delta as i128) * 100 >= (before as i128) * i128::from(opts.min_percent),
    }
}

/// Growth alerts from snapshot `a` (earlier) to `b` (later).
pub fn growth_alerts(conn: &Connection, a: i64, b: i64, opts: AlertOptions) -> Result<AlertReport> {
    if opts.min_bytes < 1 {
        return Err(Error::Cli(
            "the minimum growth must be at least 1 byte".into(),
        ));
    }
    read_tx(conn, || {
        let volume = validate_diff_pair(conn, a, b)?;
        let root: String = conn
            .query_row("SELECT root FROM arkos_snapshots WHERE id = ?1", [b], |r| {
                r.get(0)
            })
            .map_err(map_db_err)?;
        let before = dirs(conn, a)?;
        let after = dirs(conn, b)?;

        // Candidates in the later snapshot, keyed by their row id there.
        let mut candidates: HashMap<i64, GrowthAlert> = HashMap::new();
        let mut parent_of: HashMap<i64, Option<i64>> = HashMap::with_capacity(after.len());
        for (path, d) in &after {
            parent_of.insert(d.id, d.parent_id);
            let old = before.get(path);
            let delta = d.bytes - old.map_or(0, |o| o.bytes);
            if passes(old.map(|o| o.bytes), delta, &opts) {
                candidates.insert(
                    d.id,
                    GrowthAlert {
                        path: path.clone(),
                        before_bytes: old.map_or(0, |o| o.bytes),
                        after_bytes: d.bytes,
                        delta_bytes: delta,
                        delta_files: d.files - old.map_or(0, |o| o.files),
                        percent: old
                            .filter(|o| o.bytes > 0)
                            .map(|o| delta as f64 * 100.0 / o.bytes as f64),
                    },
                );
            }
        }

        // Leave out a candidate when a child candidate holds at least half of its growth.
        let mut explained: Vec<i64> = Vec::new();
        for (id, alert) in &candidates {
            if let Some(Some(parent)) = parent_of.get(id) {
                if let Some(p) = candidates.get(parent) {
                    if alert.delta_bytes * 2 >= p.delta_bytes {
                        explained.push(*parent);
                    }
                }
            }
        }
        for id in explained {
            candidates.remove(&id);
        }

        let mut alerts: Vec<GrowthAlert> = candidates.into_values().collect();
        alerts.sort_by(|x, y| {
            y.delta_bytes
                .cmp(&x.delta_bytes)
                .then_with(|| x.path.cmp(&y.path))
        });
        let more = alerts.len().saturating_sub(opts.limit);
        alerts.truncate(opts.limit);
        Ok(AlertReport {
            snapshot_a: a,
            snapshot_b: b,
            volume,
            root,
            min_bytes: opts.min_bytes,
            min_percent: opts.min_percent,
            alerts,
            more,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(min_bytes: i64, min_percent: u32) -> AlertOptions {
        AlertOptions {
            min_bytes,
            min_percent,
            limit: 20,
        }
    }

    #[test]
    fn thresholds_need_both_size_and_percent() {
        let o = opts(100, 50);
        assert!(passes(Some(100), 100, &o));
        assert!(!passes(Some(1_000), 100, &o), "10% is under 50%");
        assert!(!passes(Some(10), 99, &o), "under the byte floor");
        assert!(
            passes(None, 100, &o),
            "a new folder passes the percent test"
        );
        assert!(passes(Some(0), 100, &o));
        assert!(!passes(Some(100), 0, &o));
        assert!(!passes(Some(100), -500, &o), "shrinking never alerts");
    }

    #[test]
    fn percent_zero_means_size_only() {
        assert!(passes(Some(i64::MAX / 2), 100, &opts(100, 0)));
    }
}
