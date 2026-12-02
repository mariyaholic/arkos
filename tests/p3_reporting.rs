mod support;

use arkos::db::retention::{plan_prune, prune_completed};
use arkos::fmt::SIZE_NOTE;
use arkos::tree::render_tree_html;
use support::{cli_scan, insert_snapshot as insert, json, rows, scalar, temp_dir, tree, Env};

#[test]
fn retention_keeps_n_per_volume_and_root() {
    let env = Env::new("retroot");
    let c = &env.conn;
    // Full-volume snapshots, oldest first, then three newer subtree scans of the same volume.
    let full: Vec<i64> = (1..=2)
        .map(|i| insert(c, "C:", "C:\\", "complete", 100 + i))
        .collect();
    let sub: Vec<i64> = (1..=3)
        .map(|i| insert(c, "C:", "C:\\Users", "complete", 200 + i))
        .collect();
    let running = insert(c, "C:", "C:\\Users", "running", 300);

    let plan = plan_prune(c, Some("C:"), 2).unwrap();
    let ids: Vec<i64> = plan.iter().map(|p| p.id).collect();
    // Only the oldest subtree snapshot goes; both full-volume snapshots survive.
    assert_eq!(ids, vec![sub[0]]);

    assert_eq!(prune_completed(c, None, 2).unwrap(), 1);
    for id in full.iter().chain(&sub[1..]).chain(&[running]) {
        let n: i64 = scalar(c, "SELECT count(*) FROM arkos_snapshots WHERE id=?", [id]);
        assert_eq!(n, 1, "snapshot {id} should remain");
    }
}

#[test]
fn failed_and_abandoned_rows_are_always_candidates() {
    let env = Env::new("retfail");
    let c = &env.conn;
    let old_failed = insert(c, "C:", "C:\\", "failed", 10);
    let old_abandoned = insert(c, "C:", "C:\\", "abandoned", 11);
    let _c1 = insert(c, "C:", "C:\\", "complete", 20);
    let _c2 = insert(c, "C:", "C:\\", "complete", 30);
    let new_failed = insert(c, "C:", "C:\\", "failed", 40);
    // A different root with a single failure and no completed snapshot is a candidate too.
    let lone_failed = insert(c, "C:", "C:\\Other", "failed", 5);

    let ids: Vec<i64> = plan_prune(c, None, 2)
        .unwrap()
        .iter()
        .map(|p| p.id)
        .collect();
    assert!(ids.contains(&old_failed));
    assert!(ids.contains(&old_abandoned));
    assert!(ids.contains(&new_failed));
    assert!(ids.contains(&lone_failed));
    assert_eq!(ids.len(), 4);
}

#[test]
fn html_report_carries_the_size_note() {
    let mut env = Env::new("note");
    let tree = tree(&env.root, &[("a.bin", 3)]);
    let s = env.scan(&tree);
    let html = render_tree_html(&env.conn, s.snapshot_id, 4).unwrap();
    assert!(html.contains(SIZE_NOTE), "note missing");
    assert!(html.contains("Hardlinked files may be counted more than once"));
    assert!(html.contains("allocated size may be smaller"));
}

#[test]
fn scan_text_prints_the_note_and_json_names_the_basis() {
    let root = temp_dir("note-cli");
    let home = root.join("home");
    let tree = tree(&root, &[("x.tar.gz", 5)]);
    let run = |extra: &[&str]| cli_scan(&home, &tree, extra);
    let text = String::from_utf8(run(&[]).stdout).unwrap();
    assert!(text.contains(&format!("note: {SIZE_NOTE}")), "{text}");
    assert_eq!(json(&run(&["--json"]))["size_basis"], "logical_per_name");
}

#[test]
fn scan_stores_compound_archive_extensions_whole() {
    let mut env = Env::new("ext");
    let tree = tree(
        &env.root,
        &[
            ("backup.tar.gz", 1),
            ("pack.TAR.ZST", 1),
            ("notes.txt", 1),
            (".tar.gz", 1),
        ],
    );
    let id = env.scan(&tree).snapshot_id;
    let rows: Vec<(String, Option<String>)> = rows(
        &env.conn,
        "SELECT name, ext FROM arkos_files WHERE snapshot_id=? ORDER BY name",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    );
    let ext = |n: &str| rows.iter().find(|r| r.0 == n).unwrap().1.clone();
    assert_eq!(ext("backup.tar.gz").as_deref(), Some("tar.gz"));
    assert_eq!(ext("pack.TAR.ZST").as_deref(), Some("tar.zst"));
    assert_eq!(ext("notes.txt").as_deref(), Some("txt"));
    assert_eq!(ext(".tar.gz").as_deref(), Some("gz"));
}
