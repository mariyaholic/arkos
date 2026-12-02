//! Scanner trait, mode selection (`auto`, `mft`, `walk`), and snapshot lifecycle.

pub mod mft;
pub mod paths;
pub mod usn;
pub mod walk;

use crate::config::Config;
use crate::db::{begin_bulk_write, end_bulk_write, map_db_err};
use crate::exit::{Error, Result};
use crate::fmt::{unix_now, SIZE_BASIS};
use crate::lock::VolumeLock;
use crate::logging::Logger;
use crate::paths::Paths;
use crate::progress::Reporter;
use crate::rollup::rollup_snapshot;
use crate::scan::paths::normalize_display_path;
use crate::scan::walk::{ScanFilter, WalkStats};
use crate::volumes::{is_elevated, is_ntfs, resolve_target};
use clap::ValueEnum;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Requested scanner mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ScanMode {
    Auto,
    Mft,
    Walk,
}

/// Resolve the scanner. An explicit MFT request requires a supported build, NTFS and elevation.
pub fn resolve_mode(
    mode: ScanMode,
    built: bool,
    elevated: bool,
    ntfs: bool,
) -> Result<&'static str> {
    match mode {
        ScanMode::Auto | ScanMode::Walk => Ok("walk"),
        ScanMode::Mft => mft::check_ready(built, ntfs, elevated).map(|()| "mft"),
    }
}

/// What a scanner returns: the totals and the path that actually ran (`mft` or `walk`).
#[derive(Debug)]
pub struct ScanOutcome {
    pub stats: WalkStats,
    pub mode: &'static str,
    /// Set when the reader fell back to the walk or skipped a faster path, for the log.
    pub note: Option<String>,
}

/// Outcome returned after completing a snapshot scan.
#[derive(Debug, Serialize)]
pub struct ScanReport {
    pub snapshot_id: i64,
    pub volume: String,
    pub root: String,
    pub mode: String,
    pub dirs: u64,
    pub files: u64,
    pub bytes: u64,
    pub denied: u64,
    pub skipped: u64,
    /// Cloud placeholder files, counted with their logical size.
    pub placeholders: u64,
    pub scan_ms: u64,
    pub rollup_ms: u64,
    pub warning: Option<String>,
    pub size_basis: &'static str,
}

/// Execute a full snapshot scan against `volume` (and optional `subpath`), returning `ScanReport`.
#[allow(clippy::too_many_arguments)]
pub fn run_scan(
    conn: &mut Connection,
    paths: &Paths,
    config: &Config,
    logger: &Logger,
    volume_arg: &str,
    subpath: Option<&Path>,
    label: Option<&str>,
    mode: ScanMode,
    extra_excludes: &[String],
) -> Result<ScanReport> {
    run_scan_with_progress(
        conn,
        paths,
        config,
        logger,
        volume_arg,
        subpath,
        label,
        mode,
        extra_excludes,
        &mut Reporter::off(),
    )
}

