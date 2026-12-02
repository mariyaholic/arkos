#![allow(dead_code)]

//! Helpers shared by the integration tests.

pub mod fixture;

use arkos::config::Config;
use arkos::db;
use arkos::exit::{Error, Exit, Result};
use arkos::logging::Logger;
use arkos::paths::Paths;
use arkos::scan::{run_scan, ScanMode, ScanReport};
use rusqlite::{Connection, Params, Row};
use serde_json::Value;
use std::fs;
use std::io::ErrorKind;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// A fresh scratch directory under the system temp folder.
pub fn temp_dir(name: &str) -> TempDir {
    loop {
        let n = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("arkos-test-{}-{name}-{n}", std::process::id()));
        match fs::create_dir(&dir) {
            Ok(()) => {
                // Canonical paths match the names stored by the scanner on Windows.
                let canonical = fs::canonicalize(&dir).unwrap_or(dir);
                return TempDir(arkos::scan::paths::normalize_display_path(&canonical).into());
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("create {}: {error}", dir.display()),
        }
    }
}

pub struct TempDir(PathBuf);

impl Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        self
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        match fs::remove_dir_all(&self.0) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                eprintln!("remove {}: {error}", self.display())
            }
            _ => {}
        }
    }
}

/// A scratch Arkos home with an open, migrated ledger.
pub struct Env {
    pub conn: Connection,
    pub paths: Paths,
    // The connection closes before the directory is removed.
    pub root: TempDir,
}

impl Env {
    pub fn new(name: &str) -> Self {
        let root = temp_dir(name);
        let paths = Paths::from_home(root.join("home"));
        paths.ensure_dirs().unwrap();
        let conn = db::open_and_migrate(&paths.db, &paths.locks, 1000).unwrap();
        Self { conn, paths, root }
    }

    pub fn reader(&self) -> Connection {
        db::open_read(&self.paths.db, 1000).unwrap().unwrap()
    }

    pub fn with_tree(name: &str, files: &[(&str, u64)]) -> (Self, PathBuf) {
        let env = Self::new(name);
        let tree = tree(&env.root, files);
        (env, tree)
    }

    pub fn reopen(&self) -> Connection {
        db::open_and_migrate(&self.paths.db, &self.paths.locks, 1000).unwrap()
    }

    pub fn lock(&self, volume: &str, timeout: u64) -> Result<arkos::lock::VolumeLock> {
        arkos::lock::VolumeLock::acquire(&self.paths.locks, volume, timeout)
    }

    pub fn cmd(&self) -> Command {
        cli(&self.paths.home)
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.cmd().args(args).output().unwrap()
    }

    pub fn log(&self) -> String {
        read_text(self.paths.logs.join("arkos.log"))
    }

    /// Walk-scan `tree` and return the report.
    pub fn scan(&mut self, tree: &Path) -> ScanReport {
        self.scan_with(tree, &[])
    }

    pub fn scan_with(&mut self, tree: &Path, excludes: &[String]) -> ScanReport {
        self.try_scan(tree, excludes).unwrap()
    }

    pub fn try_scan(
        &mut self,
        tree: &Path,
        excludes: &[String],
    ) -> arkos::exit::Result<ScanReport> {
        scan(&mut self.conn, &self.paths, tree, ScanMode::Walk, excludes)
    }
}

pub fn scan(
    conn: &mut Connection,
    paths: &Paths,
    tree: &Path,
    mode: ScanMode,
    excludes: &[String],
) -> arkos::exit::Result<ScanReport> {
    run_scan(
        conn,
        paths,
        &Config::default(),
        &Logger::new(&paths.logs),
        &tree.to_string_lossy(),
        None,
        None,
        mode,
        excludes,
    )
}

pub fn mkdir(path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    fs::create_dir_all(path).unwrap();
    path.to_path_buf()
}

pub fn tree(root: &Path, files: &[(&str, u64)]) -> PathBuf {
    let tree = mkdir(root.join("tree"));
    write_files(&tree, files);
    tree
}

