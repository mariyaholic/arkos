//! Growth alerts between two scans of the same root.

mod support;

use arkos::alerts::{growth_alerts, latest_pair, AlertOptions};
use std::path::Path;
use support::{cli_scan, code, json, stdout, write_files, Env};

const KIB: i64 = 1024;

fn opts(min_bytes: i64, min_percent: u32) -> AlertOptions {
    AlertOptions {
        min_bytes,
        min_percent,
        limit: 20,
    }
}

fn rel(path: &str, root: &Path) -> String {
    Path::new(path)
        .strip_prefix(root)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/")
}

#[test]
fn the_deepest_folder_that_explains_the_growth_alerts_not_its_ancestors() {
    let (mut env, tree) = Env::with_tree(
        "alerts-deep",
        &[("a/b/c/seed.bin", 1024), ("other/keep.bin", 64 * 1024)],
    );
    let first = env.scan(&tree).snapshot_id;
    write_files(&tree, &[("a/b/c/big.bin", 512 * 1024)]);
    let second = env.scan(&tree).snapshot_id;

    assert_eq!(
        latest_pair(&env.conn, None, None).unwrap(),
        Some((first, second))
    );
    let report = growth_alerts(&env.conn, first, second, opts(256 * KIB, 20)).unwrap();
    let paths: Vec<String> = report.alerts.iter().map(|a| rel(&a.path, &tree)).collect();
    assert_eq!(paths, vec!["a/b/c"], "{report:#?}");
    let alert = &report.alerts[0];
    assert_eq!((alert.delta_bytes, alert.delta_files), (512 * KIB, 1));
    assert!(alert.percent.unwrap() > 20.0);
}

#[test]
fn growth_spread_over_many_children_alerts_on_the_parent() {
    let (mut env, tree) = Env::with_tree("alerts-spread", &[("photos/seed.bin", 1024)]);
    let first = env.scan(&tree).snapshot_id;
    for i in 0..4 {
        write_files(&tree, &[(&format!("photos/day{i}/img.bin"), 100 * 1024)]);
    }
    let second = env.scan(&tree).snapshot_id;

    let report = growth_alerts(&env.conn, first, second, opts(256 * KIB, 20)).unwrap();
    let paths: Vec<String> = report.alerts.iter().map(|a| rel(&a.path, &tree)).collect();
    assert_eq!(paths, vec!["photos"], "no single day reaches 256 KiB");
}

#[test]
fn a_large_folder_that_grew_by_a_small_share_does_not_alert() {
    let (mut env, tree) = Env::with_tree("alerts-share", &[("games/base.bin", 2048 * 1024)]);
    let first = env.scan(&tree).snapshot_id;
    write_files(&tree, &[("games/patch.bin", 300 * 1024)]);
    let second = env.scan(&tree).snapshot_id;

    let strict = growth_alerts(&env.conn, first, second, opts(256 * KIB, 20)).unwrap();
    assert!(strict.alerts.is_empty(), "300 KiB on 2 MiB is about 15%");
    let size_only = growth_alerts(&env.conn, first, second, opts(256 * KIB, 0)).unwrap();
    assert_eq!(size_only.alerts.len(), 1);
}

#[test]
fn a_new_folder_alerts_without_a_percent() {
    let (mut env, tree) = Env::with_tree("alerts-new", &[("seed.bin", 1024)]);
    let first = env.scan(&tree).snapshot_id;
    write_files(&tree, &[("downloads/iso.bin", 400 * 1024)]);
    let second = env.scan(&tree).snapshot_id;

    let report = growth_alerts(&env.conn, first, second, opts(256 * KIB, 20)).unwrap();
    let new: Vec<_> = report
        .alerts
        .iter()
        .filter(|a| rel(&a.path, &tree) == "downloads")
        .collect();
    assert_eq!(new.len(), 1, "{report:#?}");
    assert_eq!((new[0].percent, new[0].before_bytes), (None, 0));
}

#[test]
fn the_limit_counts_what_it_leaves_out() {
    let (mut env, tree) = Env::with_tree("alerts-limit", &[("seed.bin", 1024)]);
    let first = env.scan(&tree).snapshot_id;
    for i in 0..3 {
        write_files(&tree, &[(&format!("d{i}/f.bin"), (300 + i) * 1024)]);
    }
    let second = env.scan(&tree).snapshot_id;
    let options = AlertOptions {
        limit: 2,
        ..opts(256 * KIB, 20)
    };
    let report = growth_alerts(&env.conn, first, second, options).unwrap();
    // No single folder holds half of the root's growth, so the root alerts too, and it is the
    // largest; then the largest of the three folders.
    let paths: Vec<String> = report.alerts.iter().map(|a| rel(&a.path, &tree)).collect();
    assert_eq!(paths, vec!["", "d2"], "{report:#?}");
    assert_eq!(report.more, 2);
}

#[test]
fn the_cli_lists_alerts_and_scan_mentions_them() {
    let (env, tree) = Env::with_tree("alerts-cli", &[("seed.bin", 1024)]);
    let home = &env.paths.home;
    support::write(
        &env.paths.config,
        "alert_min_bytes = 262144\nalert_min_percent = 20\n",
    );
    code(&env.run(&["alerts"]), 3);
    code(&cli_scan(home, &tree, &[]), 0);
    write_files(&tree, &[("cache/blob.bin", 512 * 1024)]);
    let scan = cli_scan(home, &tree, &[]);
    code(&scan, 0);
    let text = stdout(&scan);
    assert!(text.contains("growth: 1 folder(s)"), "{text}");
    assert!(text.contains("cache"), "{text}");

    let out = env.run(&["alerts", "--json"]);
    code(&out, 0);
    let json = json(&out);
    assert_eq!(json["alerts"].as_array().unwrap().len(), 1);
    assert_eq!(json["alerts"][0]["delta_bytes"], 512 * KIB);

    let strict = env.run(&["alerts", "--min-bytes", "1048576"]);
    assert!(stdout(&strict).contains("no folder grew past the thresholds"));
}
