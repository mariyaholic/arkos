//! Age and type heat for treemap tiles.

mod support;

use arkos::heat::{heat_map, MapColor, TypeGroup};
use std::fs::File;
use std::path::Path;
use std::time::{Duration, SystemTime};
use support::Env;

const DAY: u64 = 86_400;

fn write(path: &Path, bytes: usize, age_days: u64) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, vec![b'x'; bytes]).unwrap();
    let when = SystemTime::now() - Duration::from_secs(age_days * DAY);
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(when)
        .unwrap();
}

fn dirs(env: &Env, snapshot: i64) -> Vec<(i64, Option<i64>, String)> {
    let mut stmt = env
        .conn
        .prepare("SELECT id, parent_id, name FROM arkos_dirs WHERE snapshot_id = ?1 ORDER BY depth")
        .unwrap();
    stmt.query_map([snapshot], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[test]
fn heat_adds_files_up_the_mapped_tree() {
    let mut env = Env::new("heat-tree");
    let tree = env.root.join("tree");
    write(&tree.join("old/archive.zip"), 3000, 800);
    write(&tree.join("old/deep/notes.txt"), 1000, 800);
    write(&tree.join("new/clip.mp4"), 4000, 0);
    write(&tree.join("readme.md"), 100, 10);
    let report = env.scan(&tree);
    let id = report.snapshot_id;
    let rows = dirs(&env, id);
    let by_name = |name: &str| rows.iter().find(|r| r.2 == name).unwrap().0;

    // Every folder mapped.
    let all: Vec<_> = rows.iter().map(|r| (r.0, r.1)).collect();
    let heat = heat_map(&env.conn, id, &all).unwrap();
    let root = rows.iter().find(|r| r.1.is_none()).unwrap().0;
    assert_eq!(heat.cumulative[&root].bytes, 8100);
    assert_eq!(
        heat.own[&root].bytes, 100,
        "only readme.md sits in the root"
    );
    let old = &heat.cumulative[&by_name("old")];
    assert_eq!(old.bytes, 4000);
    let age = old.mean_age_days().unwrap();
    assert!((799.0..801.5).contains(&age), "{age}");
    assert!((old.share(TypeGroup::Archives) - 0.75).abs() < 1e-9);
    let new = &heat.cumulative[&by_name("new")];
    assert!(new.mean_age_days().unwrap() < 1.0);
    assert_eq!(MapColor::Type(TypeGroup::Video).heat(new), Some(1.0));
    assert!(MapColor::Age.heat(new).unwrap() > 0.9);
    assert!(MapColor::Age.heat(old).unwrap() < 0.1);

    // Only the root and `old` mapped: `deep` folds into `old`, `new` into the root.
    let some: Vec<_> = rows
        .iter()
        .filter(|r| r.1.is_none() || r.2 == "old")
        .map(|r| (r.0, r.1))
        .collect();
    let heat = heat_map(&env.conn, id, &some).unwrap();
    assert_eq!(heat.own[&by_name("old")].bytes, 4000);
    assert_eq!(heat.own[&root].bytes, 4100);
    assert_eq!(heat.cumulative[&root].bytes, 8100);
    assert!(!heat.cumulative.contains_key(&by_name("deep")));
}
