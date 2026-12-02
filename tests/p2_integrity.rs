mod support;

use arkos::db;
use arkos::diff::{diff_snapshots, ChangeKind};
use arkos::exit::Exit;
use arkos::lock::VolumeLock;
use arkos::logging::Logger;
use arkos::scan::{resolve_mode, ScanMode};
use rusqlite::Connection;
use std::fs;
use std::path::PathBuf;
use support::{batch, insert_snapshot, mkdir, rows, scalar, state_of, tree, write_files, Env};

fn insert_running(conn: &Connection, volume: &str) -> i64 {
    insert_snapshot(conn, volume, "x", "running", arkos::fmt::unix_now())
}

#[test]
fn dead_scan_is_abandoned_on_next_open_but_a_live_one_is_kept() {
    let env = Env::new("sweep");
    let dead = insert_running(&env.conn, "dir:/dead");
    let live = insert_running(&env.conn, "dir:/live");
    let held = VolumeLock::acquire(&env.paths.locks, "dir:/live", 500).unwrap();

    let conn2 = db::open_and_migrate(&env.paths.db, &env.paths.locks, 1000).unwrap();
    assert_eq!(state_of(&conn2, dead), "abandoned");
    assert_eq!(state_of(&conn2, live), "running");

    drop(held);
    drop(conn2);
    let conn3 = db::open_and_migrate(&env.paths.db, &env.paths.locks, 1000).unwrap();
    assert_eq!(state_of(&conn3, live), "abandoned");
    let finished: Option<i64> = scalar(
        &conn3,
        "SELECT finished_at FROM arkos_snapshots WHERE id=?",
        [live],
    );
    assert!(finished.is_some());
}

#[test]
fn scan_excludes_the_arkos_data_directory_inside_its_root() {
    let mut env = Env::new("datadir");
    write_files(&env.root, &[("keep.txt", 5), ("docs/a.txt", 3)]);
    Logger::new(&env.paths.logs).event("probe", "seed the log directory");
    let root = env.root.to_path_buf();
    let rep = env.scan(&root);
    let home = env.paths.home.to_string_lossy().into_owned();

    let rows: Vec<String> = rows(
        &env.conn,
        "SELECT path FROM arkos_dirs WHERE snapshot_id=?",
        [rep.snapshot_id],
        |r| r.get(0),
    );
    assert!(
        rows.iter().all(|p| !p.starts_with(&home)),
        "data directory leaked into the snapshot: {rows:?}"
    );
    assert_eq!(rep.files, 2);
    assert_eq!(rep.bytes, 8);
    assert!(rep.skipped >= 1);
    let log = fs::read_to_string(env.paths.logs.join("arkos.log")).unwrap();
    assert!(log.contains("excluded_data_dir"));
}

fn big_tree(env: &Env) -> PathBuf {
    let tree = env.root.join("big");
    for d in 0..6 {
        let dir = mkdir(tree.join(format!("d{d}")));
        for f in 0..400 {
            fs::write(dir.join(format!("f{f}.txt")), b"x").unwrap();
        }
    }
    tree
}

const FAIL_AT_1500: &str = "CREATE TRIGGER fail_mid_scan BEFORE INSERT ON arkos_files
     WHEN (SELECT count(*) FROM arkos_files WHERE snapshot_id = NEW.snapshot_id) >= 1500
     BEGIN SELECT RAISE(ABORT, 'disk full'); END;";

#[test]
fn database_error_mid_scan_leaves_failed_and_no_partial_rows() {
    let mut env = Env::new("dbfail");
    let tree = big_tree(&env);
    batch(&env.conn, FAIL_AT_1500);
    let err = env.try_scan(&tree, &[]).unwrap_err();
    assert_eq!(err.exit(), Exit::Io);

    assert_failed_and_empty(&env);
}

#[test]
fn failed_cleanup_leaves_running_and_the_next_open_abandons_it() {
    let mut env = Env::new("dbfail2");
    let tree = big_tree(&env);
    batch(&env.conn, FAIL_AT_1500);
    batch(
        &env.conn,
        "CREATE TRIGGER no_cleanup BEFORE UPDATE OF state ON arkos_snapshots
        WHEN NEW.state = 'failed' BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
    );
    env.try_scan(&tree, &[]).unwrap_err();
    let (state, id) = sole_snapshot(&env);
    assert_eq!(state, "running");

    let conn2 = db::open_and_migrate(&env.paths.db, &env.paths.locks, 1000).unwrap();
    assert_eq!(state_of(&conn2, id), "abandoned");
}

#[cfg(unix)]
#[test]
fn non_unicode_names_are_skipped_counted_and_logged() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let mut env = Env::new("nonutf8");
    let tree = tree(&env.root, &[("ok.txt", 4)]);
    let bad = tree.join(OsStr::from_bytes(b"bad-\xff-name.txt"));
    fs::write(&bad, b"zz").unwrap();
    let bad_dir = tree.join(OsStr::from_bytes(b"dir-\xfe"));
    fs::create_dir_all(&bad_dir).unwrap();
    fs::write(bad_dir.join("inner.txt"), b"q").unwrap();

    let rep = env.scan(&tree);
    assert_eq!(rep.files, 1);
    assert_eq!(rep.bytes, 4);
    assert_eq!(rep.dirs, 1);
    assert_eq!(rep.skipped, 2);
    let log = fs::read_to_string(env.paths.logs.join("arkos.log")).unwrap();
    assert!(log.contains("skipped_non_unicode"));
    assert!(log.contains("bad-\u{fffd}-name.txt"), "{log}");
}

