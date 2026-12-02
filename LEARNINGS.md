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

## 2026-11-26: the first walk of a VHD on a USB hard disk was 40 to 90 times slower

- **Area:** data
- **Problem cluster:** one data folder shared by elevated and unelevated runs
- **Root cause:** cold metadata reads on a USB hard disk after the volume's cache is empty. The VHD file is on D:, an external USB hard disk (WD My Passport, HDD). A remount test (both VHDs detached at 22:08:04 and reattached at 22:09:04, fresh home on each volume) gave a first root walk of 58.8 s on V: (USB disk) and 1.4 s on W: (a copy of the same 34,654 files on a VHDX on the internal SSD); the second walk took 1.1 s on V: and 1.0 s on W:. The home is not the cause: a fresh home also took 55.7 s on its first scan (E1 run 1), and `V:\guard\home` (Administrators-owned ledger and lock, second hard link on the log, three snapshots) scanned in 1.03 s when run again (E6). The defensive ledger settings in `src/db/mod.rs` apply only to elevated runs (`src/cli.rs` line 373). Arkos code is not involved.
- **Rationale:** no fix is needed in Arkos. The finding changes how the Windows speed figures are read: all were taken on the USB disk, where a cold first walk of 34.6k files costs about 59 s. A rerun with the VHD on the internal SSD would separate disk cost from code cost.
- **Predicted vs observed:** predicted that ownership, the hard link or the elevated ledger settings would explain it, and that a fresh home would be fast on every run. Observed that a fresh home was slow on its first run, the guard home was fast on a repeat, and the remount reproduced the slow state on demand on the USB disk only. The morning's earlier wording ("suspect", medium confidence) is replaced by this result (high confidence). The 1.06 s fresh-home figure in the first report was not a clean control: that home already held two snapshots and ran about 100 s after a slow scan. A first remount attempt at 21:36 to 21:45 failed because its four scans did not start (exit `0xC0000142`) while the Claude Code session restarted.
- **Provenance:** hand test section 5, `docs/hand-tests/2026-11-windows.md`; each home's `logs\arkos.log` scan_complete line for E1 to E7 under `V:\probe\`; remount scans of 2026-11-26 22:09 to 22:10 under `%TEMP%\arkos-handtest\logs`; `src/db/mod.rs` (`open_with`), `src/scan/mod.rs` lines 208 to 230.

## 2026-11-26: some tests on Windows leave their fixture folders in %TEMP%

- **Area:** cli
- **Problem cluster:** test fixtures on Windows that are not deleted when the test ends
- **Root cause:** not yet found. The day's cargo test runs (morning, and the agent PR work) left 615 `arkos-test-*` folders in `%TEMP%`, 3.58 GB in all, created between 10:49 and 16:56; `arkos-test-18960-treemap-2` is an example at 0.22 GB each. Possible causes are a fixture that keeps a handle open or an ACL that blocks deletion; neither has been checked.
- **Rationale:** the folders were deleted at about 22:20 with Maria's yes. A separate check should list which tests leave folders behind (compare `%TEMP%` before and after each test binary) and then fix the drop path of the fixture.
- **Predicted vs observed:** predicted that test fixtures clean up after themselves, as on Linux. Observed 615 leftover folders after one day of runs.
- **Provenance:** hand test section 10, `docs/hand-tests/2026-11-windows.md`; folder count and size taken from `%TEMP%` before the cleanup.

## 2026-11-26: fix for the elevated folder pin (follow-up to the hand-test entry)

