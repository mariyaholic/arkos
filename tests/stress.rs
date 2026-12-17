//! Stress and adverse-process tests. The heavy tests are ignored by default; run them with
//! `cargo test --release --test stress -- --ignored --nocapture`.

mod support;

#[cfg(unix)]
use arkos::exit::Error;
#[cfg(unix)]
use arkos::paths::Paths;
use rusqlite::Connection;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
use support::fixture::{self, Spec};
use support::{arkos, cli, code, mkdir, scalar, temp_dir};

fn peak_rss(pid: u32) -> u64 {
    #[cfg(target_os = "linux")]
    {
        let Ok(status) = fs::read_to_string(format!("/proc/{pid}/status")) else {
            return 0;
        };
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmHWM:") {
                if let Some(kb) = rest
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse::<u64>().ok())
                {
                    return kb * 1024;
                }
            }
        }
        0
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        0
    }
}

fn run_measured(cmd: &mut Command) -> (Output, Duration, u64) {
    let start = Instant::now();
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let mut peak = 0;
    loop {
        peak = peak.max(peak_rss(pid));
        if child.try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let out = child.wait_with_output().unwrap();
    (out, start.elapsed(), peak)
}

fn timed_cli(home: &Path, args: &[&str], runs: usize) -> (f64, Output) {
    let mut times = Vec::new();
    let mut last = None;
    for _ in 0..runs {
        let start = Instant::now();
        let mut command = cli(home);
        command.args(args);
        let out = command.output().unwrap();
        times.push(start.elapsed().as_secs_f64() * 1000.0);
        last = Some(out);
    }
    times.sort_by(f64::total_cmp);
    (times[times.len() / 2], last.unwrap())
}

fn collect_files(root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, out);
        } else if out.len() < 500 {
            out.push(path);
        }
    }
}

#[cfg(unix)]
fn snapshot_state(conn: &Connection, id: i64) -> String {
    scalar(conn, "SELECT state FROM arkos_snapshots WHERE id = ?", [id])
}

#[cfg(unix)]
fn snapshot_rows(conn: &Connection, id: i64) -> (i64, i64) {
    (
        scalar(
            conn,
            "SELECT count(*) FROM arkos_dirs WHERE snapshot_id = ?",
            [id],
        ),
        scalar(
            conn,
            "SELECT count(*) FROM arkos_files WHERE snapshot_id = ?",
            [id],
        ),
    )
}

fn integrity(conn: &Connection) -> String {
    conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap()
}

fn latest_snapshot(conn: &Connection) -> i64 {
    scalar(
        conn,
        "SELECT id FROM arkos_snapshots ORDER BY id DESC LIMIT 1",
        [],
    )
}

/// Basic deterministic stress that runs in the normal suite.
#[test]
fn stress_small_tree_lifecycle_is_clean() {
    let root = temp_dir("stress-small");
    let tree = root.join("tree");
    mkdir(&tree);
    let manifest = fixture::generate(
        &tree,
        &Spec {
            files: 2000,
            dirs: 100,
            depth: 4,
            seed: 5,
        },
    )
    .unwrap();
    let home = root.join("home");
    let v = tree.to_string_lossy().into_owned();
    code(
        &arkos(&home, &["scan", "--volume", &v, "--mode", "walk", "--json"]),
        0,
    );
    let out = arkos(&home, &["list", "--json"]);
    let list = support::json(&out);
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["files"].as_i64().unwrap() as usize, manifest.files);
    let conn = Connection::open(home.join("shimatsu.sqlite")).unwrap();
    assert_eq!(integrity(&conn), "ok");
}

