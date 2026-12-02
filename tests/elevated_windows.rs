//! The elevated-run guard (`docs/elevated-writes.md`). The tests that call `enter_forced` run the
//! pinning and refusal code on any Windows token, including under Wine. The last test needs a real
//! elevated prompt and is ignored by default:
//!
//! `cargo test --test elevated_windows -- --ignored`
#![cfg(windows)]

mod support;

use arkos::elevated::{data_chain, enter, enter_forced};
use arkos::exit::Exit;
use arkos::paths::{PathEnvironment, Paths};
use arkos::volumes::is_elevated;
use std::fs;
use std::path::{Path, PathBuf};
use support::{exits, mkdir, temp_dir, write, TempDir};

struct Setup {
    paths: Paths,
    chain: Vec<PathBuf>,
    root: TempDir,
}

fn setup(name: &str) -> Setup {
    let dir = temp_dir(name);
    let home = dir.join("home");
    let paths = Paths::from_home(&home);
    let mut env = PathEnvironment {
        windows: true,
        vars: Default::default(),
    };
    env.vars.insert("ARKOS_HOME".into(), home.clone().into());
    let chain = data_chain(&paths, &env);
    Setup {
        paths,
        chain,
        root: dir,
    }
}

fn refuse(s: &Setup) -> String {
    exits(enter_forced(&s.paths, &s.chain), Exit::Refused).to_string()
}

/// Make `link` point at `target`: a junction through `mklink /J`, else a directory symlink.
fn redirect(link: &Path, target: &Path) {
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output();
    if matches!(&status, Ok(o) if o.status.success()) && link.exists() {
        return;
    }
    std::os::windows::fs::symlink_dir(target, link).expect("create a junction or symlink");
}

#[test]
fn guard_matches_the_token_when_not_forced() {
    let s = setup("elev-noop");
    let pinned = enter(&s.paths, &s.chain).unwrap();
    assert_eq!(pinned.is_active(), is_elevated());
}

#[test]
fn clean_chain_is_created_and_pinned() {
    let s = setup("elev-clean");
    let pinned = enter_forced(&s.paths, &s.chain).unwrap();
    assert!(pinned.is_active());
    assert_eq!(pinned.pinned_count(), s.chain.len());
    assert!(s.paths.locks.is_dir() && s.paths.logs.is_dir());
}

#[test]
fn junctions_at_logs_or_home_are_refused_and_named() {
    for field in ["logs", "home"] {
        let s = setup(field);
        let target = mkdir(s.root.join("elsewhere"));
        let link = if field == "logs" {
            mkdir(&s.paths.locks);
            &s.paths.logs
        } else {
            &s.paths.home
        };
        redirect(link, &target);
        let msg = refuse(&s);
        assert!(msg.contains(field), "{msg}");
        if field == "logs" {
            assert!(
                msg.contains("reparse point") || msg.contains("resolves to"),
                "{msg}"
            );
        }
    }
}

#[test]
fn hard_linked_files_are_refused_and_named() {
    let s = setup("elev-hardlink");
    s.paths.ensure_dirs().unwrap();
    let outside = s.root.join("outside.txt");
    write(&outside, b"x");
    let lock = arkos::lock::lock_path_for(&s.paths.locks, "C:");
    let log = s.paths.logs.join("arkos.log");
    for (path, label) in [
        (&log, "arkos.log"),
        (&lock, ".lock"),
        (&s.paths.db, "shimatsu.sqlite"),
    ] {
        fs::hard_link(&outside, path).unwrap();
        let msg = refuse(&s);
        assert!(msg.contains(label), "{msg}");
        if path == &log {
            assert!(msg.contains("hard link"), "{msg}");
        }
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn ordinary_files_pass() {
    let s = setup("elev-files");
    s.paths.ensure_dirs().unwrap();
    let lock = arkos::lock::lock_path_for(&s.paths.locks, "C:");
    for (path, bytes) in [
        (s.paths.logs.join("arkos.log"), &b"{}\n"[..]),
        (s.paths.logs.join("arkos.log.1"), &b"{}\n"[..]),
        (arkos::lock::heartbeat_path(&lock), &b"1 2"[..]),
        (lock, &b""[..]),
        (s.paths.db.clone(), &b""[..]),
    ] {
        write(path, bytes);
    }
    enter_forced(&s.paths, &s.chain).unwrap();
}

/// Needs real NTFS. Wine does not emulate share-mode blocking of directory renames, so a Wine run
/// fails here; pass `--skip a_pinned_folder` there.
#[test]
fn a_pinned_folder_cannot_be_renamed_until_released() {
    let s = setup("elev-pin");
    let pinned = enter_forced(&s.paths, &s.chain).unwrap();
    // Files inside a pinned folder can still be created, rotated and removed.
    let log = s.paths.logs.join("arkos.log");
    fs::write(&log, b"{}\n").unwrap();
    fs::rename(&log, s.paths.logs.join("arkos.log.1")).expect("rotate a log while pinned");
    fs::remove_file(s.paths.logs.join("arkos.log.1")).expect("delete a log while pinned");
    let moved = s.paths.home.join("logs-moved");
    for (from, to) in [
        (&s.paths.logs, &moved),
        (&s.paths.home, &s.root.join("home-moved")),
    ] {
        assert!(
            fs::rename(from, to).is_err(),
            "renamed pinned {}",
            from.display()
        );
    }
    drop(pinned);
    fs::rename(&s.paths.logs, &moved).expect("rename works once the pins are released");
}

#[test]
#[ignore = "needs an elevated prompt on Windows"]
fn elevated_scan_refuses_a_junction_and_a_hard_link() {
    if !is_elevated() {
        eprintln!("skipped: needs an elevated token");
        return;
    }
    let s = setup("elev-real");
    support::mkdir(&s.paths.locks);
    let tree = support::tree(&s.root, &[]);
    let target = support::mkdir(s.root.join("elsewhere"));
    let run = || support::cli_scan(&s.paths.home, &tree, &[]);
    redirect(&s.paths.logs, &target);
    support::code(&run(), 4);
    fs::remove_dir(&s.paths.logs).unwrap();
    fs::create_dir_all(&s.paths.logs).unwrap();
    let outside = s.root.join("outside.txt");
    fs::write(&outside, b"x").unwrap();
    fs::hard_link(&outside, s.paths.logs.join("arkos.log")).unwrap();
    support::code(&run(), 4);
}
