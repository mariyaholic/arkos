#![cfg(feature = "panel")]
//! H2 gate (spec section 8): the panel opens a 1M-file snapshot in under 500 ms without loading
//! rows it does not show. Ignored by default because building the ledger takes a while; run with
//! `cargo test --release --features panel --test panel_open -- --ignored --nocapture`.

mod support;

use arkos::config::Config;
use arkos::heat::MapColor;
use arkos::panel::{navbar::Tab, Options, Panel};
use eframe::egui::{pos2, vec2, Context, RawInput, Rect};
use rusqlite::{params, Connection};
use std::time::Instant;
use support::Env;

const FANOUT: [i64; 4] = [50, 10, 10, 10];
const FILES_PER_LEAF: i64 = 20;
const OPEN_BUDGET_MS: u128 = 500;

/// One completed snapshot of 50,000 leaf folders with 20 files each (1,000,000 files, 55,561
/// folders, depth 4), with rolled-up folder sizes, written straight into the ledger.
fn build_ledger(conn: &mut Connection) -> (i64, i64) {
    let tx = conn.transaction().unwrap();
    tx.execute(
        "INSERT INTO arkos_snapshots(volume, root, mode, elevated, state, started_at, finished_at)
         VALUES ('V:', 'V:\\', 'walk', 0, 'complete', 1764000000, 1764000060)",
        [],
    )
    .unwrap();
    let snapshot = tx.last_insert_rowid();
    let exts = [
        "mp4", "jpg", "rs", "zip", "pdf", "dll", "flac", "bin", "txt", "png",
    ];
    let mut files = 0_i64;
    let mut dirs = 0_i64;
    {
        let mut dir = tx
            .prepare(
                "INSERT INTO arkos_dirs(snapshot_id, parent_id, path, name, depth, mtime)
                 VALUES (?1, ?2, ?3, ?4, ?5, 1764000000)",
            )
            .unwrap();
        let mut file = tx
            .prepare(
                "INSERT INTO arkos_files(snapshot_id, dir_id, name, size, mtime, ext)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )
            .unwrap();
        dir.execute(params![snapshot, None::<i64>, "V:\\", "V:\\", 0])
            .unwrap();
        dirs += 1;
        let mut level = vec![(tx.last_insert_rowid(), "V:".to_owned())];
        for (depth, fanout) in FANOUT.iter().enumerate() {
            let mut next = Vec::with_capacity(level.len() * *fanout as usize);
            for (parent, parent_path) in &level {
                for i in 0..*fanout {
                    let name = format!("d{depth}-{i:02}");
                    let path = format!("{parent_path}\\{name}");
                    dir.execute(params![snapshot, parent, path, name, depth as i64 + 1])
                        .unwrap();
                    dirs += 1;
                    next.push((tx.last_insert_rowid(), path));
                }
            }
            level = next;
        }
        for (n, (leaf, _)) in level.iter().enumerate() {
            for f in 0..FILES_PER_LEAF {
                let seed = n as i64 * FILES_PER_LEAF + f;
                let ext = exts[(seed % exts.len() as i64) as usize];
                let size = 1 + (seed * 7919) % 4_000_000;
                let mtime = 1764000000 - (seed * 104_729) % (4 * 365 * 86_400);
                file.execute(params![
                    snapshot,
                    leaf,
                    format!("f{f:02}.{ext}"),
                    size,
                    mtime,
                    ext
                ])
                .unwrap();
                files += 1;
            }
        }
    }
    // Roll sizes up, deepest level first.
    tx.execute(
        "UPDATE arkos_dirs SET
           bytes = (SELECT COALESCE(SUM(size), 0) FROM arkos_files f
                    WHERE f.snapshot_id = arkos_dirs.snapshot_id AND f.dir_id = arkos_dirs.id),
           files = (SELECT COUNT(*) FROM arkos_files f
                    WHERE f.snapshot_id = arkos_dirs.snapshot_id AND f.dir_id = arkos_dirs.id)
         WHERE snapshot_id = ?1 AND depth = 4",
        [snapshot],
    )
    .unwrap();
    for depth in (0..4).rev() {
        tx.execute(
            "UPDATE arkos_dirs SET
               bytes = (SELECT SUM(c.bytes) FROM arkos_dirs c WHERE c.parent_id = arkos_dirs.id),
               files = (SELECT SUM(c.files) FROM arkos_dirs c WHERE c.parent_id = arkos_dirs.id)
             WHERE snapshot_id = ?1 AND depth = ?2",
            params![snapshot, depth],
        )
        .unwrap();
    }
    tx.execute(
        "UPDATE arkos_snapshots SET files = ?2, dirs = ?3,
           bytes = (SELECT bytes FROM arkos_dirs WHERE snapshot_id = ?1 AND depth = 0)
         WHERE id = ?1",
        params![snapshot, files, dirs],
    )
    .unwrap();
    tx.commit().unwrap();
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); ANALYZE;")
        .unwrap();
    (snapshot, files)
}

