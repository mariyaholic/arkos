//! Adverse cases: lost roots, lost or corrupt state, read-only media, foreign ledgers,
//! locked/sparse files, and randomized corruption. Every case must recover or fail with a
//! clear error and must not make the saved state worse.

mod support;

#[cfg(unix)]
use arkos::config::Config;
#[cfg(unix)]
use arkos::exit::Exit;
#[cfg(unix)]
use arkos::logging::Logger;
use arkos::paths::Paths;
#[cfg(unix)]
use arkos::progress::Reporter;
#[cfg(unix)]
use arkos::scan::{run_scan_with_progress, ScanMode, ScanReport};
use rusqlite::Connection;
use std::fs;
#[cfg(unix)]
use std::io::{self, Write};
use std::path::Path;
#[cfg(unix)]
use std::time::Duration;
#[cfg(unix)]
use support::mkdir;
use support::{
    arkos, cli_scan, code, insert_snapshot, scalar, state_of, temp_dir, write_files, Env,
};

#[cfg(unix)]
struct OnFirstWrite<F: FnMut() + Send>(Option<F>);

#[cfg(unix)]
impl<F: FnMut() + Send> Write for OnFirstWrite<F> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(mut hook) = self.0.take() {
            hook();
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(unix)]
fn scan_with_hook(
    env: &mut Env,
    tree: &Path,
    hook: impl FnMut() + Send + 'static,
) -> arkos::exit::Result<ScanReport> {
    let mut reporter = Reporter::to_writer(Box::new(OnFirstWrite(Some(hook))), Duration::ZERO);
    let log = Logger::new(&env.paths.logs);
    run_scan_with_progress(
        &mut env.conn,
        &env.paths,
        &Config::default(),
        &log,
        &tree.to_string_lossy(),
        None,
        None,
        ScanMode::Walk,
        &[],
        &mut reporter,
    )
}

fn integrity_ok(home: &Path) -> bool {
    let conn = Connection::open(home.join("shimatsu.sqlite")).unwrap();
    let verdict: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    verdict == "ok"
}

fn assert_clear_failure(out: &std::process::Output, expected: i32, needle: &str) {
    assert_eq!(
        out.status.code(),
        Some(expected),
        "stderr: {}",
        support::stderr(out)
    );
    let err = support::stderr(out);
    assert!(err.starts_with("arkos: "), "{err}");
    assert!(err.contains(needle), "{err}");
    assert!(!err.contains("panicked"), "{err}");
}

