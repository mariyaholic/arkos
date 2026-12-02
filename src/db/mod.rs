//! Ledger opening, migration 0001, and user_version discipline for `shimatsu.sqlite`.

pub mod retention;

use crate::exit::{Error, Result};
use crate::paths::parent_dir;
use rusqlite::{config::DbConfig, Connection, OpenFlags, Transaction, TransactionBehavior};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// Highest migration number assigned to any member of the shared ledger.
pub const KNOWN_MAX_VERSION: u32 = 4;
pub const ARKOS_MIGRATION: u32 = 1;

const MIGRATION_0001: &str = include_str!("0001.sql");

pub fn open(path: &Path, busy_timeout_ms: u64, writable: bool) -> Result<Connection> {
    open_with(path, busy_timeout_ms, writable, false)
}

/// Enable defensive settings and require a passing integrity check when `harden` is true.
pub fn open_with(
    path: &Path,
    busy_timeout_ms: u64,
    writable: bool,
    harden: bool,
) -> Result<Connection> {
    Ok(open_ledger(path, busy_timeout_ms, writable, harden)?.0)
}

fn open_ledger(
    path: &Path,
    busy_timeout_ms: u64,
    writable: bool,
    harden: bool,
) -> Result<(Connection, u32)> {
    let flags = if writable {
        fs::create_dir_all(parent_dir(path)).map_err(|source| Error::Io {
            context: "create ledger directory",
            source,
        })?;
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let conn = Connection::open_with_flags(path, flags).map_err(map_db_err)?;
    let timeout = Duration::from_millis(busy_timeout_ms.min(i32::MAX as u64));
    conn.busy_timeout(timeout).map_err(map_db_err)?;
    if harden || (!writable && crate::volumes::is_elevated()) {
        defend_connection(&conn)?;
    }
    if harden {
        quick_check(&conn)?;
    }
    let ver = version(&conn)?;
    conn.pragma_update(None, "foreign_keys", true)
        .map_err(map_db_err)?;
    if writable {
        if ver == 0 {
            conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")
                .map_err(map_db_err)?;
        }
        enable_wal(&conn, timeout)?;
        conn.execute_batch("PRAGMA synchronous=NORMAL; PRAGMA wal_autocheckpoint=256;")
            .map_err(map_db_err)?;
    } else {
        conn.pragma_update(None, "query_only", true)
            .map_err(map_db_err)?;
    }

    conn.execute_batch("PRAGMA cache_size=-4096; PRAGMA mmap_size=0; PRAGMA temp_store=FILE;")
        .map_err(map_db_err)?;
    Ok((conn, ver))
}

fn enable_wal(conn: &Connection, timeout: Duration) -> Result<()> {
    // Changing the journal mode can return busy before the SQLite timeout.
    let start = Instant::now();
    loop {
        let result =
            conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get::<_, String>(0));
        match result.map_err(map_db_err) {
            Ok(mode) if mode.eq_ignore_ascii_case("wal") => return Ok(()),
            Ok(mode) => {
                return Err(Error::Io {
                    context: "enable WAL mode",
                    source: io::Error::other(format!("expected WAL journal mode, got {mode}")),
                })
            }
            Err(error @ Error::Busy(_)) => {
                let left = timeout.saturating_sub(start.elapsed());
                if left.is_zero() {
                    return Err(error);
                }
                std::thread::sleep(left.min(Duration::from_millis(25)));
            }
            Err(error) => return Err(error),
        }
    }
}

fn quick_check(conn: &Connection) -> Result<()> {
    let verdict: String = conn
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .map_err(|e| match map_db_err(e) {
            Error::Busy(m) => Error::Busy(m),
            _ => failed_quick_check("the check could not run".into()),
        })?;
    if verdict != "ok" {
        return Err(failed_quick_check(verdict));
    }
    Ok(())
}

fn defend_connection(conn: &Connection) -> Result<()> {
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)
        .map_err(map_db_err)?;
    conn.pragma_update(None, "trusted_schema", false)
        .map_err(map_db_err)
}

fn failed_quick_check(detail: String) -> Error {
    Error::Refused(format!(
        "ledger.check: quick_check failed in an elevated run ({detail}); run `arkos db vacuum` from a prompt that is not elevated"
    ))
}

/// Use a 32 MiB page cache and defer WAL checkpoints until [`end_bulk_write`].
pub fn begin_bulk_write(conn: &Connection) -> Result<()> {
    conn.execute_batch("PRAGMA cache_size=-32768; PRAGMA wal_autocheckpoint=0;")
        .map_err(map_db_err)
}

/// Restore the idle settings and attempt a checkpoint. Readers can defer truncation.
pub fn end_bulk_write(conn: &Connection) {
    let _ = conn.execute_batch("PRAGMA cache_size=-4096; PRAGMA wal_autocheckpoint=256;");
    let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
}

/// Open for writing, migrate, and sweep abandoned scans.
pub fn open_and_migrate(path: &Path, locks_dir: &Path, busy_timeout_ms: u64) -> Result<Connection> {
    open_and_migrate_with(path, locks_dir, busy_timeout_ms, false)
}

pub fn open_and_migrate_with(
    path: &Path,
    locks_dir: &Path,
    busy_timeout_ms: u64,
    harden: bool,
) -> Result<Connection> {
    let conn = open_with(path, busy_timeout_ms, true, harden)?;
    migrate(&conn)?;
    retention::sweep_abandoned_with_locks(&conn, locks_dir, crate::fmt::unix_now())?;
    Ok(conn)
}

