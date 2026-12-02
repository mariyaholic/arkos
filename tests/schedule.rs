//! Scheduled quiet snapshots: the run the task performs, and the verbs around it.

mod support;

use std::path::Path;
use std::process::Output;
use support::temp_dir;

fn arkos(home: &Path, args: &[&str], quiet_test: Option<&str>) -> Output {
    let mut cmd = support::cli(home);
    match quiet_test {
        Some(value) => cmd.env("ARKOS_QUIET_TEST", value),
        None => cmd.env_remove("ARKOS_QUIET_TEST"),
    }
    .args(args)
    .output()
    .unwrap()
}

fn text(out: &Output) -> String {
    format!("{}{}", support::stdout(out), support::stderr(out))
}

fn state(home: &Path) -> serde_json::Value {
    support::read_json(home.join("schedule.json"))
}

fn snapshots(home: &Path) -> Vec<(i64, Option<String>)> {
    let conn = rusqlite::Connection::open(home.join("shimatsu.sqlite")).unwrap();
    support::rows(
        &conn,
        "SELECT id, label FROM arkos_snapshots WHERE state = 'complete' ORDER BY id",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
}

#[test]
fn a_run_takes_a_labelled_snapshot_and_prunes_to_keep() {
    let root = temp_dir("schedule-run");
    let home = root.join("home");
    let tree = support::tree(&root, &[("a/f.bin", 4096)]);
    let volume = tree.to_string_lossy().into_owned();

    for _ in 0..3 {
        let out = arkos(
            &home,
            &["schedule", "run", "--volume", &volume, "--keep", "2"],
            None,
        );
        let text = text(&out);
        assert!(out.status.success(), "{text}");
        assert!(text.contains("snapshot="), "{text}");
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
    let status = text(&status);
    assert!(status.contains("last run: Scanned"), "{status}");
}

#[test]
fn battery_or_a_fullscreen_game_skips_the_run_without_scanning() {
    let root = temp_dir("schedule-skip");
    let home = root.join("home");
    let tree = support::tree(&root, &[]);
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
    let tree = support::tree(&root, &[("f", 1)]);
    let volume = tree.to_string_lossy().into_owned();
    let task_home_arg = task_home.to_string_lossy().into_owned();

    let args = [
        "schedule",
        "run",
        "--volume",
        &volume,
        "--home",
        &task_home_arg,
    ];
    let out = arkos(&shell_home, &args, None);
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
    let json = support::json(&status);
    for field in ["registered", "plan"] {
        assert_eq!(json[field], serde_json::Value::Null, "{field}");
    }

    let removed = arkos(&home, &["schedule", "remove"], None);
    assert!(removed.status.success());
    assert!(text(&removed).contains("no scheduled snapshot is installed"));
}

#[test]
fn bad_times_and_keep_values_are_refused() {
    let root = temp_dir("schedule-args");
    let home = root.join("home");
    for args in [
        ["schedule", "install", "--volume", "C:", "--at", "25:00"],
        ["schedule", "run", "--volume", "C:", "--keep", "0"],
    ] {
        let out = arkos(&home, &args, None);
        assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    }
}

#[test]
fn install_validates_target_paths_and_rejects_network_shares() {
    let root = temp_dir("schedule-target");
    let home = root.join("home");
    let tree = support::tree(&root, &[("file.txt", 4)]);
    let volume = tree.to_string_lossy().into_owned();
    for bad_path in ["missing", "file.txt"] {
        let out = arkos(
            &home,
            &[
                "schedule", "install", "--volume", &volume, "--path", bad_path,
            ],
            None,
        );
        assert_eq!(out.status.code(), Some(3), "{}", text(&out));
    }
    #[cfg(windows)]
    {
        let unc = arkos(
            &home,
            &[
                "schedule",
                "install",
                "--volume",
                "C:",
                "--path",
                r"\\server\share",
            ],
            None,
        );
        assert_eq!(unc.status.code(), Some(5), "{}", text(&unc));
        assert!(text(&unc).contains("network share"), "{}", text(&unc));
    }
}

#[test]
fn corrupt_schedule_state_blocks_updates_and_preserves_the_file() {
    use arkos::{exit::Error, schedule::State};
    let home = temp_dir("schedule-corrupt");
    let path = State::path(&home);
    let invalid = "{";
    support::write(&path, invalid);
    assert!(matches!(State::load(&home), Err(Error::Input(_))));
    let update = State::update::<()>(&home, |_| panic!("mutated corrupt schedule state"));
    assert!(matches!(update, Err(Error::Input(_))));
    let remove = arkos(&home, &["schedule", "remove"], None);
    assert_eq!(remove.status.code(), Some(3), "{}", text(&remove));
    assert_eq!(support::read_text(path), invalid);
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
