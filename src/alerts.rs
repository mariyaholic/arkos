//! Folder growth alerts for two completed snapshots of the same volume and root.
//! A child alert suppresses its parent when it explains at least half of the parent's growth.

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
    let newest: Option<i64> = conn
        .query_row(
            "SELECT id FROM arkos_snapshots
             WHERE state = 'complete' AND (?1 IS NULL OR volume = ?1) AND (?2 IS NULL OR root = ?2)
             ORDER BY started_at DESC, id DESC LIMIT 1",
            params![volume, root],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_db_err)?;
    let Some(b) = newest else {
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
        let mut candidates = HashMap::new();
        for (path, dir) in dirs(conn, b)? {
            let old = before.get(&path);
            let before_bytes = old.map_or(0, |o| o.bytes);
            let delta = dir.bytes - before_bytes;
            if passes(old.map(|o| o.bytes), delta, &opts) {
                candidates.insert(
                    dir.id,
                    (
                        dir.parent_id,
                        GrowthAlert {
                            path,
                            before_bytes,
                            after_bytes: dir.bytes,
                            delta_bytes: delta,
                            delta_files: dir.files - old.map_or(0, |o| o.files),
                            percent: (before_bytes > 0)
                                .then(|| delta as f64 * 100.0 / before_bytes as f64),
                        },
                    ),
                );
            }
        }

        let explained: Vec<_> = candidates
            .values()
            .filter_map(|(parent, child)| {
                let parent = (*parent)?;
                let (_, alert) = candidates.get(&parent)?;
                (i128::from(child.delta_bytes) * 2 >= i128::from(alert.delta_bytes))
                    .then_some(parent)
            })
            .collect();
        for id in explained {
            candidates.remove(&id);
        }
        let mut alerts: Vec<_> = candidates.into_values().map(|(_, alert)| alert).collect();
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
        for (before, delta, expected) in [
            (Some(100), 100, true),
            (Some(1_000), 100, false),
            (Some(10), 99, false),
            (None, 100, true),
            (Some(0), 100, true),
            (Some(100), 0, false),
            (Some(100), -500, false),
        ] {
            assert_eq!(passes(before, delta, &o), expected, "{before:?}, {delta}");
        }
    }

    #[test]
    fn percent_zero_means_size_only() {
        assert!(passes(Some(i64::MAX / 2), 100, &opts(100, 0)));
    }
}
