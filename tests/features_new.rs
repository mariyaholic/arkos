mod support;

use arkos::db;
use arkos::exit::{Error, Exit};
use arkos::export::{export_csv_file, write_csv, ExportOptions};
use arkos::fmt::join_display;
use arkos::search::{search_snapshot, SearchOptions};
use arkos::stats::query_stats;
use arkos::top::{query_top, query_top_filtered, TopBy};
use rusqlite::params;
use std::fs;
use support::Env;

const SNAPSHOT: i64 = 1;
const DAY: i64 = 86_400;
const FINISHED: i64 = 1_700_000_000;
const CSV_NAME: &str = "Report \"Q1\",\nfinal\r.txt";

fn fixture() -> Env {
    let env = Env::new("new-features");
    let reports = join_display("Root", "Reports");
    let other = join_display("Root", "Reports!");
    env.conn
        .execute_batch(
            "INSERT INTO arkos_snapshots(id, volume, root, mode, elevated, state, started_at)
             VALUES (1, 'VOL', 'Root', 'walk', 0, 'complete', 0),
                    (2, 'VOL', 'Root', 'walk', 0, 'running', 0),
                    (3, 'VOL', 'Root', 'walk', 0, 'failed', 0),
                    (4, 'VOL', 'Root', 'walk', 0, 'abandoned', 0),
                    (5, 'VOL', 'Empty', 'walk', 0, 'complete', 0);
             INSERT INTO arkos_dirs(id, snapshot_id, path, name, depth, bytes, files)
             VALUES (1, 1, 'Root', 'Root', 0, 460, 7);",
        )
        .unwrap();
    env.conn
        .execute(
            "UPDATE arkos_snapshots SET started_at = ?1, finished_at = ?2, files = 7,
                 dirs = 3, bytes = 460 WHERE id = 1",
            params![FINISHED - DAY, FINISHED],
        )
        .unwrap();
    env.conn
        .execute(
            "INSERT INTO arkos_dirs(id, snapshot_id, parent_id, path, name, depth, mtime, bytes, files)
             VALUES (2, 1, 1, ?1, 'Reports', 1, ?3, 260, 4),
                    (3, 1, 1, ?2, 'Reports!', 1, ?3, 200, 3)",
            params![reports, other, FINISHED],
        )
        .unwrap();
    for (dir, name, bytes, mtime, ext) in [
        (2, CSV_NAME, 50, FINISHED, Some("txt")),
        (2, "Report1.TXT", 80, FINISHED - 7 * DAY, Some("txt")),
        (3, "Report2.txt", 80, FINISHED - 30 * DAY, Some("txt")),
        (2, "Daily.TAR.GZ", 100, FINISHED - 90 * DAY, Some("tar.gz")),
        (
            3,
            "Backup.tar.gz",
            110,
            FINISHED - 365 * DAY,
            Some("tar.gz"),
        ),
        (2, "README", 30, FINISHED - 365 * DAY - 1, None),
        (3, "Résumé.BIN", 10, FINISHED + 1, Some("bin")),
    ] {
        env.conn
            .execute(
                "INSERT INTO arkos_files(snapshot_id, dir_id, name, size, mtime, ext)
                 VALUES (1, ?1, ?2, ?3, ?4, ?5)",
                params![dir, name, bytes, mtime, ext],
            )
            .unwrap();
    }
    env
}

fn export_options() -> ExportOptions {
    ExportOptions {
        dirs: false,
        min_size: 0,
        ext: None,
        limit: None,
    }
}

fn search_options(pattern: &str) -> SearchOptions {
    SearchOptions {
        pattern: pattern.into(),
        dirs: false,
        ext: None,
        min_size: 0,
        max_size: None,
        limit: 20,
    }
}

#[test]
fn csv_escapes_fields_and_writes_crlf_records() {
    let env = fixture();
    let conn = db::open_read(&env.paths.db, 1000).unwrap().unwrap();
    let opts = ExportOptions {
        ext: Some(".TXT".into()),
        min_size: 49,
        ..export_options()
    };
    let mut out = Vec::new();
    assert_eq!(write_csv(&conn, SNAPSHOT, &opts, &mut out).unwrap(), 3);
    let reports = join_display("Root", "Reports");
    let other = join_display("Root", "Reports!");
    let path1 = join_display(&reports, "Report1.TXT");
    let path2 = join_display(&other, "Report2.txt");
    let quoted = join_display(&reports, "Report \"\"Q1\"\",\nfinal\r.txt");
    let first_time = FINISHED - 7 * DAY;
    let second_time = FINISHED - 30 * DAY;
    assert_eq!(
        String::from_utf8(out).unwrap(),
        format!("path,size,mtime,ext\r\n{path1},80,{first_time},txt\r\n{path2},80,{second_time},txt\r\n\"{quoted}\",50,{FINISHED},txt\r\n")
    );
}