pub fn write_files(root: &Path, files: &[(&str, u64)]) {
    for (path, size) in files {
        fixture::write_sparse(&fixture::at(root, path), *size).unwrap();
    }
}

pub fn cli(home: impl AsRef<Path>) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_arkos"));
    cmd.env("ARKOS_HOME", home.as_ref());
    cmd
}

pub fn arkos(home: impl AsRef<Path>, args: &[&str]) -> Output {
    cli(home).args(args).output().unwrap()
}

pub fn cli_scan(home: impl AsRef<Path>, tree: &Path, extra: &[&str]) -> Output {
    cli(home)
        .args(["scan", "--volume"])
        .arg(tree)
        .args(["--mode", "walk"])
        .args(extra)
        .output()
        .unwrap()
}

pub fn code(out: &Output, expected: i32) {
    assert_eq!(out.status.code(), Some(expected), "{}", stderr(out));
}

#[track_caller]
pub fn exits<T>(result: Result<T>, expected: Exit) -> Error {
    match result {
        Ok(_) => panic!("expected exit {expected:?}, got success"),
        Err(error) => {
            assert_eq!(error.exit(), expected, "{error}");
            error
        }
    }
}

pub fn stdout(out: &Output) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(&out.stdout)
}

pub fn stderr(out: &Output) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(&out.stderr)
}

pub fn json(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap()
}

pub fn batch(conn: &Connection, sql: &str) {
    conn.execute_batch(sql).unwrap();
}

pub fn insert_snapshot(conn: &Connection, volume: &str, root: &str, state: &str, at: i64) -> i64 {
    conn.execute(
        "INSERT INTO arkos_snapshots(volume, root, mode, elevated, state, started_at)
         VALUES(?1, ?2, 'walk', 0, ?3, ?4)",
        (volume, root, state, at),
    )
    .unwrap();
    conn.last_insert_rowid()
}

pub fn state_of(conn: &Connection, id: i64) -> String {
    scalar(conn, "SELECT state FROM arkos_snapshots WHERE id = ?", [id])
}

pub fn finished_at(conn: &Connection, id: i64) -> Option<i64> {
    scalar(
        conn,
        "SELECT finished_at FROM arkos_snapshots WHERE id = ?",
        [id],
    )
}

pub fn count(conn: &Connection, table: &str) -> i64 {
    scalar(conn, &format!("SELECT count(*) FROM {table}"), [])
}

pub fn user_version(conn: &Connection) -> u32 {
    scalar(conn, "PRAGMA user_version", [])
}

pub fn rows<T>(
    conn: &Connection,
    sql: &str,
    params: impl Params,
    read: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Vec<T> {
    conn.prepare(sql)
        .unwrap()
        .query_map(params, read)
        .unwrap()
        .map(std::result::Result::unwrap)
        .collect()
}

pub fn scalar<T: rusqlite::types::FromSql>(conn: &Connection, sql: &str, params: impl Params) -> T {
    row(conn, sql, params, |row| row.get(0))
}

pub fn exec(conn: &Connection, sql: &str, params: impl Params) {
    conn.execute(sql, params).unwrap();
}

pub fn row<T>(
    conn: &Connection,
    sql: &str,
    params: impl Params,
    read: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
) -> T {
    conn.query_row(sql, params, read).unwrap()
}

pub fn read_text(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).unwrap()
}

pub fn read_json(path: impl AsRef<Path>) -> Value {
    serde_json::from_reader(fs::File::open(path).unwrap()).unwrap()
}

pub fn write(path: impl AsRef<Path>, data: impl AsRef<[u8]>) {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, data).unwrap();
}

pub fn generated_tree(root: &Path, spec: fixture::Spec) -> PathBuf {
    let tree = mkdir(root.join("tree"));
    fixture::generate(&tree, &spec).unwrap();
    tree
}