fn frame(ctx: &Context, panel: &mut Panel) {
    let _ = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
            ..Default::default()
        },
        |ctx| {
            panel.show(ctx);
        },
    );
}

fn open_ms(env: &Env, snapshot: i64, tab: Tab, map_color: MapColor) -> u128 {
    let start = Instant::now();
    let mut panel = Panel::new(
        env.paths.clone(),
        Config::default(),
        Options {
            snapshot: Some(snapshot),
            tab,
            map_color,
            ..Default::default()
        },
    )
    .unwrap();
    let ctx = Context::default();
    frame(&ctx, &mut panel);
    start.elapsed().as_millis()
}

#[test]
#[ignore = "builds a 1M-file ledger; run with --release --ignored"]
fn panel_opens_a_1m_file_snapshot_under_500_ms() {
    let mut env = Env::new("panel-open-1m");
    let built = Instant::now();
    let (snapshot, files) = build_ledger(&mut env.conn);
    assert_eq!(files, 1_000_000);
    eprintln!("ledger built in {} ms", built.elapsed().as_millis());

    // The first open pays for opening the file; the gate is the median of three.
    let mut runs: Vec<u128> = (0..3)
        .map(|_| open_ms(&env, snapshot, Tab::Treemap, MapColor::Depth))
        .collect();
    runs.sort_unstable();
    eprintln!("panel open (treemap, depth colours): {runs:?} ms");
    assert!(
        runs[1] < OPEN_BUDGET_MS,
        "median open {} ms is over the {OPEN_BUDGET_MS} ms gate",
        runs[1]
    );

    // Age and type heat read every file row once, on demand; record the cost, no gate.
    let heat = open_ms(&env, snapshot, Tab::Treemap, MapColor::Age);
    eprintln!("panel open with age heat: {heat} ms");
    let stats = open_ms(&env, snapshot, Tab::Stats, MapColor::Depth);
    eprintln!("panel open on the Stats tab: {stats} ms");
}

#[test]
fn the_treemap_query_reads_folders_by_size_index_only() {
    let env = Env::new("panel-open-plan");
    env.conn
        .execute_batch("INSERT INTO arkos_snapshots(volume, root, mode, elevated, state, started_at) VALUES ('V:', 'V:\\', 'walk', 0, 'complete', 1)")
        .unwrap();
    let plan: Vec<String> = {
        let mut stmt = env
            .conn
            .prepare(&format!("EXPLAIN QUERY PLAN {}", arkos::panel::MAP_QUERY))
            .unwrap();
        stmt.query_map(params![1, 4, 2049], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    let text = plan.join("\n");
    assert!(!text.contains("arkos_files"), "{text}");
    assert!(
        text.contains("USING INDEX arkos_dirs_bytes"),
        "the treemap must walk folders in size order: {text}"
    );
}