#[test]
fn csv_filters_rows_and_includes_headers_for_empty_results() {
    let env = fixture();
    let conn = db::open_read(&env.paths.db, 1000).unwrap().unwrap();
    let mut opts = ExportOptions {
        dirs: true,
        min_size: 250,
        limit: Some(2),
        ..export_options()
    };
    let mut out = Vec::new();
    assert_eq!(write_csv(&conn, SNAPSHOT, &opts, &mut out).unwrap(), 2);
    let reports = join_display("Root", "Reports");
    assert_eq!(
        String::from_utf8(out).unwrap(),
        format!(
            "path,bytes,files,depth,mtime\r\nRoot,460,7,0,\r\n{reports},260,4,1,{FINISHED}\r\n"
        )
    );

    opts.limit = Some(0);
    let mut out = Vec::new();
    assert_eq!(write_csv(&conn, SNAPSHOT, &opts, &mut out).unwrap(), 0);
    assert_eq!(out, b"path,bytes,files,depth,mtime\r\n");

    let mut opts = ExportOptions {
        ext: Some(".TAR.GZ".into()),
        min_size: 100,
        limit: Some(1),
        ..export_options()
    };
    let mut out = Vec::new();
    assert_eq!(write_csv(&conn, SNAPSHOT, &opts, &mut out).unwrap(), 1);
    assert!(String::from_utf8(out)
        .unwrap()
        .contains("Backup.tar.gz,110,"));
    opts.min_size = 105;
    opts.limit = None;
    assert_eq!(write_csv(&conn, SNAPSHOT, &opts, Vec::new()).unwrap(), 1);

    let readme = join_display(&reports, "README");
    let mtime = FINISHED - 365 * DAY - 1;
    for ext in ["(NONE)", ""] {
        opts.ext = Some(ext.into());
        opts.min_size = 0;
        let mut out = Vec::new();
        assert_eq!(write_csv(&conn, SNAPSHOT, &opts, &mut out).unwrap(), 1);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("path,size,mtime,ext\r\n{readme},30,{mtime},\r\n")
        );
    }
}

#[test]
fn csv_file_refuses_existing_paths() {
    let env = fixture();
    let conn = db::open_read(&env.paths.db, 1000).unwrap().unwrap();
    let output = env.root.join("snapshot.csv");
    let opts = export_options();
    assert_eq!(export_csv_file(&conn, SNAPSHOT, &opts, &output).unwrap(), 7);
    let original = fs::read(&output).unwrap();
    assert!(original.starts_with(b"path,size,mtime,ext\r\n"));
    assert!(matches!(
        export_csv_file(&conn, SNAPSHOT, &opts, &output),
        Err(Error::Refused(_))
    ));
    assert!(matches!(
        export_csv_file(&conn, SNAPSHOT, &opts, &env.paths.db),
        Err(Error::Refused(_))
    ));
    assert_eq!(fs::read(output).unwrap(), original);
}

#[test]
fn csv_and_search_reject_extension_filters_for_directories() {
    let env = fixture();
    let conn = db::open_read(&env.paths.db, 1000).unwrap().unwrap();
    let export = ExportOptions {
        dirs: true,
        ext: Some("txt".into()),
        ..export_options()
    };
    let output = env.root.join("invalid.csv");
    let mut out = Vec::new();
    assert_eq!(
        write_csv(&conn, SNAPSHOT, &export, &mut out)
            .unwrap_err()
            .exit(),
        Exit::Cli
    );
    assert!(out.is_empty());
    assert_eq!(
        export_csv_file(&conn, SNAPSHOT, &export, &output)
            .unwrap_err()
            .exit(),
        Exit::Cli
    );
    assert!(!output.exists());

    let search = SearchOptions {
        dirs: true,
        ext: Some("txt".into()),
        ..search_options("reports")
    };
    assert_eq!(
        search_snapshot(&conn, SNAPSHOT, &search)
            .unwrap_err()
            .exit(),
        Exit::Cli
    );
}

#[cfg(unix)]
#[test]
fn treemap_refuses_a_dangling_output_symlink() {
    let env = fixture();
    let target = env.root.join("missing.html");
    let output = env.root.join("tree.html");
    std::os::unix::fs::symlink(&target, &output).unwrap();

    let error = arkos::tree::write_tree_file(&env.conn, SNAPSHOT, &output, 2).unwrap_err();
    assert_eq!(error.exit(), Exit::Refused);
    assert_eq!(fs::read_link(&output).unwrap(), target);
    assert!(!target.exists());
}

