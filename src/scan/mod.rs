//! Scanner trait, mode selection (`auto`, `mft`, `walk`), and snapshot lifecycle.

pub mod mft;
pub mod paths;
pub mod usn;
pub mod walk;

use crate::alerts;
use crate::config::Config;
use crate::db::retention::abandon_running_row;
use crate::db::{begin_bulk_write, end_bulk_write, map_db_err};
use crate::exit::{Error, Result};
use crate::fmt::{format_delta, format_size, unix_now, SIZE_BASIS};
use crate::lock::VolumeLock;
use crate::logging::Logger;
use crate::paths::Paths;
use crate::progress::Reporter;
use crate::rollup::rollup_snapshot;
use crate::scan::paths::normalize_display_path;
use crate::scan::walk::{ScanFilter, WalkStats};
use crate::top::collect_rows;
use crate::volumes::{is_elevated, is_ntfs, resolve_target};
use clap::ValueEnum;
use rusqlite::{params, CachedStatement, Connection, Params};
use serde::Serialize;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

#[cfg(unix)]
mod interrupt {
    use std::sync::atomic::{AtomicBool, Ordering};

    static CANCELLED: AtomicBool = AtomicBool::new(false);

    // libc's signal handler signature; only the pointer value is passed to `signal`.
    unsafe extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
    }
    extern "C" fn on_signal(_: i32) {
        CANCELLED.store(true, Ordering::SeqCst);
    }
    pub fn install() {
        unsafe {
            signal(2, on_signal as *const () as usize); // SIGINT
            signal(15, on_signal as *const () as usize); // SIGTERM
        }
    }
    pub fn requested() -> bool {
        CANCELLED.load(Ordering::SeqCst)
    }
    pub fn reset() {
        CANCELLED.store(false, Ordering::SeqCst);
    }
}

#[cfg(not(unix))]
mod interrupt {
    pub fn install() {}
    pub fn requested() -> bool {
        false
    }
    pub fn reset() {}
}

/// Install the interrupt handler that lets an active scan roll back and mark its snapshot failed.
pub fn install_interrupt_handler() {
    interrupt::install();
}

/// Clear a pending interrupt request (used by tests that abort a scan in-process).
pub fn reset_interrupt() {
    interrupt::reset();
}

pub(crate) fn interrupted() -> bool {
    interrupt::requested()
}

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

#[derive(Debug, Serialize)]
pub(crate) struct SnapshotSummary {
    id: i64,
    volume: String,
    root: String,
    label: Option<String>,
    mode: String,
    state: String,
    started_at: i64,
    files: i64,
    dirs: i64,
    bytes: i64,
    denied: i64,
}

impl fmt::Display for SnapshotSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "#{:<4} {:<6} {:<10} {:<5} {:>10} files {:>11}  denied={}  {}",
            self.id,
            self.volume,
            self.state,
            self.mode,
            self.files,
            format_size(self.bytes),
            self.denied,
            self.root
        )
    }
}

