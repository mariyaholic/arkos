mod support;

use arkos::db::{self, retention};
use arkos::diff::{diff_snapshots, ChangeKind};
use arkos::exit::Exit;
use arkos::fmt::unix_now;
use arkos::lock::VolumeLock;
use arkos::rollup::ROLLUP_SELECT_SQL;
use arkos::tree::render_tree_html;
use rusqlite::Connection;
use support::{
    batch, insert_snapshot, mkdir, rows, scalar, state_of, temp_dir, tree, user_version,
    write_files, Env,
};

#[test]
fn migration_0001_idempotent_and_foreign_keys_cascade_on_prune() {
    let mut env = Env::new("migrate");
    assert_eq!(db::migrate(&env.conn).unwrap(), 1);
    let tree = tree(&env.root, &[("a.txt", 5), ("sub/b.bin", 10)]);
    let report = env.scan(&tree);
    assert_eq!((report.files, report.bytes), (2, 15));
    assert_eq!(retention::prune_completed(&env.conn, None, 0).unwrap(), 1);
    for table in ["arkos_dirs", "arkos_files"] {
        assert_eq!(
            scalar::<i64>(&env.conn, &format!("SELECT count(*) FROM {table}"), []),
            0
        );
    }
}

#[test]
fn newer_user_version_is_4_and_no_write() {
    let root = temp_dir("newer");
    let db = root.join("shimatsu.sqlite");
    batch(
        &Connection::open(&db).unwrap(),
        "PRAGMA user_version=99; CREATE TABLE future_tbl(x INTEGER);",
    );
    let err = db::open_and_migrate(&db, &root.join("locks"), 500).unwrap_err();
    assert_eq!(err.exit(), Exit::Refused);
    assert_eq!(user_version(&Connection::open(&db).unwrap()), 99);
}

#[test]
fn duplicut_0002_does_not_touch_arkos_tables() {
    let env = Env::new("0002");
    batch(
        &env.conn,
        "CREATE TABLE duplicut_groups(id INTEGER PRIMARY KEY, size INTEGER);
        PRAGMA user_version = 2;",
    );
    assert!(scalar::<bool>(
        &env.conn,
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='arkos_snapshots')",
        []
    ));
}

#[test]
fn lock_wait_times_out_as_6_and_a_dead_running_row_is_abandoned_by_the_next_scan() {
    let mut env = Env::new("lock");
    let held = VolumeLock::acquire(&env.paths.locks, "C:", 500).unwrap();
    let err = VolumeLock::acquire(&env.paths.locks, "C:", 80).unwrap_err();
    assert_eq!(err.exit(), Exit::Busy);
    let _other = VolumeLock::acquire(&env.paths.locks, "D:", 80).unwrap();
    drop(held);

    let tree = mkdir(env.root.join("vol"));
    let root = tree.to_string_lossy();
    let volume = arkos::volumes::volume_key(&root).unwrap();
    let id = insert_snapshot(&env.conn, &volume, &root, "running", unix_now());
    assert_eq!(id, 1);
    let report = env.scan(&tree);
    assert_eq!(state_of(&env.conn, id), "abandoned");
    assert_ne!(report.snapshot_id, id);
}

#[test]
fn dir_bytes_equal_sum_of_children_and_depth_pass_is_single_scan() {
    let mut env = Env::new("rollup");
    let tree = tree(
        &env.root,
        &[("top.txt", 10), ("a/mid.txt", 25), ("a/b/c/deep.txt", 65)],
    );
    let id = env.scan(&tree);
    assert_eq!((id.bytes, id.files), (100, 3));
    let root = rows(
        &env.conn,
        "SELECT bytes, files FROM arkos_dirs WHERE snapshot_id=? AND depth=0",
        [id.snapshot_id],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
    );
    assert_eq!(root, [(100, 3)]);
    let plan = rows(
        &env.conn,
        &format!("EXPLAIN QUERY PLAN {ROLLUP_SELECT_SQL}"),
        [id.snapshot_id],
        |r| r.get::<_, String>(3),
    )
    .join(" | ");
    assert!(
        plan.contains("arkos_dirs_depth") && !plan.contains("TEMP B-TREE"),
        "{plan}"
    );
}

#[test]
fn diff_detects_grow_shrink_new_deleted_and_refuses_failed() {
    let mut env = Env::new("diff");
    let tree = tree(
        &env.root,
        &[
            ("grow/f.bin", 10),
            ("shrink/f.bin", 100),
            ("gone/f.bin", 40),
        ],
    );
    let before = env.scan(&tree);
    std::fs::remove_dir_all(tree.join("gone")).unwrap();
    write_files(
        &tree,
        &[
            ("grow/f.bin", 60),
            ("shrink/f.bin", 20),
            ("added/n.bin", 30),
        ],
    );
    let after = env.scan(&tree);
    let diff = diff_snapshots(&env.conn, before.snapshot_id, after.snapshot_id, 0, 50).unwrap();
    for (name, kind, delta) in [
        ("grow", ChangeKind::Grown, 50),
        ("shrink", ChangeKind::Shrunk, -80),
        ("gone", ChangeKind::Removed, -40),
        ("added", ChangeKind::Added, 30),
    ] {
        assert!(
            diff.dirs.iter().any(|dir| dir.path.ends_with(name)
                && dir.kind == kind
                && dir.delta_bytes == delta),
            "{name}"
        );
    }

    let id = insert_snapshot(
        &env.conn,
        &before.volume,
        &tree.to_string_lossy(),
        "running",
        unix_now() - 25 * 3600,
    );
    drop(env.conn);
    let conn = db::open_and_migrate(&env.paths.db, &env.paths.locks, 1000).unwrap();
    assert_eq!(state_of(&conn, id), "abandoned");
    let err = diff_snapshots(&conn, before.snapshot_id, id, 0, 10).unwrap_err();
    assert_eq!(err.exit(), Exit::Input);
}

#[test]
fn retention_keeps_n_and_html_escapes_script_names() {
    let mut env = Env::new("ret_html");
    for i in 1001..=1005 {
        insert_snapshot(&env.conn, "Z:", "Z:\\", "complete", i);
    }
    insert_snapshot(&env.conn, "Z:", "Z:\\", "running", 2000);
    assert_eq!(
        retention::prune_completed(&env.conn, Some("Z:"), 2).unwrap(),
        3
    );
    for (state, expected) in [("complete", 2), ("running", 1)] {
        let count: i64 = scalar(
            &env.conn,
            "SELECT count(*) FROM arkos_snapshots WHERE volume='Z:' AND state=?",
            [state],
        );
        assert_eq!(count, expected, "{state}");
    }

    let tree = tree(&env.root, &[("a & 'b'.txt", 1)]);
    let id = env.scan(&tree).snapshot_id;
    let dir: i64 = scalar(
        &env.conn,
        "SELECT id FROM arkos_dirs WHERE snapshot_id=? LIMIT 1",
        [id],
    );
    env.conn
        .execute(
            "INSERT INTO arkos_files(snapshot_id, dir_id, name, size, mtime, ext)
        VALUES(?1, ?2, '<script>alert(1)</script>.txt', 42, 1000, 'txt')",
            (id, dir),
        )
        .unwrap();
    let html = render_tree_html(&env.conn, id, 4).unwrap();
    assert!(html.contains("&amp; &#39;b&#39;.txt"));
    assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;.txt"));
    assert!(!html.contains("<script>alert(1)</script>"));
}
