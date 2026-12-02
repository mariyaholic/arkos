//! Standard probe document (§2) and registry `status --probe` check.

use crate::db::{
    map_db_err, read_tx,
    retention::{running_rows, scan_is_running},
};
use crate::exit::{Exit, Result};
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use std::path::Path;

/// Compiled feature matrix exposed in `arkos probe`.
#[derive(Debug, Serialize)]
pub struct CompiledFeatures {
    pub mft: bool,
    pub panel: bool,
    pub ipc: bool,
}

/// Budget ceilings declared by `docs/specs/arkos-m0.md` §2 & §6.
#[derive(Debug, Serialize)]
pub struct Budgets {
    pub mft_1m_ms: u64,
    pub walk_files_per_s: u64,
    pub peak_bytes: u64,
    pub db_bytes_per_1m_snapshot: u64,
    pub diff_1m_ms: u64,
    pub binary_bytes: u64,
}

/// Measured slots (`null` until populated by a real benchmark run).
#[derive(Debug, Serialize)]
pub struct Measured {
    pub mft_1m_ms: Option<u64>,
    pub walk_files_per_s: Option<u64>,
    pub peak_bytes: Option<u64>,
    pub db_bytes_per_1m_snapshot: Option<u64>,
    pub diff_1m_ms: Option<u64>,
    pub binary_bytes: Option<u64>,
    pub fixture: &'static str,
    pub at: Option<String>,
    pub method: &'static str,
}

/// Complete probe payload returned by `arkos probe`.
#[derive(Debug, Serialize)]
pub struct ProbeDoc {
    pub v: u32,
    pub app: &'static str,
    pub version: &'static str,
    pub class: &'static str,
    pub features: Vec<&'static str>,
    pub compiled: CompiledFeatures,
    pub budgets: Budgets,
    pub measured: Measured,
}

/// Build the probe document reflecting compile-time features accurately.
pub fn build_probe_doc() -> ProbeDoc {
    let compiled = CompiledFeatures {
        mft: cfg!(all(windows, feature = "mft")),
        panel: cfg!(feature = "panel"),
        ipc: cfg!(feature = "ipc"),
    };
    let features = [
        ("walk", true),
        ("mft", compiled.mft),
        ("panel", compiled.panel),
        ("ipc", compiled.ipc),
    ]
    .into_iter()
    .filter_map(|(name, enabled)| enabled.then_some(name))
    .collect();
    ProbeDoc {
        v: 1,
        app: "arkos",
        version: env!("CARGO_PKG_VERSION"),
        class: "on-demand",
        features,
        compiled,
        budgets: Budgets {
            mft_1m_ms: 10_000,
            walk_files_per_s: 200_000,
            peak_bytes: 60_000_000,
            db_bytes_per_1m_snapshot: 75_000_000,
            diff_1m_ms: 2_000,
            binary_bytes: 8_000_000,
        },
        measured: Measured {
            mft_1m_ms: None,
            walk_files_per_s: None,
            peak_bytes: None,
            db_bytes_per_1m_snapshot: None,
            diff_1m_ms: None,
            binary_bytes: None,
            fixture: "gen_tree --files 1000000 --dirs 120000 --depth 12",
            at: None,
            method: "scripts/measure.ps1",
        },
    }
}

/// Return the registry exit code for the ledger's current scan state.
pub fn status_probe_exit(conn: &Connection) -> Result<Exit> {
    read_tx(conn, || {
        let running = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM arkos_snapshots WHERE state = 'running')",
                [],
                |r| r.get(0),
            )
            .map_err(map_db_err)?;
        probe_after_running(conn, running)
    })
}

/// Check the volume locks to distinguish live scans from abandoned rows.
pub fn status_probe_exit_with_locks(conn: &Connection, locks_dir: &Path) -> Result<Exit> {
    read_tx(conn, || {
        let now = crate::fmt::unix_now();
        let running = running_rows(conn)?
            .iter()
            .any(|(_, vol, started)| scan_is_running(locks_dir, vol, *started, now));
        probe_after_running(conn, running)
    })
}

/// One `running` snapshot as `arkos status` shows it.
#[derive(Debug, Serialize)]
pub struct RunningScan {
    pub id: i64,
    pub volume: String,
    /// `running`, or `stalled (N s)` when the holder's last beat is older than 120 seconds.
    pub health: String,
}

/// List live scans and describe the health of each heartbeat.
pub fn running_scans(conn: &Connection, locks_dir: &Path) -> Result<Vec<RunningScan>> {
    let now = crate::fmt::unix_now();
    let mut scans = Vec::new();
    for (id, volume, started) in running_rows(conn)? {
        if scan_is_running(locks_dir, &volume, started, now) {
            let health = crate::lock::read_heartbeat_for(locks_dir, &volume)
                .and_then(|hb| hb.stalled_for(now))
                .map_or_else(|| "running".to_owned(), |age| format!("stalled ({age} s)"));
            scans.push(RunningScan { id, volume, health });
        }
    }
    Ok(scans)
}

fn probe_after_running(conn: &Connection, running: bool) -> Result<Exit> {
    if running {
        return Ok(Exit::Busy);
    }

    let denied: Option<i64> = conn
        .query_row(
            "SELECT denied FROM arkos_snapshots WHERE state = 'complete' ORDER BY started_at DESC, id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional().map_err(map_db_err)?;
    Ok(if denied.unwrap_or(0) > 0 {
        Exit::Input
    } else {
        Exit::Ok
    })
}

#[cfg(test)]
mod tests {
    use super::build_probe_doc;

    #[test]
    fn probe_reports_walk_only_when_built_without_windows_mft() {
        let doc = build_probe_doc();
        assert!(doc.features.contains(&"walk"));
        assert_eq!(doc.compiled.panel, cfg!(feature = "panel"));
        assert_eq!(doc.features.contains(&"panel"), cfg!(feature = "panel"));
        let has_mft = cfg!(all(windows, feature = "mft"));
        assert_eq!(doc.features.contains(&"mft"), has_mft);
        assert_eq!(doc.compiled.mft, has_mft);
    }
}