pub(crate) fn list_snapshots(
    conn: &Connection,
    volume: Option<&str>,
    limit: usize,
) -> Result<Vec<SnapshotSummary>> {
    let sql = "SELECT id, volume, root, label, mode, state, started_at, files, dirs, bytes, denied
               FROM arkos_snapshots WHERE (?2 IS NULL OR volume = ?2)
               ORDER BY started_at DESC, id DESC LIMIT ?1";
    collect_rows(conn, sql, params![limit as i64, volume], |r| {
        Ok(SnapshotSummary {
            id: r.get(0)?,
            volume: r.get(1)?,
            root: r.get(2)?,
            label: r.get(3)?,
            mode: r.get(4)?,
            state: r.get(5)?,
            started_at: r.get(6)?,
            files: r.get(7)?,
            dirs: r.get(8)?,
            bytes: r.get(9)?,
            denied: r.get(10)?,
        })
    })
}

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
    install_interrupt_handler();
    let target = resolve_target(volume_arg, subpath)?;
    let lock = Arc::new(VolumeLock::acquire(
        &paths.locks,
        &target.volume,
        config.busy_timeout_ms,
    )?);
    progress.set_heartbeat(lock.heartbeat());
    progress.set_lock(Arc::clone(&lock));

    // The volume lock lets us reclaim rows from scans that died after the sweep at open.
    let dead: Vec<i64> = collect_rows(
        conn,
        "SELECT id FROM arkos_snapshots WHERE volume = ?1 AND state = 'running'",
        [&target.volume],
        |r| r.get(0),
    )?;
    if !dead.is_empty() {
        let now = unix_now();
        let tx = conn.transaction().map_err(map_db_err)?;
        for &id in &dead {
            abandon_running_row(&tx, id, now)?;
        }
        tx.commit().map_err(map_db_err)?;
        for id in dead {
            logger.event(
                "abandoned_dead_scan",
                &format!(
                    "snapshot={id} volume={} found running under the volume lock",
                    target.volume
                ),
            );
        }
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
    let scan_res = if resolved_mode == "mft" {
        mft::mft_into_snapshot_ready(conn, snapshot_id, &target.root, filter, progress, true)
    } else {
        walk::walk_into_snapshot(conn, snapshot_id, &target.root, filter, progress).map(|stats| {
            ScanOutcome {
                stats,
                mode: "walk",
                note: None,
            }
        })
    };
    end_bulk_write(conn);
    progress.finish();
    progress.clear_heartbeat();
    progress.clear_lock();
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
    lock.verify().map_err(|err| fail(conn, err))?;
    let WalkStats {
        dirs,
        files,
        bytes,
        denied,
        skipped,
        placeholders,
        non_unicode,
        non_unicode_total,
    } = stats;
    if let Some(note) = &note {
        logger.event("scan_note", &format!("snapshot={snapshot_id} {note}"));
    }
    if non_unicode_total > 0 {
        logger.event(
            "skipped_non_unicode",
            &format!(
                "snapshot={snapshot_id} names={} total={non_unicode_total}",
                non_unicode.join(" | ")
            ),
        );
    }

    if placeholders > 0 {
        logger.event(
            "cloud_placeholders",
            &format!(
                "snapshot={snapshot_id} placeholders={placeholders} counted with logical size"
            ),
        );
    }

    let rollup_t0 = Instant::now();
    rollup_snapshot(conn, snapshot_id).map_err(|err| fail(conn, err))?;
    let rollup_ms = rollup_t0.elapsed().as_millis() as u64;
    lock.verify().map_err(|err| fail(conn, err))?;

    before_complete();
    let completed = conn
        .execute(
            "UPDATE arkos_snapshots
         SET state = 'complete', finished_at = ?1, files = ?2, dirs = ?3, bytes = ?4,
             denied = ?5, skipped = ?6, scan_ms = ?7, mode = ?8
         WHERE id = ?9 AND state = 'running'",
            params![
                unix_now(),
                files as i64,
                dirs as i64,
                bytes as i64,
                denied as i64,
                skipped as i64,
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
    let warning = (denied > 0).then(|| format!("{denied} entries could not be read"));

    logger.event(
        "scan_complete",
        &format!(
            "snapshot={snapshot_id} volume={} mode={ran_mode} files={files} dirs={dirs} bytes={bytes} denied={denied} placeholders={placeholders} scan_ms={scan_ms} rollup_ms={rollup_ms}",
            target.volume
        ),
    );

    Ok(ScanReport {
        snapshot_id,
        volume: target.volume,
        root: root_str,
        mode: ran_mode.to_owned(),
        dirs,
        files,
        bytes,
        denied,
        skipped,
        placeholders,
        scan_ms,
        rollup_ms,
        warning,
        size_basis: SIZE_BASIS,
    })
}

pub(crate) fn growth_summary(
    conn: &Connection,
    config: &Config,
    volume: &str,
    root: &str,
) -> Option<(i64, usize, alerts::GrowthAlert)> {
    let (a, b) = alerts::latest_pair(conn, Some(volume), Some(root)).ok()??;
    let report = alerts::growth_alerts(
        conn,
        a,
        b,
        alerts::AlertOptions {
            min_bytes: config.alert_min_bytes,
            min_percent: config.alert_min_percent,
            limit: 1,
        },
    )
    .ok()?;
    let count = report.alerts.len() + report.more;
    Some((a, count, report.alerts.into_iter().next()?))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_scheduled_scan(
    conn: &mut Connection,
    paths: &Paths,
    config: &Config,
    logger: &Logger,
    volume: &str,
    path: Option<&Path>,
    keep: u32,
    before_complete: impl FnOnce(),
) -> Result<(ScanReport, usize, usize)> {
    let report = scan_with_finish(
        conn,
        paths,
        config,
        logger,
        volume,
        path,
        Some("scheduled"),
        ScanMode::Walk,
        &[],
        &mut Reporter::off(),
        before_complete,
    )?;
    let mut alerts = 0;
    if let Some((a, count, top)) = growth_summary(conn, config, &report.volume, &report.root) {
        alerts = count;
        let size = format_delta(top.delta_bytes);
        logger.event(
            "schedule",
            &format!(
                "growth: {count} folder(s) since #{a}, largest {size} at {}",
                top.path
            ),
        );
    }
    let pruned = crate::db::retention::prune_completed(conn, Some(&report.volume), keep)?;
    Ok((report, alerts, pruned))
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

const INSERT_DIR: &str =
    "INSERT INTO arkos_dirs(snapshot_id, parent_id, path, name, depth, mtime, bytes, files)
     VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)";
const INSERT_FILE: &str =
    "INSERT INTO arkos_files(snapshot_id, dir_id, name, size, mtime, ext) VALUES(?1, ?2, ?3, ?4, ?5, ?6)";

struct SnapshotWriter<'conn> {
    conn: &'conn Connection,
    dirs: CachedStatement<'conn>,
    files: CachedStatement<'conn>,
}

impl<'conn> SnapshotWriter<'conn> {
    fn new(conn: &'conn Connection) -> Result<Self> {
        Ok(Self {
            conn,
            dirs: conn.prepare_cached(INSERT_DIR).map_err(map_db_err)?,
            files: conn.prepare_cached(INSERT_FILE).map_err(map_db_err)?,
        })
    }

    fn insert_dir(&mut self, values: impl Params) -> Result<i64> {
        self.dirs.execute(values).map_err(map_db_err)?;
        Ok(self.conn.last_insert_rowid())
    }

    fn insert_file(&mut self, values: impl Params) -> Result<()> {
        self.files.execute(values).map_err(map_db_err)?;
        Ok(())
    }
}

/// Clear partial rows and mark the snapshot failed in one transaction.
/// The next open sweeps the running row if cleanup fails.
fn fail_snapshot(conn: &mut Connection, snapshot_id: i64, scan_ms: u64) {
    let now = unix_now();
    let cleanup = (|| -> rusqlite::Result<()> {
        let tx = conn.transaction()?;
        for table in ["arkos_files", "arkos_dirs"] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE snapshot_id = ?1"),
                [snapshot_id],
            )?;
        }
        tx.execute(
            "UPDATE arkos_snapshots SET state = 'failed', finished_at = ?1, scan_ms = ?2
             WHERE id = ?3",
            params![now, scan_ms as i64, snapshot_id],
        )?;
        tx.commit()
    })();
    let _ = cleanup;
}