/// Open a ledger read-only. An absent file or an uninitialized Arkos schema yields `None`.
pub fn open_read(path: &Path, busy_timeout_ms: u64) -> Result<Option<Connection>> {
    if !path.try_exists().map_err(|source| Error::Io {
        context: "open ledger",
        source,
    })? {
        return Ok(None);
    }
    let (conn, ver) = open_ledger(path, busy_timeout_ms, false, false)?;
    if ver == 0 && arkos_tables_exist(&conn)? {
        return Err(inconsistent());
    }
    Ok((ver >= ARKOS_MIGRATION && table_exists(&conn, "arkos_snapshots")?).then_some(conn))
}

fn table_exists(conn: &Connection, table: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [table],
        |r| r.get(0),
    )
    .map_err(map_db_err)
}

fn arkos_tables_exist(conn: &Connection) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name LIKE 'arkos\\_%' ESCAPE '\\')",
        [],
        |r| r.get(0),
    )
    .map_err(map_db_err)
}

fn inconsistent() -> Error {
    Error::Refused("ledger.inconsistent: tables present but user_version is 0".into())
}

/// Install Arkos tables when absent, preserving a higher version set by another suite member.
pub fn migrate(conn: &Connection) -> Result<u32> {
    let ver = version(conn)?;
    if ver >= ARKOS_MIGRATION && table_exists(conn, "arkos_snapshots")? {
        return Ok(ver);
    }
    let tx =
        Transaction::new_unchecked(conn, TransactionBehavior::Immediate).map_err(map_db_err)?;
    let ver = version(&tx)?;
    if ver == 0 && arkos_tables_exist(&tx)? {
        return Err(inconsistent());
    }
    if !table_exists(&tx, "arkos_snapshots")? {
        tx.execute_batch(MIGRATION_0001).map_err(map_db_err)?;
    }
    let ver = ver.max(ARKOS_MIGRATION);
    tx.pragma_update(None, "user_version", ver)
        .map_err(map_db_err)?;
    tx.commit().map_err(map_db_err)?;
    Ok(ver)
}

fn version(conn: &Connection) -> Result<u32> {
    let ver = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(map_db_err)?;
    if ver > KNOWN_MAX_VERSION {
        return Err(Error::Refused(format!(
            "ledger.newer: database user_version {ver} exceeds supported {KNOWN_MAX_VERSION}"
        )));
    }
    Ok(ver)
}

/// Run `f` against one consistent SQLite snapshot.
pub fn read_tx<T>(conn: &Connection, f: impl FnOnce() -> Result<T>) -> Result<T> {
    if !conn.is_autocommit() {
        return f();
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Deferred).map_err(map_db_err)?;
    let out = f()?;
    tx.commit().map_err(map_db_err)?;
    Ok(out)
}

/// Map SQLite busy/locked errors to `Error::Busy` (exit 6).
pub(crate) fn map_db_err(err: rusqlite::Error) -> Error {
    use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
    match err.sqlite_error_code() {
        Some(DatabaseBusy | DatabaseLocked) => Error::Busy(format!("database busy: {err}")),
        _ => Error::Db(err),
    }
}

/// Ledger summary returned by `arkos db info`.
#[derive(Debug, Serialize)]
pub struct DbInfo {
    pub path: Option<String>,
    pub user_version: u32,
    pub sqlite_version: String,
    pub db_bytes: u64,
    pub wal_bytes: u64,
    pub page_size: u64,
    pub page_count: u64,
    pub freelist_count: u64,
    pub counts: BTreeMap<String, i64>,
}

/// Collect table counts and file size metadata.
pub fn info(conn: &Connection) -> Result<DbInfo> {
    let mut counts = BTreeMap::new();
    for table in ["arkos_snapshots", "arkos_dirs", "arkos_files"] {
        if table_exists(conn, table)? {
            let n: i64 =
                conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?;
            counts.insert(table.to_owned(), n);
        }
    }
    let path = conn.path().filter(|s| !s.is_empty()).map(str::to_owned);
    let wal_bytes = match &path {
        Some(path) => file_size(Some(&format!("{path}-wal")))?,
        None => 0,
    };
    Ok(DbInfo {
        db_bytes: file_size(path.as_deref())?,
        path,
        user_version: conn.pragma_query_value(None, "user_version", |r| r.get(0))?,
        sqlite_version: conn.query_row("SELECT sqlite_version()", [], |r| r.get(0))?,
        wal_bytes,
        page_size: conn.pragma_query_value(None, "page_size", |r| r.get(0))?,
        page_count: conn.pragma_query_value(None, "page_count", |r| r.get(0))?,
        freelist_count: conn.pragma_query_value(None, "freelist_count", |r| r.get(0))?,
        counts,
    })
}

/// Run explicit `VACUUM` (`arkos db vacuum`), returning reclaimed bytes.
pub fn vacuum(conn: &Connection) -> Result<i64> {
    let before = file_size(conn.path())?;
    conn.execute_batch("VACUUM;").map_err(map_db_err)?;
    let freed = before.saturating_sub(file_size(conn.path())?);
    Ok(i64::try_from(freed).unwrap_or(i64::MAX))
}

fn file_size(path: Option<&str>) -> Result<u64> {
    let Some(path) = path.filter(|p| !p.is_empty()) else {
        return Ok(0);
    };
    match fs::metadata(path) {
        Ok(meta) => Ok(meta.len()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(source) => Err(Error::Io {
            context: "read ledger size",
            source,
        }),
    }
}
