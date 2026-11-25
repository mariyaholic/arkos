//! `shimatsu.sqlite` is shared by the suite. `user_version` holds the highest migration any member
//! has applied (spec section 4.2: 0002 DupliCut, 0003 Haki, 0004 Mamoru), so Arkos has to work on a
//! ledger another member migrated, before or after Arkos created its own tables.

mod support;

use arkos::config::Config;
use arkos::db;
use arkos::exit::Error;
use arkos::logging::Logger;
use arkos::paths::Paths;
use arkos::scan::{run_scan, ScanMode};
use rusqlite::Connection;
use support::temp_dir;

/// What DupliCut's migration 0002 leaves on a new ledger: its own table and version 2.
fn duplicut_first(conn: &Connection) {
    conn.execute_batch(
        "CREATE TABLE duplicut_groups(id INTEGER PRIMARY KEY, hash TEXT NOT NULL);
         PRAGMA user_version = 2;",
    )
    .unwrap();
}

fn version(conn: &Connection) -> u32 {
    conn.pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap()
}

fn scan(conn: &mut Connection, paths: &Paths, tree: &std::path::Path) {
    run_scan(
        conn,
        paths,
        &Config::default(),
        &Logger::new(&paths.logs),
        &tree.to_string_lossy(),
        None,
        None,
        ScanMode::Walk,
        &[],
    )
    .unwrap();
}

#[test]
fn a_ledger_duplicut_created_first_gets_the_arkos_tables_and_keeps_version_2() {
    let root = temp_dir("suite-dc-first");
    let paths = Paths::from_home(root.join("home"));
    paths.ensure_dirs().unwrap();
    duplicut_first(&Connection::open(&paths.db).unwrap());

    // Before Arkos has scanned, a read verb sees an empty ledger, not an error.
    assert!(db::open_read(&paths.db, 500).unwrap().is_none());

    let mut conn = db::open_and_migrate(&paths.db, &paths.locks, 1000).unwrap();
    assert_eq!(version(&conn), 2);
    let tree = root.join("tree");
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join("a.txt"), b"hello").unwrap();
    scan(&mut conn, &paths, &tree);

    let files: i64 = conn
        .query_row("SELECT files FROM arkos_snapshots WHERE id = 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(files, 1);
    let groups: i64 = conn
        .query_row("SELECT count(*) FROM duplicut_groups", [], |r| r.get(0))
        .unwrap();
    assert_eq!(groups, 0, "DupliCut's table is untouched");
    assert_eq!(version(&conn), 2, "the version is never lowered");
    assert!(db::open_read(&paths.db, 500).unwrap().is_some());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn an_arkos_ledger_that_a_later_member_migrated_still_opens() {
    let root = temp_dir("suite-later");
    let paths = Paths::from_home(root.join("home"));
    paths.ensure_dirs().unwrap();
    let mut conn = db::open_and_migrate(&paths.db, &paths.locks, 1000).unwrap();
    let tree = root.join("tree");
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join("a.txt"), b"hello").unwrap();
    scan(&mut conn, &paths, &tree);
    // Mamoru's 0004 on top of Arkos's 0001.
    conn.execute_batch(
        "CREATE TABLE mamoru_jobs(id INTEGER PRIMARY KEY); PRAGMA user_version = 4;",
    )
    .unwrap();
    drop(conn);

    let mut conn = db::open_and_migrate(&paths.db, &paths.locks, 1000).unwrap();
    assert_eq!(db::migrate(&conn).unwrap(), 4);
    scan(&mut conn, &paths, &tree);
    assert_eq!(version(&conn), 4);
    assert!(db::open_read(&paths.db, 500).unwrap().is_some());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_version_past_the_suite_table_is_refused_without_writing() {
    let root = temp_dir("suite-newer");
    let paths = Paths::from_home(root.join("home"));
    paths.ensure_dirs().unwrap();
    Connection::open(&paths.db)
        .unwrap()
        .execute_batch("PRAGMA user_version = 5;")
        .unwrap();

    let err = db::open_and_migrate(&paths.db, &paths.locks, 500).unwrap_err();
    assert!(
        matches!(err, Error::Refused(ref m) if m.contains("ledger.newer")),
        "{err:?}"
    );
    let err = db::open_read(&paths.db, 500).unwrap_err();
    assert!(matches!(err, Error::Refused(_)));
    let conn = Connection::open(&paths.db).unwrap();
    assert_eq!(version(&conn), 5);
    let tables: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name LIKE 'arkos%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tables, 0);
    let _ = std::fs::remove_dir_all(&root);
}
