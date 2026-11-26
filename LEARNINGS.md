<!-- encore:sim -->
# Learnings (Encore SIM Memory, ADR-0071)

New entries follow the Structured Incident Memory schema (`arXiv:2611.18856v1`):
`Area` (`skills|video|deploy|design|state-machines|delegation|cli|security|data`), `Problem cluster`, `Root cause`, `Rationale`, `Predicted vs observed`, and `Provenance`.


## 2026-11-24: quick-xml advisories in the panel build and the eframe upgrade

- **Area:** security
- **Problem cluster:** dependency advisories in an optional feature; build-time system libraries pulled in by default features
- **Root cause:** eframe 0.31 reached quick-xml 0.30 through `accesskit_unix` and zbus (RUSTSEC-2026-0194, -0195) in Linux builds with `--features panel`. After the upgrade, `accesskit_winit`'s default features turned on `winit/wayland` without `wayland-dlopen`, so `wayland-sys` looked for libwayland through pkg-config at build time.
- **Rationale:** eframe 0.33.3 is the newest release whose minimum Rust (1.88) fits the crate's `rust-version` of 1.89, and it drops quick-xml 0.30. An optional Linux-only `winit` entry with `wayland-dlopen` moves the libwayland lookup to run time, so a panel build needs no Wayland development files.
- **Predicted vs observed:** predicted a version bump plus egui API fixes. Observed four API renames, the `wayland-sys` build failure, and a panic at panel start under Xvfb because `libxkbcommon-x11.so` was missing. That library is a run-time need that 0.31 already had, and installing `libxkbcommon-x11-0` cleared it.
- **Provenance:** `cargo audit` after merging main into mariyaholic/arkos#3; fixed in mariyaholic/arkos#10 (`ca30ba0`); `cargo tree -e features -i winit` traced the Wayland feature.

## 2026-11-25: the shared ledger's user_version locked Arkos out after DupliCut migrated

- **Area:** data
- **Problem cluster:** one schema version counter shared by several writers
- **Root cause:** `PRAGMA user_version` is one counter for `shimatsu.sqlite`, and each member wrote its own migration number into it. Arkos refused any version above its own (1), so DupliCut's 0002 locked Arkos out; DupliCut's 0002 on a new file also set version 2 before any Arkos table existed.
- **Rationale:** read the counter as "highest suite migration applied", accept the numbers the spec 4.2 table assigns to other members (up to 4), and find each member's own tables by name instead of by version. The version is never lowered.
- **Predicted vs observed:** the owner's migration-number question looked like a naming choice for a future migration. Reading DupliCut's `src/db/mod.rs` showed the counter already broke Arkos today, before any new migration.
- **Provenance:** `tests/suite_ledger.rs`; `duplicut/src/db/mod.rs` (`KNOWN_MAX_VERSION = 2`); measure.ps1's MFT row also lacked `--experimental` since H1.1 Q4 and could never run.

## 2026-11-25: a scheduled console task cannot both stay hidden and see the user's fullscreen game

- **Area:** cli
- **Problem cluster:** background jobs on Windows; quiet checks that depend on the user's session
- **Root cause:** a Task Scheduler task that runs a console program in the user's session opens a console window, and a task that runs in session 0 (S4U, "whether the user is logged on or not") cannot see the user's screen, so `SHQueryUserNotificationState` cannot tell a fullscreen game from an idle desktop there.
- **Rationale:** run the task in the user's session (`InteractiveToken`, `LeastPrivilege`) and start `arkos.exe` through `conhost.exe --headless`, which gives it a console with no window. Status reads `schedule.json` instead of parsing `schtasks` output, which Windows localises. A scan stopped mid-run exits with code 6 and relies on the abandoned-row sweep for cleanup, so the scan code needs no cancel path.
- **Predicted vs observed:** predicted one `schtasks /Create /SC DAILY` line. Observed that the window, the session and the battery and idle conditions all need the task XML, which `schtasks /Create` only accepts as a file (written as UTF-16 with a BOM). Nothing here has run on real Windows yet; hand-test section 9 checks it.
- **Provenance:** `src/schedule.rs` (`task_xml`), `tests/schedule.rs`; spec section 8 H2 and the H3 kill ("no scan during a game, no scan on battery").

## 2026-11-26: the elevated folder pin does not stop a rename on NTFS

