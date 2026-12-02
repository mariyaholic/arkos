//! `shimatsu.sqlite` is shared by the suite. `user_version` holds the highest migration any member
//! has applied (spec section 4.2: 0002 DupliCut, 0003 Haki, 0004 Mamoru), so Arkos has to work on a
//! ledger another member migrated, before or after Arkos created its own tables.

mod support;

use arkos::db;
use arkos::exit::Error;
use arkos::paths::Paths;
use arkos::scan::ScanMode;
use rusqlite::Connection;
use support::{temp_dir, user_version as version};

/// What DupliCut's migration 0002 leaves on a new ledger: its own table and version 2.
fn duplicut_first(conn: &Connection) {
    support::batch(
        conn,
        "CREATE TABLE duplicut_groups(id INTEGER PRIMARY KEY, hash TEXT NOT NULL);
         PRAGMA user_version = 2;",
    );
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
    let tree = support::tree(&root, &[("a.txt", 5)]);
    support::scan(&mut conn, &paths, &tree, ScanMode::Walk, &[]).unwrap();

    let files: i64 = support::scalar(&conn, "SELECT files FROM arkos_snapshots WHERE id = 1", []);
    assert_eq!(files, 1);
    let groups: i64 = support::scalar(&conn, "SELECT count(*) FROM duplicut_groups", []);
    assert_eq!(groups, 0, "DupliCut's table is untouched");
    assert_eq!(version(&conn), 2, "the version is never lowered");
    assert!(db::open_read(&paths.db, 500).unwrap().is_some());
}

#[test]
fn an_arkos_ledger_that_a_later_member_migrated_still_opens() {
    let root = temp_dir("suite-later");
    let paths = Paths::from_home(root.join("home"));
    paths.ensure_dirs().unwrap();
    let mut conn = db::open_and_migrate(&paths.db, &paths.locks, 1000).unwrap();
    let tree = support::tree(&root, &[("a.txt", 5)]);
    support::scan(&mut conn, &paths, &tree, ScanMode::Walk, &[]).unwrap();
    support::batch(
        &conn,
        "CREATE TABLE mamoru_jobs(id INTEGER PRIMARY KEY); PRAGMA user_version = 4;",
    );
    drop(conn);

    let mut conn = db::open_and_migrate(&paths.db, &paths.locks, 1000).unwrap();
    assert_eq!(db::migrate(&conn).unwrap(), 4);
    support::scan(&mut conn, &paths, &tree, ScanMode::Walk, &[]).unwrap();
    assert_eq!(version(&conn), 4);
    assert!(db::open_read(&paths.db, 500).unwrap().is_some());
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
    let tables: i64 = support::scalar(
        &conn,
        "SELECT count(*) FROM sqlite_master WHERE name LIKE 'arkos%'",
        [],
    );
    assert_eq!(tables, 0);
}
