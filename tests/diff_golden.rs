//! Golden check: after a scripted set of changes, `diff` names the expected top five directories
//! in the expected order.

mod support;

use arkos::diff::{diff_snapshots, ChangeKind};
use std::path::Path;
use support::fixture::{at, Spec};
use support::Env;

const MIB: u64 = 1024 * 1024;

fn rel(path: &str, root: &Path) -> String {
    let p = Path::new(path);
    match p.strip_prefix(root) {
        Ok(r) if r.as_os_str().is_empty() => ".".to_owned(),
        Ok(r) => r
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/"),
        Err(_) => path.to_owned(),
    }
}

#[test]
fn diff_names_the_expected_top_five_directories() {
    let mut env = Env::new("golden");
    let tree = support::generated_tree(
        &env.root,
        Spec {
            files: 300,
            dirs: 40,
            depth: 4,
            seed: 7,
        },
    );

    // Known directories next to the generated `dNNNNN` ones.
    support::write_files(
        &tree,
        &[
            ("proj/cache/blob.bin", 5 * MIB),
            ("proj/media/keep.bin", MIB),
            ("old/archive.bin", 30 * MIB),
            ("logs/big.log", 10 * MIB),
        ],
    );
    let a = env.scan(&tree);
    support::write_files(
        &tree,
        &[
            ("proj/media/clip.bin", 40 * MIB),
            ("proj/cache/blob.bin", 25 * MIB),
            ("logs/big.log", 2 * MIB),
            ("fresh/new.bin", 6 * MIB),
        ],
    );
    std::fs::remove_file(at(&tree, "old/archive.bin")).unwrap();
    let b = env.scan(&tree);

    let report = diff_snapshots(&env.conn, a.snapshot_id, b.snapshot_id, 0, 1000).unwrap();
    let scan_root = Path::new(&a.root);
    let dirs: Vec<(String, i64)> = report
        .dirs
        .iter()
        .map(|d| (rel(&d.path, scan_root), d.delta_bytes))
        .collect();
    let expected = [
        ("proj", 60),
        ("proj/media", 40),
        ("old", -30),
        (".", 28),
        ("proj/cache", 20),
        ("logs", -8),
        ("fresh", 6),
    ];
    for (index, (path, delta)) in expected.into_iter().enumerate() {
        assert_eq!(dirs[index], (path.into(), delta * MIB as i64));
    }
    let fresh = report
        .dirs
        .iter()
        .find(|d| rel(&d.path, scan_root) == "fresh")
        .unwrap();
    assert_eq!(fresh.kind, ChangeKind::Added);
}