- **Area:** security
- **Problem cluster:** Windows sharing semantics that Wine and CI never exercised; a test ignored everywhere it could have run
- **Root cause:** `pin_dir` in `src/elevated.rs` opens each data folder with `FILE_READ_ATTRIBUTES` only and leaves out `FILE_SHARE_DELETE`. Windows leaves handles that hold only attribute access out of sharing checks, so the share mode has no effect and the folder can be renamed while the run holds it. The same file already says so about its check handle.
- **Rationale:** open the pin with a data access right as well (`FILE_LIST_DIRECTORY` with `FILE_READ_ATTRIBUTES`), so the share mode takes part in the check; keep `a_pinned_folder_cannot_be_renamed_until_released` as the gate and stop ignoring it on real Windows CI runners. The fix goes in its own PR.
- **Predicted vs observed:** the prompt expected the guard tests to pass on an elevated prompt. Observed 8 of 9 passing; the pin test fails elevated on the VHD and unelevated on C:, so elevation plays no part. The refusals at the start of a run (junction, hard link) work.
- **Provenance:** hand test section 5, `docs/hand-tests/2026-11-windows.md`; `tests/elevated_windows.rs:147`; the test was `#[ignore]` on Wine and on `windows-latest` CI.

## 2026-11-26: the hand-test prompt assumed a fixture size, a gh field and a scheduler behaviour that do not hold

- **Area:** cli
- **Problem cluster:** a test prompt written without a Windows machine; assumptions about other tools
- **Root cause:** three assumptions in `docs/prompts/windows-hand-test.md` did not hold. `gen_tree` sets sizes with `set_len`, which allocates clusters on NTFS, so the 100k fixture needs 7.3 GB and a 2 GB VHD cannot hold it. gh 2.101 has no `isLatest` field for `gh release view --json`. `RunOnlyIfIdle` also holds a run started with `schtasks /Run`, so the task sits in `Queued` and no snapshot appears in 15 seconds; and an exported task drops `<RunLevel>LeastPrivilege</RunLevel>` because it is the default.
- **Rationale:** workarounds used: a 16 GB expandable VHD on D:, `gh api repos/<owner>/<repo>/releases/latest` (404 means no latest release), the exported XML read as "no RunLevel means LeastPrivilege", and item 9.2 left for an idle machine. The prompt should be updated with each of these before the later session.
- **Predicted vs observed:** predicted the prompt would run as written apart from the interactive items. Observed four places where it needed a change on the spot, none of them in product code.
- **Provenance:** hand test sections 2, 3, 6 and 9, `docs/hand-tests/2026-11-windows.md`; `tests/support/fixture.rs` (`set_len`); `src/schedule.rs` (`task_xml`).

## 2026-11-26: an unelevated scan into an elevated-created home was 60 to 90 times slower

- **Area:** data
- **Problem cluster:** one data folder shared by elevated and unelevated runs
- **Root cause:** the home is not the cause. A fresh home also took 55.7 s on its first root scan (E1 run 1), and `V:\guard\home` (Administrators-owned ledger and lock, second hard link on the log, three snapshots) scanned in 1.03 s when run again (E6). A user-owned copy of it (E2) and a fresh home with a hard-linked log (E3) took 0.7 to 0.9 s. The copy's ledger is in WAL mode with the same page size and `user_version` as a fresh one, so no persistent setting differs. The defensive settings in `src/db/mod.rs` apply only to elevated runs (`src/cli.rs` line 373). The slow runs were the first root walk after a long gap. The VHD file is on D:, an external USB hard disk (WD My Passport, HDD), which reads cold metadata slowly and may spin down when idle. The morning's slow snapshots 2 and 3 were consecutive, 1,246 s apart, so the theory explains that pair only if 21 minutes let the disk idle or the cache be displaced (the stopped fixture cleanup had been deleting files on V:). Runs seconds to minutes apart were fast. The likely cause is cold volume metadata (possibly with Defender real-time protection), medium confidence. A plain recursive listing of V: took 9.5 s then 3.5 s after 10 idle minutes, and a scan then took 0.74 s, so the 55 s state was not reproduced on demand.
- **Rationale:** the experiments were unelevated only, as the task required. Ownership was excluded without changing it, because the guard home still has its Administrators owner and ran fast. Confirming the cold-volume cause needs an elevated dismount and remount of the VHD (or a reboot) and a timed root scan into a fresh home, with and without Defender real-time protection for V:.
- **Predicted vs observed:** predicted that ownership, the hard link or the elevated ledger settings would explain it, and that a fresh home would be fast on every run. Observed that a fresh home was slow on its first run and the guard home was fast on a repeat. The 1.06 s fresh-home figure in the first report was also not a clean control: that home already held two snapshots and ran about 100 s after a slow scan. Also expected that a slow run is followed by a fast one; the morning pair, 21 minutes apart, was slow twice. Every V: timing in the report was taken on a VHD on a USB hard disk, which the first report did not say.
- **Provenance:** hand test section 5, `docs/hand-tests/2026-11-windows.md`; each home's `logs\arkos.log` scan_complete line for E1 to E7 under `V:\probe\`; `src/db/mod.rs` (`open_with`), `src/scan/mod.rs` lines 208 to 230.
