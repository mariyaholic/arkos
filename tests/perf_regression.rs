mod support;

use arkos::config::Config;
use arkos::diff::{diff_snapshots, ChangeKind::*};
use arkos::exit::Exit;
use arkos::logging::Logger;
use arkos::scan::{run_scan, ScanMode};
use std::cmp::Reverse;
use std::fs;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use support::fixture::{at, write_sparse};
use support::Env;

#[test]
fn writer_error_shuts_down_walk_workers() {
    let (done, finished) = mpsc::channel();
    let scan = thread::spawn(move || {
        let mut env = Env::new("walk-writer-error");
        let tree = env.root.join("tree");
        for i in 0..256 {
            write_sparse(&tree.join(format!("child-{i}/leaf/data")), 1).unwrap();
        }
        env.conn
            .execute_batch(
                "CREATE TEMP TRIGGER fail_walk BEFORE INSERT ON arkos_dirs
                 WHEN NEW.depth = 1
                 BEGIN SELECT RAISE(ABORT, 'injected walk writer error'); END;",
            )
            .unwrap();

        let err = run_scan(
            &mut env.conn,
            &env.paths,
            &Config::default(),
            &Logger::new(&env.paths.logs),
            &tree.to_string_lossy(),
            None,
            None,
            ScanMode::Walk,
            &[],
        )
        .unwrap_err();
        assert!(err.to_string().contains("injected walk writer error"));
        let outcome: (String, i64, i64) = env
            .conn
            .query_row(
                "SELECT state, (SELECT count(*) FROM arkos_dirs), (SELECT count(*) FROM arkos_files)
                 FROM arkos_snapshots",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(outcome, ("failed".into(), 0, 0));
        done.send(()).unwrap();
    });
    finished
        .recv_timeout(Duration::from_secs(10))
        .expect("walk did not finish after the writer error");
    scan.join().unwrap();
}

#[test]
fn diff_matches_files_even_when_directory_totals_are_equal() {
    let mut env = Env::new("diff-paired");
    let tree = env.root.join("tree");
    let write = |path, size| write_sparse(&at(&tree, path), size).unwrap();
    for (path, size) in [
        ("stable/old.bin", 10),
        ("stable/keep.bin", 3),
        ("removed/gone.bin", 20),
        ("grow/up.bin", 5),
        ("shrink/down.bin", 19),
        ("shrink/obsolete.bin", 2),
        ("shape", 12),
        ("untouched.bin", 7),
    ] {
        write(path, size);
    }
    fs::create_dir(at(&tree, "a-empty")).unwrap();
    let a = env.scan(&tree).snapshot_id;

    fs::remove_dir_all(at(&tree, "removed")).unwrap();
    fs::remove_dir(at(&tree, "a-empty")).unwrap();
    fs::create_dir(at(&tree, "z-empty")).unwrap();
    for path in ["stable/old.bin", "shrink/obsolete.bin", "shape"] {
        fs::remove_file(at(&tree, path)).unwrap();
    }
    for (path, size) in [
        ("stable/new.bin", 10),
        ("added/new.bin", 30),
        ("grow/up.bin", 29),
        ("grow/bonus.bin", 1),
        ("shrink/down.bin", 4),
        ("shape/child.bin", 12),
    ] {
        write(path, size);
    }
    let b = env.scan(&tree).snapshot_id;

    let report = diff_snapshots(&env.conn, a, b, 0, usize::MAX).unwrap();
    let path = |relative: &str| {
        if relative.is_empty() {
            tree.to_string_lossy().into_owned()
        } else {
            at(&tree, relative).to_string_lossy().into_owned()
        }
    };
    let dirs = report
        .dirs
        .into_iter()
        .map(|d| (d.path, d.kind, d.before_bytes, d.after_bytes, d.delta_files))
        .collect::<Vec<_>>();
    assert_eq!(
        dirs,
        [
            (path("added"), Added, 0, 30, 1),
            (path("grow"), Grown, 5, 30, 1),
            (path("removed"), Removed, 20, 0, -1),
            (path(""), Grown, 78, 96, 0),
            (path("shrink"), Shrunk, 21, 4, -1),
            (path("shape"), Added, 0, 12, 1),
            (path("a-empty"), Removed, 0, 0, 0),
            (path("z-empty"), Added, 0, 0, 0),
        ]
    );
    let files = report
        .files
        .into_iter()
        .map(|f| (f.path, f.kind, f.before_size, f.after_size))
        .collect::<Vec<_>>();
    assert_eq!(
        files,
        [
            (path("added/new.bin"), Added, 0, 30),
            (path("grow/up.bin"), Grown, 5, 29),
            (path("removed/gone.bin"), Removed, 20, 0),
            (path("shrink/down.bin"), Shrunk, 19, 4),
            (path("shape"), Removed, 12, 0),
            (path("shape/child.bin"), Added, 0, 12),
            (path("stable/new.bin"), Added, 0, 10),
            (path("stable/old.bin"), Removed, 10, 0),
            (path("shrink/obsolete.bin"), Removed, 2, 0),
            (path("grow/bonus.bin"), Added, 0, 1),
        ]
    );
    let thresholded = diff_snapshots(&env.conn, a, b, 12, usize::MAX).unwrap();
    assert_eq!(thresholded.dirs.len(), 6);
    assert_eq!(thresholded.files.len(), 6);

    let ranked = diff_snapshots(&env.conn, a, b, 12, 10).unwrap();
    assert_eq!(ranked.dirs.len(), 6);
    assert_eq!(ranked.dirs[5].path, path("shape"));
    assert_eq!(ranked.files.len(), 4);
}

#[test]
fn diff_top_k_matches_full_sort_at_every_cutoff() {
    let mut env = Env::new("diff-top-k");
    let tree = env.root.join("tree");
    let write = |path, size| write_sparse(&at(&tree, path), size).unwrap();
    for (path, size) in [("shape", 12), ("z-loss.bin", 12), ("shrink/small.bin", 8)] {
        write(path, size);
    }
    let a = env.scan(&tree).snapshot_id;

    fs::remove_file(at(&tree, "shape")).unwrap();
    fs::remove_file(at(&tree, "z-loss.bin")).unwrap();
    for (path, size) in [
        ("shape/child.bin", 12),
        ("a-gain.bin", 12),
        ("middle/big.bin", 24),
        ("shrink/small.bin", 6),
    ] {
        write(path, size);
    }
    let b = env.scan(&tree).snapshot_id;

    let full = diff_snapshots(&env.conn, a, b, 0, usize::MAX).unwrap();
    assert_eq!((full.dirs.len(), full.files.len()), (4, 6));
    let mut ranked = full
        .dirs
        .iter()
        .map(|d| (d.path.as_str(), d.delta_bytes, false))
        .chain(
            full.files
                .iter()
                .map(|f| (f.path.as_str(), f.delta_bytes, true)),
        )
        .collect::<Vec<_>>();
    ranked.sort_by_key(|&(path, delta, is_file)| (Reverse(delta.unsigned_abs()), path, is_file));

    for top in 0..=ranked.len() {
        let report = diff_snapshots(&env.conn, a, b, 0, top).unwrap();
        let (dirs, files): (Vec<_>, Vec<_>) = ranked[..top]
            .iter()
            .copied()
            .partition(|&(_, _, is_file)| !is_file);
        assert_eq!(
            report
                .dirs
                .iter()
                .map(|d| (d.path.as_str(), d.delta_bytes, false))
                .collect::<Vec<_>>(),
            dirs,
            "top = {top}"
        );
        assert_eq!(
            report
                .files
                .iter()
                .map(|f| (f.path.as_str(), f.delta_bytes, true))
                .collect::<Vec<_>>(),
            files,
            "top = {top}"
        );
    }
    assert_eq!(
        diff_snapshots(&env.conn, a, i64::MAX, 0, 0)
            .unwrap_err()
            .exit(),
        Exit::Input
    );
}

#[test]
fn walk_keeps_empty_dirs_and_applies_exact_and_glob_excludes() {
    let mut env = Env::new("walk-filters");
    let tree = env.root.clone();
    for (path, size) in [
        ("DropMe/nested/data", 1),
        ("scoped/only.bin", 2),
        ("only.bin", 3),
        ("skip.TMP", 4),
        ("payload.TAR.GZ", 5),
    ] {
        write_sparse(&at(&tree, path), size).unwrap();
    }
    fs::create_dir(at(&tree, "empty")).unwrap();

    let unfiltered = env.scan(&tree);
    assert_eq!(
        (
            unfiltered.dirs,
            unfiltered.files,
            unfiltered.bytes,
            unfiltered.skipped
        ),
        (5, 5, 15, 1)
    );

    let sep = std::path::MAIN_SEPARATOR;
    let patterns = [
        "dropm?".to_owned(),
        "*.tmp".to_owned(),
        format!("*{sep}scoped{sep}only.?in"),
    ];
    let filtered = env.scan_with(&tree, &patterns);
    assert_eq!(
        (
            filtered.dirs,
            filtered.files,
            filtered.bytes,
            filtered.skipped,
            filtered.denied
        ),
        (3, 2, 8, 4, 0)
    );
    let dirs: Vec<(String, i64, i64)> = env
        .conn
        .prepare("SELECT name, bytes, files FROM arkos_dirs WHERE snapshot_id = ?1 AND depth = 1 ORDER BY name")
        .unwrap()
        .query_map([filtered.snapshot_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(dirs, [("empty".into(), 0, 0), ("scoped".into(), 0, 0)]);
    let files = file_rows(&env, filtered.snapshot_id);
    assert_eq!(
        files,
        [
            ("only.bin".into(), 3, Some("bin".into())),
            ("payload.TAR.GZ".into(), 5, Some("tar.gz".into())),
        ]
    );
}

#[cfg(any(unix, windows))]
#[test]
fn walk_records_symlinks_as_zero_bytes_and_leaves_targets_out() {
    let mut env = Env::new("walk-links");
    let tree = env.root.join("tree");
    let outside = env.root.join("outside");
    fs::create_dir(&tree).unwrap();
    write_sparse(&outside.join("target.bin"), 99).unwrap();

    let links = [
        (outside.clone(), tree.join("dir-link"), true),
        (
            outside.join("target.bin"),
            tree.join("file-link.bin"),
            false,
        ),
        (outside.join("missing"), tree.join("dangling.bin"), false),
    ];
    for (target, link, is_dir) in links {
        #[cfg(unix)]
        {
            let _ = is_dir;
            std::os::unix::fs::symlink(target, link).unwrap();
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::{symlink_dir, symlink_file};
            let result = if is_dir {
                symlink_dir(target, link)
            } else {
                symlink_file(target, link)
            };
            if let Err(err) = result {
                if err.raw_os_error() == Some(1314) {
                    eprintln!("Windows requires symlink privileges for this fixture");
                    return;
                }
                panic!("{err}");
            }
        }
    }

    let report = env.scan(&tree);
    assert_eq!(
        (report.dirs, report.files, report.bytes, report.denied),
        (1, 3, 0, 0)
    );
    assert_eq!(
        file_rows(&env, report.snapshot_id),
        [
            ("dangling.bin".into(), 0, None),
            ("dir-link".into(), 0, None),
            ("file-link.bin".into(), 0, None),
        ]
    );
}

fn file_rows(env: &Env, snapshot: i64) -> Vec<(String, i64, Option<String>)> {
    env.conn
        .prepare("SELECT name, size, ext FROM arkos_files WHERE snapshot_id = ?1 ORDER BY name")
        .unwrap()
        .query_map([snapshot], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}
