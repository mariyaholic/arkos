//! Ledger opening, migration 0001, and user_version discipline for `shimatsu.sqlite`.

pub mod retention;

use crate::exit::{Error, Result};
use crate::paths::{ignore_missing, parent_dir};
use rusqlite::{config::DbConfig, Connection, OpenFlags, Transaction, TransactionBehavior};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};
use std::{fs, io};

pub const KNOWN_MAX_VERSION: u32 = 4;
pub const ARKOS_MIGRATION: u32 = 1;

const MIGRATION_0001: &str = include_str!("0001.sql");

pub fn open(path: &Path, busy_timeout_ms: u64, writable: bool) -> Result<Connection> {
    open_ledger(path, busy_timeout_ms, writable, false, false)
}

/// Enable defensive settings and require a passing integrity check when `harden` is true.
pub fn open_with(
    path: &Path,
    busy_timeout_ms: u64,
    writable: bool,
    harden: bool,
) -> Result<Connection> {
    open_ledger(path, busy_timeout_ms, writable, harden, true)
}

fn open_ledger(
    path: &Path,
    busy_timeout_ms: u64,
    writable: bool,
    harden: bool,
    check_layout: bool,
) -> Result<Connection> {
    let flags = if writable {
        fs::create_dir_all(parent_dir(path)).map_err(Error::io("create ledger directory"))?;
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
    // Read version and schema identity in one snapshot so a concurrent migration cannot be
    // observed half-applied between the two queries.
    let ver = read_tx(&conn, || {
        let ver = version(&conn)?;
        if check_layout {
            check_schema_identity(&conn, ver)?;
        }
        Ok(ver)
    })?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")
        .map_err(map_db_err)?;
    if writable {
        if ver == 0 {
            conn.execute_batch("PRAGMA auto_vacuum=INCREMENTAL;")
                .map_err(map_db_err)?;
        }
        enable_wal(&conn, timeout)?;
        conn.execute_batch("PRAGMA synchronous=NORMAL; PRAGMA wal_autocheckpoint=256;")
            .map_err(map_db_err)?;
    } else {
        conn.execute_batch("PRAGMA query_only=ON;")
            .map_err(map_db_err)?;
    }

    conn.execute_batch("PRAGMA cache_size=-4096; PRAGMA mmap_size=0; PRAGMA temp_store=FILE;")
        .map_err(map_db_err)?;
    Ok(conn)
}

fn enable_wal(conn: &Connection, timeout: Duration) -> Result<()> {
    // Changing the journal mode can return busy before the SQLite timeout.
    let start = Instant::now();
    loop {
        let result =
            conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get::<_, String>(0));
        let left = timeout.saturating_sub(start.elapsed());
        match result.map_err(map_db_err) {
            Ok(mode) if mode.eq_ignore_ascii_case("wal") => return Ok(()),
            Ok(mode) => {
                let source = io::Error::other(format!("expected WAL journal mode, got {mode}"));
                return Err(Error::io("enable WAL mode")(source));
            }
            Err(Error::Busy(_)) if !left.is_zero() => {
                std::thread::sleep(left.min(Duration::from_millis(25)))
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
    if !path.try_exists().map_err(Error::io("open ledger"))? {
        return Ok(None);
    }
    let conn = open_ledger(path, busy_timeout_ms, false, false, true)?;
    let initialized = read_tx(&conn, || {
        let ver = version(&conn)?;
        if ver == 0 && arkos_tables_exist(&conn)? {
            return Err(inconsistent());
        }
        Ok(ver >= ARKOS_MIGRATION && table_exists(&conn, "arkos_snapshots")?)
    })?;
    Ok(initialized.then_some(conn))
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

fn any_arkos_table(conn: &Connection) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type IN ('table','view') AND name LIKE 'arkos\\_%' ESCAPE '\\')",
        [],
        |r| r.get(0),
    )
    .map_err(map_db_err)
}

fn other_tables_exist(conn: &Connection) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type IN ('table','view') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\')",
        [],
        |r| r.get(0),
    )
    .map_err(map_db_err)
}

/// Refuse a partial Arkos schema or an unrelated SQLite database before writing anything.
fn check_schema_identity(conn: &Connection, ver: u32) -> Result<()> {
    let arkos = any_arkos_table(conn)?;
    if ver == 0 && arkos {
        return Err(inconsistent());
    }
    if arkos && !table_exists(conn, "arkos_snapshots")? {
        return Err(Error::Refused(
            "ledger.inconsistent: partial Arkos schema (arkos_snapshots is missing)".into(),
        ));
    }
    if ver == 0 && !arkos && other_tables_exist(conn)? {
        return Err(Error::Refused(
            "ledger.foreign: database has user_version 0 and no Arkos tables; refusing to treat it as shimatsu.sqlite".into(),
        ));
    }
    Ok(())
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
    check_schema_identity(&tx, ver)?;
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
    with_tx(conn, TransactionBehavior::Deferred, f)
}