/// Same as [`run_scan`], reporting progress through `progress`.
#[allow(clippy::too_many_arguments)]
pub fn run_scan_with_progress(
    conn: &mut Connection,
    paths: &Paths,
    config: &Config,
    logger: &Logger,
    volume_arg: &str,
    subpath: Option<&Path>,
    label: Option<&str>,
    mode: ScanMode,
    extra_excludes: &[String],
    progress: &mut Reporter,
) -> Result<ScanReport> {
    scan_with_finish(
        conn,
        paths,
        config,
        logger,
        volume_arg,
        subpath,
        label,
        mode,
        extra_excludes,
        progress,
        || {},
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn scan_with_finish(
    conn: &mut Connection,
    paths: &Paths,
    config: &Config,
    logger: &Logger,
    volume_arg: &str,
    subpath: Option<&Path>,
    label: Option<&str>,
    mode: ScanMode,
    extra_excludes: &[String],
    progress: &mut Reporter,
    before_complete: impl FnOnce(),
) -> Result<ScanReport> {
    let target = resolve_target(volume_arg, subpath)?;
    let lock = VolumeLock::acquire(&paths.locks, &target.volume, config.busy_timeout_ms)?;
    progress.set_heartbeat(lock.heartbeat());

    // The volume lock lets us reclaim rows from scans that died after the sweep at open.
    let dead = {
        let mut stmt = conn
            .prepare("SELECT id FROM arkos_snapshots WHERE volume = ?1 AND state = 'running'")
            .map_err(map_db_err)?;
        let rows = stmt
            .query_map([&target.volume], |r| r.get(0))
            .map_err(map_db_err)?;
        rows.collect::<rusqlite::Result<Vec<i64>>>()
            .map_err(map_db_err)?
    };
    for id in dead {
        conn.execute(
            "UPDATE arkos_snapshots SET state = 'abandoned', finished_at = ?1
             WHERE id = ?2 AND state = 'running'",
            params![unix_now(), id],
        )
        .map_err(map_db_err)?;
        logger.event(
            "abandoned_dead_scan",
            &format!(
                "snapshot={id} volume={} found running under the volume lock",
                target.volume
            ),
        );
    }

    let elevated = is_elevated();
    let mft_built = cfg!(all(windows, feature = "mft"));
    let ntfs = mode == ScanMode::Mft && mft_built && is_ntfs(&target.root);
    let resolved_mode = resolve_mode(mode, mft_built, elevated, ntfs)?;
    let root_str = normalize_display_path(&target.root);

    conn.execute(
        "INSERT INTO arkos_snapshots(volume, root, label, mode, elevated, state, started_at)
         VALUES(?1, ?2, ?3, ?4, ?5, 'running', ?6)",
        params![
            target.volume,
            root_str,
            label,
            resolved_mode,
            i64::from(elevated),
            unix_now()
        ],
    )
    .map_err(map_db_err)?;
    let snapshot_id = conn.last_insert_rowid();

    let mut excludes = config.excludes.clone();
    excludes.extend_from_slice(extra_excludes);
    let excluded_home = data_dir_exclusion(&target.root, &paths.home);
    if let Some(dir) = &excluded_home {
        logger.event(
            "excluded_data_dir",
            &format!("snapshot={snapshot_id} path={}", dir.display()),
        );
    }
    let filter = ScanFilter {
        globs: &excludes,
        exact_dirs: excluded_home.as_slice(),
    };

    let scan_t0 = Instant::now();
    begin_bulk_write(conn)?;
    let scan_res = match resolved_mode {
        "mft" => {
            mft::mft_into_snapshot_ready(conn, snapshot_id, &target.root, filter, progress, true)
        }
        _ => walk::walk_into_snapshot(conn, snapshot_id, &target.root, filter, progress).map(
            |stats| ScanOutcome {
                stats,
                mode: "walk",
                note: None,
            },
        ),
    };
    end_bulk_write(conn);
    progress.finish();
    progress.clear_heartbeat();
    let scan_ms = scan_t0.elapsed().as_millis() as u64;

    let log_failure = |err: &Error| {
        logger.event(
            "scan_failed",
            &format!("snapshot={snapshot_id} err={err}{}", os_error(err)),
        );
    };
    let fail = |conn: &mut Connection, err| {
        fail_snapshot(conn, snapshot_id, scan_ms);
        log_failure(&err);
        err
    };
    let ScanOutcome {
        stats,
        mode: ran_mode,
        note,
    } = scan_res.map_err(|err| fail(conn, err))?;

    if let Some(note) = &note {
        logger.event("scan_note", &format!("snapshot={snapshot_id} {note}"));
    }
    if stats.non_unicode_total > 0 {
        logger.event(
            "skipped_non_unicode",
            &format!(
                "snapshot={snapshot_id} names={} total={}",
                stats.non_unicode.join(" | "),
                stats.non_unicode_total
            ),
        );
    }

    if stats.placeholders > 0 {
        logger.event(
            "cloud_placeholders",
            &format!(
                "snapshot={snapshot_id} placeholders={} counted with logical size",
                stats.placeholders
            ),
        );
    }

    let rollup_t0 = Instant::now();
    rollup_snapshot(conn, snapshot_id).map_err(|err| fail(conn, err))?;
    let rollup_ms = rollup_t0.elapsed().as_millis() as u64;

    before_complete();
    let completed = conn
        .execute(
            "UPDATE arkos_snapshots
         SET state = 'complete', finished_at = ?1, files = ?2, dirs = ?3, bytes = ?4,
             denied = ?5, skipped = ?6, scan_ms = ?7, mode = ?8
         WHERE id = ?9 AND state = 'running'",
            params![
                unix_now(),
                stats.files as i64,
                stats.dirs as i64,
                stats.bytes as i64,
                stats.denied as i64,
                stats.skipped as i64,
                scan_ms as i64,
                ran_mode,
                snapshot_id,
            ],
        )
        .map_err(|err| fail(conn, map_db_err(err)))?;
    if completed != 1 {
        let err = Error::Refused(format!(
            "snapshot {snapshot_id} left the running state during the scan"
        ));
        log_failure(&err);
        return Err(err);
    }
    let warning =
        (stats.denied > 0).then(|| format!("{} directories were not readable", stats.denied));

    logger.event(
        "scan_complete",
        &format!(
            "snapshot={snapshot_id} volume={} mode={ran_mode} files={} dirs={} bytes={} denied={} placeholders={} scan_ms={scan_ms} rollup_ms={rollup_ms}",
            target.volume, stats.files, stats.dirs, stats.bytes, stats.denied, stats.placeholders
        ),
    );

    Ok(ScanReport {
        snapshot_id,
        volume: target.volume,
        root: root_str,
        mode: ran_mode.to_owned(),
        dirs: stats.dirs,
        files: stats.files,
        bytes: stats.bytes,
        denied: stats.denied,
        skipped: stats.skipped,
        placeholders: stats.placeholders,
        scan_ms,
        rollup_ms,
        warning,
        size_basis: SIZE_BASIS,
    })
}

/// ` os_error=<code>` for an I/O error that carries one (the Win32 code on Windows), else empty.
fn os_error(e: &Error) -> String {
    match e {
        Error::Io { source, .. } => source
            .raw_os_error()
            .map(|c| format!(" os_error={c}"))
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// Return the data directory as seen by the walker when it is strictly below the scan root.
pub fn data_dir_exclusion(root: &Path, home: &Path) -> Option<PathBuf> {
    let root_c = std::fs::canonicalize(root).ok()?;
    let home_c = std::fs::canonicalize(home).ok()?;
    let rel = home_c.strip_prefix(&root_c).ok()?;
    (!rel.as_os_str().is_empty()).then(|| root.join(rel))
}

/// Clear partial rows and mark the snapshot failed in one transaction.
/// The next open sweeps the running row if cleanup fails.
fn fail_snapshot(conn: &mut Connection, snapshot_id: i64, scan_ms: u64) {
    let now = unix_now();
    let cleanup = (|| -> rusqlite::Result<()> {
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM arkos_files WHERE snapshot_id = ?1",
            [snapshot_id],
        )?;
        tx.execute(
            "DELETE FROM arkos_dirs WHERE snapshot_id = ?1",
            [snapshot_id],
        )?;
        tx.execute(
            "UPDATE arkos_snapshots SET state = 'failed', finished_at = ?1, scan_ms = ?2
             WHERE id = ?3",
            params![now, scan_ms as i64, snapshot_id],
        )?;
        tx.commit()
    })();
    let _ = cleanup;
}