#[cfg(unix)]
#[test]
fn root_renamed_mid_scan_fails_clearly_and_leaves_no_partial_snapshot() {
    let mut env = Env::new("root-gone");
    let tree = env.root.join("tree");
    // A deep chain keeps one worker busy long enough for the first progress tick to fire
    // before the walk has finished reading the tree.
    let mut dir = tree.clone();
    for _ in 0..1200 {
        dir = dir.join("d");
    }
    mkdir(&dir);
    fs::write(dir.join("f"), b"x").unwrap();
    let gone = env.root.join("tree-moved");
    let hook_path = tree.clone();
    let hook_gone = gone.clone();
    let fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let hooked = fired.clone();
    let moved = std::sync::Arc::new(std::sync::Mutex::new(None));
    let moved_result = moved.clone();
    let res = scan_with_hook(&mut env, &tree, move || {
        let ok = fs::rename(&hook_path, &hook_gone).is_ok();
        *moved_result.lock().unwrap() = Some(ok);
        hooked.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    assert!(
        fired.load(std::sync::atomic::Ordering::SeqCst),
        "hook did not fire"
    );
    assert_eq!(*moved.lock().unwrap(), Some(true), "rename failed");
    let err = support::exits(res, Exit::Input);
    assert!(err.to_string().contains("unavailable"), "{err}");
    let (state, id): (String, i64) = support::row(
        &env.conn,
        "SELECT state, id FROM arkos_snapshots ORDER BY id DESC LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    );
    assert_eq!(state, "failed");
    for table in ["arkos_dirs", "arkos_files"] {
        assert_eq!(
            scalar::<i64>(
                &env.conn,
                &format!("SELECT count(*) FROM {table} WHERE snapshot_id = ?"),
                [id]
            ),
            0,
            "{table} kept rows"
        );
    }
    // A later scan of a healthy tree still works.
    let fresh = mkdir(env.root.join("fresh"));
    fs::write(fresh.join("ok.txt"), b"ok").unwrap();
    env.scan(&fresh);
    assert!(integrity_ok(&env.paths.home));
}

#[cfg(unix)]
#[test]
fn removed_lock_file_aborts_the_scan_before_commit() {
    let (mut env, tree) = support::Env::with_tree("lock-gone", &[("a.txt", 5), ("sub/b.txt", 6)]);
    let vol = arkos::volumes::volume_key(&tree.to_string_lossy()).unwrap();
    let lock_path = arkos::lock::lock_path_for(&env.paths.locks, &vol);
    let hook_lock = lock_path.clone();
    let res = scan_with_hook(&mut env, &tree, move || {
        let _ = fs::remove_file(&hook_lock);
    });
    let err = support::exits(res, Exit::Busy);
    assert!(err.to_string().contains("removed or replaced"), "{err}");
    let (state, id): (String, i64) = support::row(
        &env.conn,
        "SELECT state, id FROM arkos_snapshots ORDER BY id DESC LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    );
    assert_eq!(state, "failed");
    assert_eq!(
        scalar::<i64>(
            &env.conn,
            "SELECT count(*) FROM arkos_dirs WHERE snapshot_id = ?",
            [id]
        ),
        0
    );
    assert!(integrity_ok(&env.paths.home));
}

#[test]
fn dead_scan_sweep_removes_partial_rows() {
    let env = Env::new("sweep-partial");
    let id = insert_snapshot(
        &env.conn,
        "dir:/dead",
        "r",
        "running",
        arkos::fmt::unix_now(),
    );
    support::exec(
        &env.conn,
        "INSERT INTO arkos_dirs(snapshot_id, parent_id, path, name, depth, bytes, files) VALUES(?1, NULL, '/dead', 'dead', 0, 3, 1)",
        [id],
    );
    let dir_id = env.conn.last_insert_rowid();
    support::exec(
        &env.conn,
        "INSERT INTO arkos_files(snapshot_id, dir_id, name, size, mtime) VALUES(?1, ?2, 'f', 3, 0)",
        [id, dir_id],
    );
    let conn = env.reopen();
    assert_eq!(state_of(&conn, id), "abandoned");
    for table in ["arkos_dirs", "arkos_files"] {
        assert_eq!(
            scalar::<i64>(
                &conn,
                &format!("SELECT count(*) FROM {table} WHERE snapshot_id = ?"),
                [id]
            ),
            0
        );
    }
}

#[test]
fn garbage_ledger_is_refused_clearly_and_left_untouched() {
    let home = temp_dir("garbage-db");
    let paths = Paths::from_home(&home);
    paths.ensure_dirs().unwrap();
    let garbage = b"this is not a sqlite database at all\n";
    fs::write(&paths.db, garbage).unwrap();
    let tree = temp_dir("garbage-tree");
    fs::write(tree.join("a.txt"), b"x").unwrap();

    let list = arkos(&home, &["list"]);
    assert_clear_failure(&list, 4, "ledger.not_a_database");
    assert_eq!(fs::read(&paths.db).unwrap(), garbage);

    let scan = cli_scan(&home, &tree, &[]);
    assert_clear_failure(&scan, 4, "ledger.not_a_database");
    assert_eq!(fs::read(&paths.db).unwrap(), garbage);
}

#[test]
fn truncated_ledger_is_refused_clearly_and_left_untouched() {
    let home = temp_dir("truncated-db");
    let tree = temp_dir("truncated-tree");
    fs::write(tree.join("a.txt"), b"x").unwrap();
    code(&cli_scan(&home, &tree, &[]), 0);
    let db = home.join("shimatsu.sqlite");
    let bytes = fs::read(&db).unwrap();
    let truncated = bytes[..bytes.len().min(600)].to_vec();
    fs::write(&db, &truncated).unwrap();

    let list = arkos(&home, &["list"]);
    let err = support::stderr(&list);
    let code = list.status.code();
    assert!(
        matches!(code, Some(4)) && err.starts_with("arkos: ") && err.contains("ledger."),
        "code={code:?} err={err}"
    );
    assert!(!err.contains("panicked"), "{err}");
    assert_eq!(fs::read(&db).unwrap(), truncated);
}

#[test]
fn foreign_sqlite_database_is_refused_without_writing() {
    let home = temp_dir("foreign-db");
    let paths = Paths::from_home(&home);
    paths.ensure_dirs().unwrap();
    {
        let conn = Connection::open(&paths.db).unwrap();
        support::batch(
            &conn,
            "CREATE TABLE other_app(id INTEGER PRIMARY KEY, note TEXT); INSERT INTO other_app(note) VALUES('keep');",
        );
    }
    let before = fs::read(&paths.db).unwrap();
    let list = arkos(&home, &["list"]);
    assert_clear_failure(&list, 4, "ledger.foreign");
    let tree = temp_dir("foreign-tree");
    fs::write(tree.join("a.txt"), b"x").unwrap();
    let scan = cli_scan(&home, &tree, &[]);
    assert_clear_failure(&scan, 4, "ledger.foreign");
    assert_eq!(fs::read(&paths.db).unwrap(), before);
    let conn = Connection::open(&paths.db).unwrap();
    assert_eq!(
        scalar::<String>(&conn, "SELECT note FROM other_app", []),
        "keep"
    );
    assert_eq!(
        scalar::<i64>(
            &conn,
            "SELECT count(*) FROM sqlite_master WHERE name LIKE 'arkos%'",
            []
        ),
        0
    );
}

#[test]
fn partial_arkos_schema_is_refused_without_writing() {
    let home = temp_dir("partial-db");
    let paths = Paths::from_home(&home);
    paths.ensure_dirs().unwrap();
    {
        let conn = Connection::open(&paths.db).unwrap();
        support::batch(
            &conn,
            "CREATE TABLE arkos_dirs(id INTEGER PRIMARY KEY); PRAGMA user_version = 1;",
        );
    }
    let before = fs::read(&paths.db).unwrap();
    let list = arkos(&home, &["list"]);
    assert_clear_failure(&list, 4, "ledger.inconsistent");
    let tree = temp_dir("partial-tree");
    fs::write(tree.join("a.txt"), b"x").unwrap();
    let scan = cli_scan(&home, &tree, &[]);
    assert_clear_failure(&scan, 4, "ledger.inconsistent");
    assert_eq!(fs::read(&paths.db).unwrap(), before);
}

#[test]
fn corrupt_config_is_reported_and_not_overwritten() {
    let home = temp_dir("bad-config");
    let paths = Paths::from_home(&home);
    paths.ensure_dirs().unwrap();
    let bad = b"snapshots_keep = \"not a number\"\n[broken\n";
    fs::write(&paths.config, bad).unwrap();
    let tree = temp_dir("bad-config-tree");
    fs::write(tree.join("a.txt"), b"x").unwrap();
    let scan = cli_scan(&home, &tree, &[]);
    let err = support::stderr(&scan);
    assert_eq!(scan.status.code(), Some(2), "{err}");
    assert!(err.contains("arkos.toml"), "{err}");
    assert_eq!(fs::read(&paths.config).unwrap(), bad);

    // Removing the config recovers with defaults.
    fs::remove_file(&paths.config).unwrap();
    code(&cli_scan(&home, &tree, &[]), 0);
}

#[test]
fn corrupt_update_and_schedule_state_fail_clearly_without_clobbering() {
    let home = temp_dir("bad-state");
    let paths = Paths::from_home(&home);
    paths.ensure_dirs().unwrap();
    let update_state = home.join("update-state.json");
    fs::write(&update_state, b"{not json").unwrap();
    let out = arkos(&home, &["update", "--status"]);
    assert_clear_failure(&out, 3, "invalid update state");
    assert_eq!(fs::read(&update_state).unwrap(), b"{not json");

    let schedule_state = home.join("schedule.json");
    fs::write(&schedule_state, b"{\"plan\": ").unwrap();
    let out = arkos(&home, &["schedule", "status"]);
    assert_clear_failure(&out, 3, "invalid schedule state");
    assert_eq!(fs::read(&schedule_state).unwrap(), b"{\"plan\": ");
}

#[test]
fn wiped_locks_and_corrupt_lock_file_recover() {
    let home = temp_dir("locks-recover");
    let tree = temp_dir("locks-recover-tree");
    fs::write(tree.join("a.txt"), b"x").unwrap();
    code(&cli_scan(&home, &tree, &[]), 0);
    let locks = home.join("locks");
    let lock_file = fs::read_dir(&locks)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "lock"))
        .unwrap();
    fs::write(&lock_file, b"\x00corrupt lock!!").unwrap();
    code(&cli_scan(&home, &tree, &[]), 0);

    fs::remove_dir_all(&locks).unwrap();
    code(&cli_scan(&home, &tree, &[]), 0);
    assert!(locks.is_dir());
    assert!(integrity_ok(&home));
}

#[cfg(unix)]
#[test]
fn scan_leaves_locked_and_sparse_files_untouched() {
    use std::os::unix::fs::PermissionsExt;

    let (mut env, tree) = support::Env::with_tree("readonly-scan", &[("keep.txt", 5)]);
    let sparse = tree.join("sparse.bin");
    let file = fs::File::create(&sparse).unwrap();
    file.set_len(1024 * 1024 * 1024).unwrap();
    drop(file);
    // An exclusive advisory lock and an open writer do not block metadata reads.
    let held = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(tree.join("keep.txt"))
        .unwrap();
    held.lock().unwrap();
    fs::write(tree.join("keep.txt"), b"hello").unwrap();
    let before = |p: &Path| {
        let m = fs::metadata(p).unwrap();
        (m.len(), m.modified().unwrap())
    };
    let keep_before = before(&tree.join("keep.txt"));
    let sparse_before = before(&sparse);

    let report = env.scan(&tree);
    assert_eq!(report.files, 2);
    assert!(report.bytes >= 1024 * 1024 * 1024);
    assert_eq!(fs::read(tree.join("keep.txt")).unwrap(), b"hello");
    assert_eq!(fs::metadata(&sparse).unwrap().len(), 1024 * 1024 * 1024);
    assert_eq!(
        fs::metadata(tree.join("keep.txt"))
            .unwrap()
            .modified()
            .unwrap(),
        keep_before.1
    );
    assert_eq!(
        fs::metadata(&sparse).unwrap().modified().unwrap(),
        sparse_before.1
    );
    assert!(!env.paths.home.join("update-state.json").exists());
    // Reporting verbs must not change the scanned files either.
    let home = env.paths.home.to_string_lossy().into_owned();
    let out = arkos(
        &home,
        &["top", "--snapshot", &report.snapshot_id.to_string()],
    );
    assert!(out.status.success(), "{}", support::stderr(&out));
    let tree_out = env.root.join("report.html");
    let out = arkos(
        &home,
        &[
            "tree",
            "--snapshot",
            &report.snapshot_id.to_string(),
            "--out",
            &tree_out.to_string_lossy(),
        ],
    );
    assert!(out.status.success(), "{}", support::stderr(&out));
    assert_eq!(
        fs::metadata(tree.join("keep.txt"))
            .unwrap()
            .modified()
            .unwrap(),
        keep_before.1
    );
    assert_eq!(
        fs::metadata(&sparse).unwrap().modified().unwrap(),
        sparse_before.1
    );
    // A chmod on the sparse file is unnecessary; set permissions back for cleanup.
    let _ = fs::set_permissions(&sparse, fs::Permissions::from_mode(0o644));
    drop(held);
}

#[cfg(unix)]
#[test]
fn permission_denied_entry_is_counted_and_scan_continues() {
    use std::os::unix::fs::PermissionsExt;

    let (mut env, tree) =
        support::Env::with_tree("denied-entry", &[("ok.txt", 4), ("secret/x.txt", 3)]);
    let secret = tree.join("secret");
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
    let report = env.scan(&tree);
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(report.files, 1);
    assert_eq!(report.denied, 1);

    // An unreadable root is not a partial scan; it fails clearly.
    fs::set_permissions(&tree, fs::Permissions::from_mode(0o000)).unwrap();
    let err = env.try_scan(&tree, &[]).unwrap_err();
    fs::set_permissions(&tree, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(err.exit(), Exit::Io);
    let state: String = scalar(
        &env.conn,
        "SELECT state FROM arkos_snapshots ORDER BY id DESC LIMIT 1",
        [],
    );
    assert_eq!(state, "failed");
}

#[cfg(unix)]
#[test]
fn read_only_ledger_fails_write_without_corrupting_it() {
    use std::os::unix::fs::PermissionsExt;

    let home = temp_dir("readonly-ledger");
    let tree = temp_dir("readonly-ledger-tree");
    fs::write(tree.join("a.txt"), b"x").unwrap();
    code(&cli_scan(&home, &tree, &[]), 0);
    let db = home.join("shimatsu.sqlite");
    let before = fs::read(&db).unwrap();
    fs::set_permissions(&db, fs::Permissions::from_mode(0o444)).unwrap();
    let scan = cli_scan(&home, &tree, &[]);
    fs::set_permissions(&db, fs::Permissions::from_mode(0o644)).unwrap();
    let err = support::stderr(&scan);
    assert_ne!(scan.status.code(), Some(0), "{err}");
    assert!(err.starts_with("arkos: "), "{err}");
    assert!(!err.contains("panicked"), "{err}");
    assert_eq!(fs::read(&db).unwrap(), before);
    assert!(integrity_ok(&home));
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().flatten() {
        let path = entry.path();
        let dest = to.join(entry.file_name());
        if path.is_dir() {
            copy_dir(&path, &dest);
        } else {
            fs::copy(&path, &dest).unwrap();
        }
    }
}

#[test]
fn randomized_state_corruption_matrix_recovers_or_refuses_cleanly() {
    let template = temp_dir("fuzz-template");
    let home = template.join("home");
    let tree = template.join("tree");
    fs::create_dir_all(&tree).unwrap();
    write_files(&tree, &[("a.txt", 10), ("sub/b.bin", 20)]);
    code(&cli_scan(&home, &tree, &[]), 0);
    // A second home with valid update/schedule/state files.
    let db_bytes = fs::read(home.join("shimatsu.sqlite")).unwrap();

    let mut state = 0x1234_5678_9abc_def0u64;
    let mut next = move || {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        state.wrapping_mul(0x2545_f491_4f6c_dd1d)
    };

    for case in 0..12u32 {
        let root = temp_dir(&format!("fuzz-case-{case}"));
        let case_home = root.join("home");
        copy_dir(&home, &case_home);
        let db = case_home.join("shimatsu.sqlite");
        let before = fs::read(&db).unwrap();
        let mode = case % 6;
        match mode {
            0 => fs::write(&db, b"garbage").unwrap(),
            1 => fs::write(&db, &before[..before.len() / 2]).unwrap(),
            2..=5 => {
                let mut corrupted = before.clone();
                let offset = (next() as usize) % corrupted.len();
                corrupted[offset] ^= 0x5a;
                fs::write(&db, &corrupted).unwrap();
            }
            _ => unreachable!(),
        }
        let mutated = fs::read(&db).unwrap();
        let out = arkos(&case_home, &["list", "--json"]);
        let err = support::stderr(&out);
        match out.status.code() {
            Some(0) => {
                // A flip in unused space can still leave a valid ledger; output must parse.
                let _: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            }
            Some(code) => {
                assert_eq!(code, 4, "case {mode}: {err}");
                assert!(err.starts_with("arkos: "), "case {mode}: {err}");
                assert!(!err.contains("panicked"), "case {mode}: {err}");
            }
            other => panic!("case {mode}: unexpected exit {other:?}: {err}"),
        }
        // A read-only failure must not rewrite the ledger.
        if !out.status.success() {
            assert_eq!(fs::read(&db).unwrap(), mutated, "case {mode}");
        }
    }
    // The original template ledger was never touched.
    assert_eq!(fs::read(home.join("shimatsu.sqlite")).unwrap(), db_bytes);
}

#[test]
fn config_and_state_files_survive_truncation_and_wipe() {
    let home = temp_dir("state-wipe");
    let tree = temp_dir("state-wipe-tree");
    fs::write(tree.join("a.txt"), b"x").unwrap();
    code(&cli_scan(&home, &tree, &[]), 0);
    fs::write(home.join("arkos.toml"), b"snapshots_keep = ").unwrap();
    let out = arkos(&home, &["list", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(support::stderr(&out).contains("arkos.toml"));
    fs::remove_file(home.join("arkos.toml")).unwrap();
    assert!(arkos(&home, &["list", "--json"]).status.success());
    // Wiping optional state files recovers with defaults.
    fs::remove_file(home.join("update-state.json")).ok();
    let out = arkos(&home, &["update", "--status"]);
    assert!(out.status.success(), "{}", support::stderr(&out));
}