fn with_tx<T>(
    conn: &Connection,
    mode: TransactionBehavior,
    f: impl FnOnce() -> Result<T>,
) -> Result<T> {
    if !conn.is_autocommit() {
        return f();
    }
    let tx = Transaction::new_unchecked(conn, mode).map_err(map_db_err)?;
    let out = f()?;
    tx.commit().map_err(map_db_err)?;
    Ok(out)
}

pub(crate) fn map_db_err(err: rusqlite::Error) -> Error {
    use rusqlite::ErrorCode::{DatabaseBusy, DatabaseCorrupt, DatabaseLocked, NotADatabase};
    match err.sqlite_error_code() {
        Some(DatabaseBusy | DatabaseLocked) => Error::Busy(format!("database busy: {err}")),
        Some(DatabaseCorrupt) => Error::Refused(format!(
            "ledger.corrupt: database image is malformed: {err}"
        )),
        Some(NotADatabase) => Error::Refused(format!(
            "ledger.not_a_database: file is not a SQLite database: {err}"
        )),
        _ => Error::Db(err),
    }
}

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

pub fn info(conn: &Connection) -> Result<DbInfo> {
    read_tx(conn, || {
        let mut counts = BTreeMap::new();
        for table in ["arkos_snapshots", "arkos_dirs", "arkos_files"] {
            if table_exists(conn, table)? {
                let n = conn
                    .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                    .map_err(map_db_err)?;
                counts.insert(table.to_owned(), n);
            }
        }
        let path = conn.path().filter(|s| !s.is_empty()).map(str::to_owned);
        let wal_path = path.as_ref().map(|path| format!("{path}-wal"));
        let pragma = |name| {
            conn.pragma_query_value(None, name, |r| r.get(0))
                .map_err(map_db_err)
        };
        let wal_bytes = file_size(wal_path.as_deref())?;
        Ok(DbInfo {
            db_bytes: file_size(path.as_deref())?,
            path,
            user_version: conn
                .pragma_query_value(None, "user_version", |r| r.get(0))
                .map_err(map_db_err)?,
            sqlite_version: conn
                .query_row("SELECT sqlite_version()", [], |r| r.get(0))
                .map_err(map_db_err)?,
            wal_bytes,
            page_size: pragma("page_size")?,
            page_count: pragma("page_count")?,
            freelist_count: pragma("freelist_count")?,
            counts,
        })
    })
}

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
    Ok(ignore_missing(fs::metadata(path))
        .map_err(Error::io("read ledger size"))?
        .map_or(0, |meta| meta.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::TempDir;

    #[test]
    fn info_reports_busy_under_an_exclusive_lock() {
        let dir = TempDir::new("arkos-db-test");
        let path = dir.path.join("ledger.sqlite");
        let writer = Connection::open(&path).unwrap();
        writer
            .pragma_update(None, "journal_mode", "DELETE")
            .unwrap();
        migrate(&writer).unwrap();
        let reader = Connection::open(&path).unwrap();
        reader.busy_timeout(Duration::ZERO).unwrap();
        writer.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let error = info(&reader).unwrap_err();
        assert!(matches!(error, Error::Busy(_)));
        assert_eq!(error.exit().code(), 6);
        writer.execute_batch("ROLLBACK").unwrap();
        assert_eq!(info(&reader).unwrap().counts["arkos_snapshots"], 0);
    }

    #[test]
    fn info_reports_busy_when_the_schema_can_be_read_but_a_table_is_locked() {
        let dir = TempDir::new("arkos-db-test");
        let path = dir.path.join("ledger.sqlite");
        let flags = OpenFlags::default() | OpenFlags::SQLITE_OPEN_SHARED_CACHE;
        let writer = Connection::open_with_flags(&path, flags).unwrap();
        migrate(&writer).unwrap();
        let reader = Connection::open_with_flags(&path, flags).unwrap();
        writer
            .execute_batch("BEGIN IMMEDIATE; UPDATE arkos_snapshots SET label = NULL")
            .unwrap();
        assert!(table_exists(&reader, "arkos_snapshots").unwrap());
        assert!(matches!(info(&reader), Err(Error::Busy(_))));
    }
}