#[test]
fn queries_require_a_complete_snapshot() {
    let env = fixture();
    let conn = db::open_read(&env.paths.db, 1000).unwrap().unwrap();
    let output = env.root.join("invalid.csv");
    for id in [2, 3, 4, 999] {
        let mut out = Vec::new();
        let error = write_csv(&conn, id, &export_options(), &mut out).unwrap_err();
        assert_eq!(error.exit(), Exit::Input);
        assert_eq!(Exit::Input.code(), 3);
        assert!(out.is_empty());
        assert!(matches!(
            export_csv_file(&conn, id, &export_options(), &output),
            Err(Error::Input(_))
        ));
        assert!(!output.exists());
        assert!(matches!(
            search_snapshot(&conn, id, &search_options("*")),
            Err(Error::Input(_))
        ));
        assert!(matches!(query_stats(&conn, id, 10), Err(Error::Input(_))));
        assert!(matches!(
            query_top_filtered(&conn, id, false, TopBy::Size, Some("txt"), 10),
            Err(Error::Input(_))
        ));
    }
}

#[test]
fn search_matches_names_and_full_paths_and_sorts_before_limiting() {
    let env = fixture();
    let conn = db::open_read(&env.paths.db, 1000).unwrap().unwrap();
    let reports = join_display("Root", "Reports");
    let other = join_display("Root", "Reports!");
    let mut opts = search_options("rEPORT?.tXt");
    let hits = search_snapshot(&conn, SNAPSHOT, &opts).unwrap();
    assert_eq!(
        hits.iter().map(|hit| hit.path.as_str()).collect::<Vec<_>>(),
        [
            join_display(&other, "Report2.txt"),
            join_display(&reports, "Report1.TXT"),
        ]
    );
    assert_eq!(hits[0].bytes, 80);
    assert_eq!(hits[0].files, None);
    assert_eq!(hits[0].ext.as_deref(), Some("txt"));
    assert_eq!(hits[0].mtime, Some(FINISHED - 30 * DAY));
    opts.limit = 1;
    assert_eq!(search_snapshot(&conn, SNAPSHOT, &opts).unwrap(), hits[..1]);
    opts.limit = 0;
    assert!(search_snapshot(&conn, SNAPSHOT, &opts).unwrap().is_empty());

    for pattern in [
        join_display("rOoT", "reports!"),
        join_display("rOoT", "reports!*"),
    ] {
        let hits = search_snapshot(&conn, SNAPSHOT, &search_options(&pattern)).unwrap();
        assert_eq!(
            hits.iter().map(|hit| hit.bytes).collect::<Vec<_>>(),
            [110, 80, 10]
        );
    }
    let hits = search_snapshot(&conn, SNAPSHOT, &search_options("ÉSUM")).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, join_display(&other, "Résumé.BIN"));
}

#[test]
fn search_filters_sizes_extensions_and_directories() {
    let env = fixture();
    let conn = db::open_read(&env.paths.db, 1000).unwrap().unwrap();
    let mut opts = SearchOptions {
        min_size: 80,
        max_size: Some(100),
        ext: Some(".TAR.GZ".into()),
        ..search_options("*")
    };
    let hits = search_snapshot(&conn, SNAPSHOT, &opts).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].bytes, 100);
    assert_eq!(hits[0].ext.as_deref(), Some("tar.gz"));

    opts.min_size = 30;
    opts.max_size = Some(30);
    opts.ext = Some("(none)".into());
    let hits = search_snapshot(&conn, SNAPSHOT, &opts).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].ext, None);

    let opts = SearchOptions {
        dirs: true,
        min_size: 200,
        max_size: Some(260),
        ..search_options("rEPORT*")
    };
    let hits = search_snapshot(&conn, SNAPSHOT, &opts).unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].path, join_display("Root", "Reports"));
    assert_eq!(hits[0].bytes, 260);
    assert_eq!(hits[0].files, Some(4));
    assert_eq!(hits[0].mtime, Some(FINISHED));
    assert_eq!(hits[0].ext, None);
    assert_eq!(hits[1].files, Some(3));

    for (min_size, max_size) in [(-1, None), (10, Some(9)), (0, Some(-1))] {
        let opts = SearchOptions {
            min_size,
            max_size,
            ..search_options("*")
        };
        assert!(matches!(
            search_snapshot(&conn, SNAPSHOT, &opts),
            Err(Error::Cli(_))
        ));
    }
}