#[test]
fn case_only_rename_shows_as_one_removed_and_one_added() {
    let mut env = Env::new("case");
    let tree = tree(&env.root, &[("Foo/Report.txt", 100)]);
    let a = env.scan(&tree);
    fs::rename(tree.join("Foo/Report.txt"), tree.join("Foo/report.txt")).unwrap();
    fs::rename(tree.join("Foo"), tree.join("foo")).unwrap();
    let b = env.scan(&tree);

    let d = diff_snapshots(&env.conn, a.snapshot_id, b.snapshot_id, 0, 50).unwrap();
    for (kind, dir, file) in [
        (ChangeKind::Removed, "Foo", "Report.txt"),
        (ChangeKind::Added, "foo", "report.txt"),
    ] {
        assert_eq!(
            d.dirs
                .iter()
                .filter(|r| r.kind == kind && r.path.ends_with(dir))
                .count(),
            1
        );
        assert_eq!(
            d.files
                .iter()
                .filter(|r| r.kind == kind && r.path.ends_with(file))
                .count(),
            1
        );
    }
}

#[test]
fn mode_resolution_table() {
    // (mode, built, elevated, ntfs) -> Ok(mode) or exit code
    let ok = |m, b, e, n| resolve_mode(m, b, e, n).map_err(|e| e.exit());
    // auto never picks mft while the reader is experimental.
    assert_eq!(ok(ScanMode::Auto, true, true, true), Ok("walk"));
    assert_eq!(ok(ScanMode::Auto, true, true, false), Ok("walk"));
    assert_eq!(ok(ScanMode::Auto, true, false, true), Ok("walk"));
    assert_eq!(ok(ScanMode::Auto, false, true, true), Ok("walk"));
    // walk always walks.
    assert_eq!(ok(ScanMode::Walk, true, true, true), Ok("walk"));
    // mft: wrong build or filesystem is exit 5, no elevation is exit 4.
    assert_eq!(ok(ScanMode::Mft, true, true, true), Ok("mft"));
    assert_eq!(ok(ScanMode::Mft, true, true, false), Err(Exit::Unsupported));
    assert_eq!(ok(ScanMode::Mft, false, true, true), Err(Exit::Unsupported));
    assert_eq!(ok(ScanMode::Mft, true, false, true), Err(Exit::Refused));
}

fn sole_snapshot(env: &Env) -> (String, i64) {
    env.conn
        .query_row("SELECT state, id FROM arkos_snapshots", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap()
}

fn assert_failed_and_empty(env: &Env) {
    let (state, id) = sole_snapshot(env);
    assert_eq!(state, "failed");
    for table in ["arkos_files", "arkos_dirs"] {
        let sql = format!("SELECT count(*) FROM {table} WHERE snapshot_id=?");
        assert_eq!(scalar::<i64>(&env.conn, &sql, [id]), 0, "{table} kept rows");
    }
}

fn assert_scan_failure(name: &str, trigger: &str) {
    let mut env = Env::new(name);
    let tree = tree(&env.root, &[("sub/a.txt", 3)]);
    batch(&env.conn, trigger);
    env.try_scan(&tree, &[]).unwrap_err();
    assert_failed_and_empty(&env);
}

#[test]
fn rollup_failure_marks_the_snapshot_failed_and_removes_its_rows() {
    assert_scan_failure(
        "rollupfail",
        "CREATE TRIGGER no_rollup BEFORE UPDATE ON arkos_dirs
        BEGIN SELECT RAISE(ABORT, 'rollup failed'); END;",
    );
}

#[test]
fn completion_update_failure_marks_the_snapshot_failed_and_removes_its_rows() {
    assert_scan_failure(
        "completefail",
        "CREATE TRIGGER no_complete BEFORE UPDATE ON arkos_snapshots
        WHEN NEW.state = 'complete' BEGIN SELECT RAISE(ABORT, 'cannot complete'); END;",
    );
}

#[test]
fn sweep_checks_the_given_locks_dir_and_leaves_the_lock_file_untouched() {
    let env = Env::new("sweepfile");
    let live = insert_running(&env.conn, "dir:/held");
    let held = VolumeLock::acquire(&env.paths.locks, "dir:/held", 500).unwrap();
    let lock_file = arkos::lock::lock_path_for(&env.paths.locks, "dir:/held");
    let before = fs::read_to_string(&lock_file).unwrap();

    let conn = db::open_and_migrate(&env.paths.db, &env.paths.locks, 1000).unwrap();
    assert_eq!(state_of(&conn, live), "running");
    assert_eq!(fs::read_to_string(&lock_file).unwrap(), before);

    // A different, empty locks directory sees no holder, so the row is swept.
    let other = env.root.join("elsewhere");
    let conn2 = db::open_and_migrate(&env.paths.db, &other, 1000).unwrap();
    assert_eq!(state_of(&conn2, live), "abandoned");
    drop(held);
}

#[cfg(unix)]
#[test]
fn non_unicode_log_lists_at_most_fifty_names_and_the_true_total() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let mut env = Env::new("nonutf8cap");
    let tree = tree(&env.root, &[]);
    for i in 0..60u8 {
        fs::write(
            tree.join(OsStr::from_bytes(&[
                b'n',
                0xff,
                b'0' + i % 10,
                b'a' + i / 10,
            ])),
            b"x",
        )
        .unwrap();
    }
    let rep = env.scan(&tree);
    assert_eq!(rep.skipped, 60);
    let log = fs::read_to_string(env.paths.logs.join("arkos.log")).unwrap();
    let line = log
        .lines()
        .find(|l| l.contains("skipped_non_unicode"))
        .unwrap();
    assert!(line.contains("total=60"), "{line}");
    assert_eq!(line.matches('\u{fffd}').count(), 50, "{line}");
}
