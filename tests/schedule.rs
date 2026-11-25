//! Scheduled quiet snapshots: the run the task performs, and the verbs around it.

mod support;

use std::path::Path;
use std::process::{Command, Output};
use support::temp_dir;

fn arkos(home: &Path, args: &[&str], quiet_test: Option<&str>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_arkos"));
    cmd.env("ARKOS_HOME", home).env_remove("ARKOS_QUIET_TEST");
    if let Some(value) = quiet_test {
        cmd.env("ARKOS_QUIET_TEST", value);
    }
    cmd.args(args).output().unwrap()
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn state(home: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(home.join("schedule.json")).unwrap()).unwrap()
}

fn snapshots(home: &Path) -> Vec<(i64, Option<String>)> {
    let conn = rusqlite::Connection::open(home.join("shimatsu.sqlite")).unwrap();
    let mut stmt = conn
        .prepare("SELECT id, label FROM arkos_snapshots WHERE state = 'complete' ORDER BY id")
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[test]
fn a_run_takes_a_labelled_snapshot_and_prunes_to_keep() {
    let root = temp_dir("schedule-run");
    let home = root.join("home");
    let tree = root.join("tree");
    std::fs::create_dir_all(tree.join("a")).unwrap();
    std::fs::write(tree.join("a/f.bin"), vec![0u8; 4096]).unwrap();
    let volume = tree.to_string_lossy().into_owned();

    for _ in 0..3 {
        let out = arkos(
            &home,
            &["schedule", "run", "--volume", &volume, "--keep", "2"],
            None,
        );
        assert!(out.status.success(), "{}", text(&out));
        assert!(text(&out).contains("snapshot="), "{}", text(&out));
    }
    let rows = snapshots(&home);
    assert_eq!(rows.len(), 2, "keep 2: {rows:?}");
    assert!(rows
        .iter()
        .all(|(_, label)| label.as_deref() == Some("scheduled")));
    let s = state(&home);
    assert_eq!(s["last_run"]["outcome"], "scanned");
    assert_eq!(s["last_run"]["snapshot"], rows[1].0);
    assert_eq!(s["last_run"]["pruned"], 1);
    assert_eq!(s["last_run"]["alerts"], 0);

    let status = arkos(&home, &["schedule", "status"], None);
    assert!(status.status.success());
    assert!(
        text(&status).contains("last run: Scanned"),
        "{}",
        text(&status)
    );
}

#[test]
fn battery_or_a_fullscreen_game_skips_the_run_without_scanning() {
    let root = temp_dir("schedule-skip");
    let home = root.join("home");
    let tree = root.join("tree");
    std::fs::create_dir_all(&tree).unwrap();
    let volume = tree.to_string_lossy().into_owned();

    for (probe, reason) in [
        ("battery", "on battery"),
        ("game", "a fullscreen game is running"),
        ("fullscreen", "a fullscreen app or presentation is running"),
    ] {
        let out = arkos(
            &home,
            &["schedule", "run", "--volume", &volume],
            Some(probe),
        );
        assert_eq!(out.status.code(), Some(0), "{}", text(&out));
        assert!(text(&out).contains(&format!("skipped: {reason}")));
        let s = state(&home);
        assert_eq!(s["last_run"]["outcome"], "skipped");
        assert_eq!(s["last_run"]["reason"], reason);
    }
    assert!(
        !home.join("shimatsu.sqlite").exists() || snapshots(&home).is_empty(),
        "a skipped run never scans"
    );
}

#[test]
fn the_run_uses_the_home_the_task_recorded() {
    let root = temp_dir("schedule-home");
    let shell_home = root.join("shell-home");
    let task_home = root.join("task-home");
    let tree = root.join("tree");
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join("f"), b"x").unwrap();
    let volume = tree.to_string_lossy().into_owned();
    let task_home_arg = task_home.to_string_lossy().into_owned();

    let out = arkos(
        &shell_home,
        &[
            "schedule",
            "run",
            "--volume",
            &volume,
            "--home",
            &task_home_arg,
        ],
        None,
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(snapshots(&task_home).len(), 1);
    assert!(!shell_home.join("shimatsu.sqlite").exists());
}

#[cfg(not(windows))]
#[test]
fn install_is_windows_only_and_status_says_so() {
    let root = temp_dir("schedule-install");
    let home = root.join("home");
    let out = arkos(&home, &["schedule", "install", "--volume", "/"], None);
    assert_eq!(out.status.code(), Some(5), "{}", text(&out));
    assert!(text(&out).contains("cron or a systemd timer"));

    let status = arkos(&home, &["schedule", "status", "--json"], None);
    assert!(status.status.success(), "{}", text(&status));
    let json: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(json["registered"], serde_json::Value::Null);
    assert_eq!(json["plan"], serde_json::Value::Null);

    let removed = arkos(&home, &["schedule", "remove"], None);
    assert!(removed.status.success());
    assert!(text(&removed).contains("no scheduled snapshot is installed"));
}

#[test]
fn bad_times_and_keep_values_are_refused() {
    let root = temp_dir("schedule-args");
    let home = root.join("home");
    let out = arkos(
        &home,
        &["schedule", "install", "--volume", "C:", "--at", "25:00"],
        None,
    );
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    let out = arkos(
        &home,
        &["schedule", "run", "--volume", "C:", "--keep", "0"],
        None,
    );
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
}

#[test]
fn the_uninstaller_removes_the_task_by_its_registered_name() {
    let iss = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/installer/arkos.iss"))
        .unwrap();
    let section = iss
        .split("[UninstallRun]")
        .nth(1)
        .expect("an [UninstallRun] section");
    let section = section.split("\n[").next().unwrap();
    let quoted = arkos::schedule::TASK_NAME.replace('"', "\"\"");
    assert!(
        section.contains(&format!("/Delete /TN \"\"{quoted}\"\" /F")),
        "{section}"
    );
}