- **Area:** security
- **Problem cluster:** Windows sharing semantics that Wine and CI never exercised
- **Root cause:** the hand-test entry "the elevated folder pin does not stop a rename on NTFS" (mariyaholic/arkos#13) has the cause: `pin_dir` held only `FILE_READ_ATTRIBUTES`, and Windows leaves attribute-only handles out of sharing checks.
- **Rationale:** `pin_dir` now opens each folder with `FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES` and the same share mode. The pin test is no longer ignored, so `windows-latest` CI runs it on NTFS; it also creates, renames and deletes a log inside a pinned folder, which the share mode must still allow. Wine runs pass `--skip a_pinned_folder`.
- **Predicted vs observed:** predicted a one-line access-mask change. Observed exactly that: on this PC (Windows 11, `stable-x86_64-pc-windows-gnu`, unelevated) the pin test failed before the change with "a pinned folder was renamed" and passes after it, with the full suite green.
- **Provenance:** `src/elevated.rs` (`pin_dir`), `tests/elevated_windows.rs`, `docs/elevated-writes.md` D2; branch `fix/elevated-folder-pin`.

## 2026-11-26: the MFT reader counted NTFS metafiles under $Extend as late files and denied

- **Area:** data
- **Problem cluster:** a directory map built from the MFT that has no entry for system records
- **Root cause:** `$Extend` (MFT record 11) is not returned by the USN enumeration, but its children are: `$Quota`, `$ObjId`, `$Reparse`, `$UsnJrnl` and the `$RmMetadata` tree. Their parent FRN (`0xb00000000000b`: sequence 0xb, record 11) was missing from `dir_ids`, so `src/scan/usn.rs` counted `$RmMetadata` as an orphan directory and every file below it as a late file and as denied.
- **Rationale:** `is_extend_frn` compares the low 48 bits of an FRN with 11, because the high 16 bits are a sequence number. A directory whose parent is `$Extend` resolves to `Res::Excluded`, and a file whose parent is `$Extend` is dropped in phase 2, in both cases without a count. `late_files`, `orphan_dirs` and `denied` keep their meaning for directories created after phase 1 and for failed stats.
- **Predicted vs observed:** the hand-test log on the test VHD read `orphan_dirs=1 orphan_parent_frns=[0xb00000000000b] late_files=9` and `denied=12`. Of the 12, 2 were real stat failures under `System Volume Information`, so the fix is expected to leave `denied=2`, `orphan_dirs=0` and `late_files=0` on that volume. The unit test checks the counts on a fake source; the run on real NTFS (`cargo test --test mft_windows -- --include-ignored`, elevated) has not been done.
- **Provenance:** `docs/hand-tests/2026-11-windows.md` section 4; `src/scan/usn.rs` (`is_extend_frn`, tests `extend_is_matched_by_record_number_and_not_by_sequence` and `ntfs_metafiles_below_extend_are_skipped_without_counts`).

## 2026-12-02: Windows fixture directory leak came from Env::drop running before field drops

- **Area:** cli
- **Problem cluster:** test fixtures on Windows that remain in `%TEMP%` after tests finish (follow-up to the 2026-11-26 entry)
- **Root cause:** `tests/support/mod.rs::Env` implemented `Drop::drop` calling `fs::remove_dir_all(&self.root)` while `self.conn` was still open. Rust runs `Drop::drop` on a struct before dropping its fields, so Windows rejected directory removal because SQLite still held open handles on `shimatsu.sqlite`, and `let _ = ...` discarded the error. Separately, `tests/support/mod.rs::temp_dir` returned a bare `PathBuf` with no drop guard, and `src/schedule.rs` unit tests created raw temp folders without RAII cleanup.
- **Rationale:** wrap test temp directories in an RAII `TempDir` guard (`tests/support/mod.rs::TempDir` and `src/paths.rs::TempDir`), remove the custom `Drop` impl from `Env`, and declare `conn` before `root: TempDir` in `Env` so Rust drops the SQLite connection before deleting the folder.
- **Predicted vs observed:** predicted an open file handle or ACL inside one or two integration tests. Observed that every `Env`-backed integration test had the wrong drop order on Windows, plus every raw `temp_dir` caller lacked cleanup on drop. Running all three feature matrices (`default`, `--no-default-features`, `--features panel`) in fresh `TMPDIR`s now leaves zero temp folders (`LEFTOVERS=0`), and `env_removes_the_directory_after_closing_the_ledger` verifies cleanup even when a transaction was open.
- **Provenance:** `tests/support/mod.rs` (`TempDir`, `Env`), `src/paths.rs` (`TempDir`), `tests/panel_navbar.rs` (`env_removes_the_directory_after_closing_the_ledger`), commit `2271cb2` on `chore/arkos-release-polish`.

## 2026-12-02: schedule.json and update-state.json needed lock files and verbatim target paths

- **Area:** state-machines
- **Problem cluster:** unsynchronized JSON read-modify-write, Task Scheduler registration ordering, and volume GUID prefix stripping
- **Root cause:** `schedule::State` and `update::UpdateState` performed unlocked read-modify-write cycles where concurrent writers could drop each other's fields, and `State::load` swallowed read/parse errors as an empty state so a malformed file could be overwritten. `ScheduleAction::Install` and `ScheduleAction::Remove` called `schedule::install`/`schedule::remove` before locking or validating `schedule.json`, and `Install` passed `target.root` through `normalize_display_path`, stripping `\\?\` from `\\?\Volume{GUID}\Data` so a subsequent `schedule run` joined `Volume{GUID}\Data` under the volume root a second time.
- **Rationale:** add `State::try_update` (locking `schedule.json.lock`, loading and validating JSON before running fallible Task Scheduler operations, and saving only on success) and `UpdateState::update` (locking `update-state.json.lock`), register both lock sidecars in `elevated::check_fixed_files`, and store `target.root` verbatim in `Plan.path`.
- **Predicted vs observed:** predicted that adding `resolve_target` to `ScheduleAction::Install` and locking `State::update` would close the schedule findings. Post-fix re-verification (`gpt-6.2-astra` at `high` reasoning) caught both the `\\?\Volume{GUID}\` round-trip breakage from `normalize_display_path` and the `schedule::install`/`remove` ordering gap before `State::update`. Both are fixed and re-verified.
- **Provenance:** `src/schedule.rs` (`State::load`, `State::try_update`), `src/update.rs` (`UpdateState::update`), `src/cli.rs` (`ScheduleAction::Install`, `ScheduleAction::Remove`), `src/elevated.rs` (`check_fixed_files`), commits `71457df`, `37e7bc8`, and `e8e4472` on `chore/arkos-release-polish`.