#[test]
fn stats_rank_extensions_and_bucket_ages_at_snapshot_finish() {
    let env = fixture();
    let conn = db::open_read(&env.paths.db, 1000).unwrap().unwrap();
    let stats = query_stats(&conn, SNAPSHOT, 1).unwrap();
    assert_eq!(stats.snapshot_id, SNAPSHOT);
    assert_eq!(
        (stats.volume.as_str(), stats.root.as_str()),
        ("VOL", "Root")
    );
    assert_eq!(
        (stats.total_files, stats.total_dirs, stats.total_bytes),
        (7, 3, 460)
    );
    assert_eq!(
        stats
            .extensions
            .iter()
            .map(|g| (g.ext.as_str(), g.files, g.bytes))
            .collect::<Vec<_>>(),
        [("tar.gz", 2, 210), ("(none)", 1, 30)]
    );
    assert!((stats.extensions[0].share_pct - 210.0 / 460.0 * 100.0).abs() < 1e-10);
    assert!((stats.extensions[1].share_pct - 30.0 / 460.0 * 100.0).abs() < 1e-10);
    assert_eq!(
        stats
            .age_buckets
            .iter()
            .map(|b| (b.label.as_str(), b.files, b.bytes))
            .collect::<Vec<_>>(),
        [
            ("<7d", 1, 50),
            ("7-30d", 1, 80),
            ("30-90d", 1, 80),
            ("90-365d", 2, 210),
            (">1y", 1, 30),
            ("future", 1, 10)
        ]
    );
    let all = query_stats(&conn, SNAPSHOT, usize::MAX).unwrap();
    assert_eq!(
        all.extensions
            .iter()
            .map(|g| g.ext.as_str())
            .collect::<Vec<_>>(),
        ["tar.gz", "txt", "(none)", "bin"]
    );
    assert_eq!(
        query_stats(&conn, SNAPSHOT, 0).unwrap().extensions,
        all.extensions[2..3]
    );
}

#[test]
fn stats_handle_empty_and_zero_byte_snapshots_and_fall_back_to_start() {
    let env = fixture();
    let conn = db::open_read(&env.paths.db, 1000).unwrap().unwrap();
    let empty = query_stats(&conn, 5, 10).unwrap();
    assert_eq!(
        (empty.total_files, empty.total_dirs, empty.total_bytes),
        (0, 0, 0)
    );
    assert!(empty.extensions.is_empty());
    assert_eq!(empty.age_buckets.len(), 5);
    assert!(empty
        .age_buckets
        .iter()
        .all(|b| b.files == 0 && b.bytes == 0));

    env.conn.execute_batch(
        "UPDATE arkos_snapshots SET files = 1, dirs = 1, started_at = 100 WHERE id = 5;
         INSERT INTO arkos_dirs(id, snapshot_id, path, name, depth, files) VALUES (5, 5, 'Empty', 'Empty', 0, 1);
         INSERT INTO arkos_files(snapshot_id, dir_id, name, size, mtime) VALUES (5, 5, 'zero', 0, 101);",
    ).unwrap();
    let started = query_stats(&conn, 5, 10).unwrap();
    assert_eq!(started.extensions.len(), 1);
    assert_eq!(started.extensions[0].share_pct, 0.0);
    let future = started.age_buckets.last().unwrap();
    assert_eq!(
        (future.label.as_str(), future.files, future.bytes),
        ("future", 1, 0)
    );
}

#[test]
fn top_filtered_preserves_sorting_and_supports_extensionless_files() {
    let env = fixture();
    let conn = db::open_read(&env.paths.db, 1000).unwrap().unwrap();
    let unfiltered = query_top(&conn, SNAPSHOT, false, TopBy::Size, 3).unwrap();
    let same = query_top_filtered(&conn, SNAPSHOT, false, TopBy::Size, None, 3).unwrap();
    assert_eq!(
        serde_json::to_value(unfiltered).unwrap(),
        serde_json::to_value(same).unwrap()
    );

    let hits = query_top_filtered(&conn, SNAPSHOT, false, TopBy::Size, Some(".TAR.GZ"), 1).unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].path.ends_with("Backup.tar.gz"));
    assert_eq!(hits[0].bytes, 110);
    let hits = query_top_filtered(&conn, SNAPSHOT, false, TopBy::Mtime, Some("txt"), 2).unwrap();
    assert_eq!(hits.len(), 2);
    assert!(hits[0].path.ends_with("Report2.txt"));
    assert!(hits[1].path.ends_with("Report1.TXT"));
    let hits =
        query_top_filtered(&conn, SNAPSHOT, false, TopBy::Count, Some("(none)"), 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].path.ends_with("README"));
    assert_eq!(hits[0].ext, None);

    let dirs = query_top_filtered(&conn, SNAPSHOT, true, TopBy::Count, None, 1).unwrap();
    assert_eq!(dirs[0].files, Some(7));
    let error = query_top_filtered(&conn, SNAPSHOT, true, TopBy::Size, Some("txt"), 1).unwrap_err();
    assert!(matches!(error, Error::Cli(ref msg) if msg == "--ext cannot be combined with --dirs"));
}
