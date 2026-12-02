mod support;

use arkos::db::retention::{plan_prune, prune_completed};
use arkos::diff::diff_snapshots;
use arkos::scan::ScanMode;
use arkos::top::{query_top, TopBy};
use support::{
    arkos, cli_scan, code, insert_snapshot, json, scalar, scan, stderr, stdout, temp_dir, tree,
    write_files, Env,
};

#[test]
fn auto_mode_records_the_path_that_ran() {
    let mut env = Env::new("mode");
    let tree = tree(&env.root, &[("a", 1)]);
    let rep = scan(&mut env.conn, &env.paths, &tree, ScanMode::Auto, &[]).unwrap();
    let stored: String = scalar(
        &env.conn,
        "SELECT mode FROM arkos_snapshots WHERE id=?",
        [rep.snapshot_id],
    );
    assert_eq!(rep.mode, "walk");
    assert_eq!(stored, "walk");
}

#[test]
fn diff_top_is_one_ranked_list_across_dirs_and_files() {
    let mut env = Env::new("difftop");
    let tree = tree(
        &env.root,
        &[("a/f.bin", 10), ("b/f.bin", 10), ("c/f.bin", 10)],
    );
    let s1 = env.scan(&tree);
    write_files(
        &tree,
        &[("a/f.bin", 1000), ("b/f.bin", 2000), ("c/f.bin", 3000)],
    );
    let s2 = env.scan(&tree);
    let all = diff_snapshots(&env.conn, s1.snapshot_id, s2.snapshot_id, 0, 100).unwrap();
    assert!(all.dirs.len() + all.files.len() > 4);
    for top in [1usize, 3, 4] {
        let r = diff_snapshots(&env.conn, s1.snapshot_id, s2.snapshot_id, 0, top).unwrap();
        assert_eq!(r.dirs.len() + r.files.len(), top, "top={top}");
    }
    // The kept entries are the three largest absolute deltas of the full list.
    let deltas = |r: &arkos::diff::DiffReport| -> Vec<i64> {
        let mut v: Vec<i64> = r
            .dirs
            .iter()
            .map(|d| d.delta_bytes.abs())
            .chain(r.files.iter().map(|f| f.delta_bytes.abs()))
            .collect();
        v.sort_unstable_by(|a, b| b.cmp(a));
        v
    };
    let r = diff_snapshots(&env.conn, s1.snapshot_id, s2.snapshot_id, 0, 3).unwrap();
    assert_eq!(deltas(&r), deltas(&all)[..3].to_vec());
}

#[test]
fn file_paths_use_the_platform_separator() {
    let mut env = Env::new("sep");
    let tree = tree(&env.root, &[("sub/f.bin", 5)]);
    let s = env.scan(&tree);
    let items = query_top(&env.conn, s.snapshot_id, false, TopBy::Size, 5).unwrap();
    let expected = tree.join("sub").join("f.bin");
    assert_eq!(items[0].path, expected.to_string_lossy());
    if cfg!(unix) {
        assert!(!items[0].path.contains('\\'));
    }
}

#[test]
fn plan_matches_what_prune_deletes() {
    let env = Env::new("plan");
    for i in 1001..=1005 {
        insert_snapshot(&env.conn, "Z:", "Z:\\", "complete", i);
    }
    let plan = plan_prune(&env.conn, Some("Z:"), 2).unwrap();
    let ids: Vec<i64> = plan.iter().map(|c| c.id).collect();
    assert_eq!(ids.len(), 3);
    assert_eq!(prune_completed(&env.conn, Some("Z:"), 2).unwrap(), 3);
    for id in ids {
        let n: i64 = scalar(
            &env.conn,
            "SELECT count(*) FROM arkos_snapshots WHERE id=?",
            [id],
        );
        assert_eq!(n, 0);
    }
}

#[test]
fn prune_cli_dry_run_yes_and_neither() {
    let root = temp_dir("prune-cli");
    let home = root.join("home");
    let tree = tree(&root, &[("f", 1)]);
    for _ in 0..3 {
        code(&cli_scan(&home, &tree, &[]), 0);
    }
    let count = || {
        json(&arkos(&home, &["list", "--json"]))
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(count(), 3);

    let out = arkos(&home, &["prune", "--keep", "1", "--dry-run"]);
    code(&out, 0);
    assert!(stdout(&out).contains("would delete 2"));
    assert_eq!(count(), 3);

    let out = arkos(&home, &["prune", "--keep", "1"]);
    code(&out, 2);
    assert!(stdout(&out).contains("would delete 2"));
    assert!(stderr(&out).contains("--yes"));
    assert_eq!(count(), 3);

    let out = arkos(&home, &["prune", "--keep", "1", "--yes"]);
    code(&out, 0);
    assert_eq!(count(), 1);
}

#[test]
fn text_output_uses_human_sizes_and_json_keeps_raw_bytes() {
    let root = temp_dir("human");
    let home = root.join("home");
    let tree = tree(&root, &[("big.bin", 3 * 1024 * 1024)]);
    let out = cli_scan(&home, &tree, &[]);
    let text = stdout(&out);
    assert!(text.contains("size=3.0 MiB"), "{text}");
    assert!(!text.contains("3145728"));
    assert_eq!(
        json(&cli_scan(&home, &tree, &["--json"]))["bytes"],
        3 * 1024 * 1024
    );

    let out = arkos(&home, &["top", "--snapshot", "1"]);
    assert!(stdout(&out).contains("3.0 MiB"));
    let out = arkos(&home, &["top", "--snapshot", "1", "--json"]);
    assert_eq!(json(&out)[0]["bytes"], 3 * 1024 * 1024);
}

#[test]
fn mode_mft_needs_the_experimental_flag() {
    let env = Env::new("mftflag");
    let tree = tree(&env.root, &[]);
    let vol = tree.to_string_lossy().into_owned();

    let out = arkos(
        &env.paths.home,
        &["scan", "--volume", &vol, "--mode", "mft"],
    );
    code(&out, 2);
    let err = stderr(&out);
    assert!(err.contains("--experimental"), "{err}");
    // A refused flag combination must not create a snapshot.
    let list = arkos(&env.paths.home, &["list", "--json"]);
    assert_eq!(stdout(&list).trim(), "[]");

    // With the flag the request gets past the gate, prints the warning, and then fails for the
    // platform: this build cannot read the MFT here (exit 5, unsupported).
    let out = arkos(
        &env.paths.home,
        &["scan", "--volume", &vol, "--mode", "mft", "--experimental"],
    );
    let err = stderr(&out);
    assert!(err.contains("experimental and untested"), "{err}");
    if !cfg!(windows) {
        code(&out, 5);
    }
}

#[test]
fn scan_output_reports_placeholders() {
    let env = Env::new("placeholders");
    let tree = tree(&env.root, &[("a", 1)]);
    let vol = tree.to_string_lossy().into_owned();

    let json = arkos(&env.paths.home, &["scan", "--volume", &vol, "--json"]);
    let text = stdout(&json);
    assert!(text.contains("\"placeholders\": 0"), "{text}");
    let plain = arkos(&env.paths.home, &["scan", "--volume", &vol]);
    let text = stdout(&plain);
    assert!(text.contains("placeholders=0"), "{text}");
}