/// Heavy lifecycle stress with reported timings, memory, retention cycles and concurrency.
#[test]
#[ignore = "stress: run with --release --test stress -- --ignored --nocapture"]
fn stress_large_tree_scan_queries_prune_concurrency() {
    let root = temp_dir("stress-large");
    let tree = root.join("tree");
    mkdir(&tree);
    let spec = Spec {
        files: 15_000,
        dirs: 800,
        depth: 6,
        seed: 11,
    };
    let gen_start = Instant::now();
    let manifest = fixture::generate(&tree, &spec).unwrap();
    let gen_ms = gen_start.elapsed().as_secs_f64() * 1000.0;
    eprintln!(
        "STRESS fixture files={} dirs={} bytes={} hash={:016x} gen_ms={gen_ms:.1}",
        manifest.files, manifest.dirs, manifest.bytes, manifest.hash
    );
    let home = root.join("home");
    let v = tree.to_string_lossy().into_owned();

    let mut cmd = cli(&home);
    cmd.args(["scan", "--volume", &v, "--mode", "walk"]);
    let (out, wall, peak) = run_measured(&mut cmd);
    code(&out, 0);
    eprintln!(
        "STRESS scan1 wall_ms={:.1} peak_rss_mib={:.1} files_per_s={:.0}",
        wall.as_secs_f64() * 1000.0,
        peak as f64 / (1024.0 * 1024.0),
        manifest.files as f64 / wall.as_secs_f64()
    );

    // Mutate while a scan runs: modify, add and delete entries during the next scan.
    let mut files = Vec::new();
    collect_files(&tree, &mut files);
    assert!(files.len() > 50);
    let mut mid_scan = cli(&home);
    mid_scan.args([
        "scan",
        "--volume",
        &v,
        "--mode",
        "walk",
        "--label",
        "mid-mutate",
    ]);
    let child = mid_scan
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    for (i, path) in files.iter().take(20).enumerate() {
        let _ = fs::OpenOptions::new()
            .write(true)
            .open(path)
            .and_then(|f| f.set_len(100_000 + i as u64));
    }
    for path in files.iter().skip(20).take(10) {
        let _ = fs::remove_file(path);
    }
    for i in 0..20 {
        let _ = fs::write(tree.join(format!("stress-new-{i}.txt")), b"new");
    }
    let mid_out = child.wait_with_output().unwrap();
    code(&mid_out, 0);
    let conn = Connection::open(home.join("shimatsu.sqlite")).unwrap();
    assert_eq!(integrity(&conn), "ok");
    let complete: i64 = scalar(
        &conn,
        "SELECT count(*) FROM arkos_snapshots WHERE state = 'complete'",
        [],
    );
    assert!(complete >= 2);
    eprintln!("STRESS mid_scan_mutation snapshots_complete={complete}");

    // Query timings: median of 5 runs each (includes process startup).
    let sid = latest_snapshot(&conn).to_string();
    let queries: Vec<(&str, Vec<&str>)> = vec![
        ("list", vec!["list", "--json"]),
        (
            "search",
            vec!["search", "*.txt", "--snapshot", &sid, "--limit", "50"],
        ),
        ("top", vec!["top", "--snapshot", &sid, "--limit", "20"]),
        ("stats", vec!["stats", "--snapshot", &sid]),
        ("diff", vec!["diff", "1", &sid, "--top", "20"]),
    ];
    for (name, args) in &queries {
        let (ms, out) = timed_cli(&home, args, 5);
        assert!(out.status.success(), "{name}: {}", support::stderr(&out));
        eprintln!("STRESS query {name} median_ms={ms:.1}");
    }
    let mut tree_times = Vec::new();
    for run in 0..5 {
        let tree_out = root.join(format!("report-{run}.html"));
        let args = [
            "tree",
            "--snapshot",
            &sid,
            "--depth",
            "6",
            "--out",
            tree_out.to_str().unwrap(),
        ];
        let start = Instant::now();
        let out = arkos(&home, &args);
        tree_times.push(start.elapsed().as_secs_f64() * 1000.0);
        assert!(out.status.success(), "tree: {}", support::stderr(&out));
    }
    tree_times.sort_by(f64::total_cmp);
    eprintln!("STRESS query tree median_ms={:.1}", tree_times[2]);

    // Retention prune cycles: scan, dry-run, apply, verify.
    for cycle in 1..=3 {
        let mut scan = cli(&home);
        scan.args(["scan", "--volume", &v, "--mode", "walk"]);
        let out = scan.output().unwrap();
        code(&out, 0);
        let dry = arkos(
            &home,
            &[
                "prune",
                "--volume",
                &v,
                "--keep",
                "2",
                "--dry-run",
                "--json",
            ],
        );
        code(&dry, 0);
        let yes = arkos(
            &home,
            &["prune", "--volume", &v, "--keep", "2", "--yes", "--json"],
        );
        code(&yes, 0);
        let conn = Connection::open(home.join("shimatsu.sqlite")).unwrap();
        let remaining: i64 = scalar(
            &conn,
            "SELECT count(*) FROM arkos_snapshots WHERE state = 'complete' AND volume = ?1",
            [arkos::volumes::volume_key(&v).unwrap()],
        );
        assert!(remaining <= 2, "cycle {cycle}: {remaining} snapshots");
        assert_eq!(integrity(&conn), "ok");
        eprintln!("STRESS prune_cycle={cycle} remaining_complete={remaining}");
    }

    // Concurrent scans of different volumes must both finish.
    let tree2 = root.join("tree2");
    mkdir(&tree2);
    fixture::generate(
        &tree2,
        &Spec {
            files: 1500,
            dirs: 60,
            depth: 4,
            seed: 3,
        },
    )
    .unwrap();
    let home_diff = root.join("home-diff");
    let v2 = tree2.to_string_lossy().into_owned();
    let start = Instant::now();
    let results: Vec<Output> = std::thread::scope(|scope| {
        let a = scope.spawn(|| arkos(&home_diff, &["scan", "--volume", &v, "--mode", "walk"]));
        let b = scope.spawn(|| arkos(&home_diff, &["scan", "--volume", &v2, "--mode", "walk"]));
        vec![a.join().unwrap(), b.join().unwrap()]
    });
    for out in &results {
        code(out, 0);
    }
    let diff_wall = start.elapsed().as_secs_f64() * 1000.0;
    let conn_diff = Connection::open(home_diff.join("shimatsu.sqlite")).unwrap();
    assert_eq!(integrity(&conn_diff), "ok");
    eprintln!("STRESS concurrent_different_volumes both_exit=0 wall_ms={diff_wall:.1}");

    // Concurrent scans of the same volume must let one win and refuse the other with exit 6.
    let home_same = root.join("home-same");
    mkdir(&home_same);
    fs::write(home_same.join("arkos.toml"), b"busy_timeout_ms = 100\n").unwrap();
    let start = Instant::now();
    let same_results: Vec<Output> = std::thread::scope(|scope| {
        let a = scope.spawn(|| arkos(&home_same, &["scan", "--volume", &v, "--mode", "walk"]));
        let b = scope.spawn(|| arkos(&home_same, &["scan", "--volume", &v, "--mode", "walk"]));
        vec![a.join().unwrap(), b.join().unwrap()]
    });
    let same_wall = start.elapsed().as_secs_f64() * 1000.0;
    let mut codes: Vec<i32> = same_results
        .iter()
        .map(|o| o.status.code().unwrap_or(-1))
        .collect();
    codes.sort_unstable();
    assert_eq!(codes, [0, 6], "same-volume statuses");
    let conn_same = Connection::open(home_same.join("shimatsu.sqlite")).unwrap();
    assert_eq!(integrity(&conn_same), "ok");
    let complete_same: i64 = scalar(
        &conn_same,
        "SELECT count(*) FROM arkos_snapshots WHERE state = 'complete'",
        [],
    );
    assert_eq!(complete_same, 1);
    eprintln!("STRESS concurrent_same_volume statuses={codes:?} wall_ms={same_wall:.1}");

    // Read verbs must keep working while a scan holds its write transaction.
    let home_read = root.join("home-read");
    let mut scan = cli(&home_read);
    scan.args(["scan", "--volume", &v, "--mode", "walk"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = scan.spawn().unwrap();
    let mut reads = 0u32;
    let read_start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        let out = arkos(&home_read, &["list", "--json"]);
        assert!(out.status.success(), "{}", support::stderr(&out));
        let _ = support::json(&out);
        reads += 1;
        std::thread::sleep(Duration::from_millis(5));
    }
    let out = child.wait_with_output().unwrap();
    code(&out, 0);
    assert!(reads > 0);
    eprintln!(
        "STRESS concurrent_reads count={reads} while_scan_elapsed_ms={:.1}",
        read_start.elapsed().as_secs_f64() * 1000.0
    );

    let db_bytes = fs::metadata(home.join("shimatsu.sqlite")).unwrap().len();
    let conn = Connection::open(home.join("shimatsu.sqlite")).unwrap();
    assert_eq!(integrity(&conn), "ok");
    eprintln!("STRESS final db_bytes={db_bytes}");
}

#[cfg(unix)]
unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

#[cfg(unix)]
fn send_signal(pid: u32, sig: i32) {
    // SAFETY: kill only delivers a signal to the child process id we spawned.
    unsafe {
        kill(pid as i32, sig);
    }
}

#[cfg(unix)]
fn wait_for_running(db: &Path, timeout: Duration) -> bool {
    use rusqlite::OpenFlags;
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Ok(conn) = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY) {
            let _ = conn.busy_timeout(Duration::from_millis(50));
            if let Ok(n) = conn.query_row(
                "SELECT count(*) FROM arkos_snapshots WHERE state = 'running'",
                [],
                |r| r.get::<_, i64>(0),
            ) {
                if n > 0 {
                    return true;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

/// SIGINT rolls back the active batch and marks the snapshot failed; SIGKILL leaves a row that
/// the next scan abandons and cleans, and the ledger passes integrity_check after each restart.
#[cfg(unix)]
#[test]
#[ignore = "stress: run with --release --test stress -- --ignored --nocapture"]
fn stress_sigint_and_sigkill_mid_scan_recover() {
    let root = temp_dir("stress-signals");
    let tree = root.join("tree");
    mkdir(&tree);
    fixture::generate(
        &tree,
        &Spec {
            files: 55_000,
            dirs: 1_000,
            depth: 5,
            seed: 19,
        },
    )
    .unwrap();
    let home = root.join("home");
    let paths = Paths::from_home(&home);
    paths.ensure_dirs().unwrap();
    let v = tree.to_string_lossy().into_owned();

    // SIGINT: graceful abort, failed snapshot, no partial rows.
    let mut cmd = cli(&home);
    cmd.args(["scan", "--volume", &v, "--mode", "walk"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let child = cmd.spawn().unwrap();
    let pid = child.id();
    assert!(
        wait_for_running(&paths.db, Duration::from_secs(15)),
        "scan did not start"
    );
    let interrupt_at = Instant::now();
    send_signal(pid, 2);
    let out = child.wait_with_output().unwrap();
    let abort_ms = interrupt_at.elapsed().as_secs_f64() * 1000.0;
    let err = support::stderr(&out);
    assert_eq!(
        out.status.code(),
        Some(Error::Busy("x".into()).exit().code()),
        "{err}"
    );
    assert!(err.contains("scan interrupted"), "{err}");
    let conn = Connection::open(&paths.db).unwrap();
    let id = latest_snapshot(&conn);
    assert_eq!(snapshot_state(&conn, id), "failed");
    assert_eq!(snapshot_rows(&conn, id), (0, 0));
    assert_eq!(integrity(&conn), "ok");
    eprintln!(
        "STRESS sigint exit={:?} abort_ms={abort_ms:.1} state=failed partial_rows=0 integrity=ok",
        out.status.code()
    );

    // Restart works after the abort.
    let restart = arkos(&home, &["scan", "--volume", &v, "--mode", "walk"]);
    code(&restart, 0);
    let conn = Connection::open(&paths.db).unwrap();
    let id_ok = latest_snapshot(&conn);
    assert_eq!(snapshot_state(&conn, id_ok), "complete");
    assert!(snapshot_rows(&conn, id_ok).0 > 0);
    assert_eq!(integrity(&conn), "ok");

    // SIGKILL: the next scan sweeps the dead row, cleans partial rows and succeeds.
    let mut cmd = cli(&home);
    cmd.args(["scan", "--volume", &v, "--mode", "walk"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let child = cmd.spawn().unwrap();
    let pid = child.id();
    assert!(
        wait_for_running(&paths.db, Duration::from_secs(15)),
        "second scan did not start"
    );
    // Wait for at least one committed batch so the abandoned row has partial data to clean.
    let wait_partial = Instant::now();
    let mut partial = (0, 0);
    while wait_partial.elapsed() < Duration::from_secs(15) {
        if let Ok(conn) =
            Connection::open_with_flags(&paths.db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        {
            let _ = conn.busy_timeout(Duration::from_millis(50));
            if let Ok(rows) = conn.query_row(
                "SELECT
                   (SELECT count(*) FROM arkos_dirs WHERE snapshot_id = (SELECT id FROM arkos_snapshots WHERE state = 'running')),
                   (SELECT count(*) FROM arkos_files WHERE snapshot_id = (SELECT id FROM arkos_snapshots WHERE state = 'running'))",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            ) {
                partial = rows;
                if rows.0 > 0 {
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(partial.0 > 0, "scan did not commit a batch before SIGKILL");
    send_signal(pid, 9);
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.code().is_none(),
        "SIGKILL should terminate by signal"
    );
    let conn = Connection::open(&paths.db).unwrap();
    let killed_id = latest_snapshot(&conn);
    assert_eq!(snapshot_state(&conn, killed_id), "running");
    let partial = snapshot_rows(&conn, killed_id);
    assert!(partial.0 > 0, "expected partial rows after SIGKILL");
    drop(conn);

    let restart = arkos(&home, &["scan", "--volume", &v, "--mode", "walk"]);
    code(&restart, 0);
    let conn = Connection::open(&paths.db).unwrap();
    assert_eq!(snapshot_state(&conn, killed_id), "abandoned");
    assert_eq!(snapshot_rows(&conn, killed_id), (0, 0));
    assert!(snapshot_rows(&conn, latest_snapshot(&conn)).0 > 0);
    assert_eq!(integrity(&conn), "ok");
    eprintln!(
        "STRESS sigkill partial_rows_before_sweep={partial:?} after_sweep=(0, 0) state=abandoned integrity=ok"
    );
}
