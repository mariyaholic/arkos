# WORKSTACK

## Threads
- **Release polish, UI calibration, and implicit state hardening** (branch `chore/arkos-release-polish`)
  - From→To: gemini.impl → owner (Maria)
  - Done: resolved all four Windows hand-test panel findings (Snapshot row 32pt alignment, Growth alerts `path_width`, 0.0% extension-share track without gold fill, per-key `set_panel_theme`/`set_window_preset`); added treemap drill-down breadcrumbs, truncation notice, 120 ms color blend, and `SnapshotCache`; fixed the Windows `%TEMP%` fixture leak by declaring `conn` before RAII `TempDir` in `tests/support/mod.rs::Env`; fixed all 11 implicit state-machine audit findings plus schedule target GUID round-trip and locked `State::try_update` ordering (11/11 and ordering re-verified by `gpt-6.2-astra` at `high` reasoning); reduced Rust LOC from 18,896 to 16,736 (-2,160 / -11.4%; `src/` 13,377 to 11,462, -14.3%) while adding 8 regression tests
  - Next: run the Windows-only checks (`cargo clippy --target x86_64-pc-windows-gnu`, `cargo audit`, elevated NTFS and MSVC checks) and review `chore/arkos-release-polish` for merge
  - Files: `src/cli.rs`, `src/config.rs`, `src/db/mod.rs`, `src/db/retention.rs`, `src/elevated.rs`, `src/lock.rs`, `src/panel/mod.rs`, `src/panel/navbar.rs`, `src/paths.rs`, `src/scan/mod.rs`, `src/schedule.rs`, `src/update.rs`, `tests/panel_navbar.rs`, `tests/schedule.rs`, `tests/support/mod.rs`
  - Verify: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo clippy --features panel --all-targets -- -D warnings`, `cargo test --all-targets`, `cargo test --no-default-features --all-targets`, `cargo test --features panel --all-targets`
  - Blockers: Linux devbox lacks `x86_64-pc-windows-gnu` std/target cache, `cargo-audit`, `uika`, and real Windows NTFS/Task Scheduler hardware; those checks remain pending on Windows CI or Maria's PC

- **Arkos Windows hand test** (prompt `docs/prompts/windows-hand-test.md`)
  - From→To: claude.review → owner (Maria)
  - Done: 2026-11-26 run on Maria's PC (GNU toolchain, VHD V:): build and suites green, `v0.2.0-exp.1` published as prerelease with matching hashes, MFT reader matches the walk apart from expected gaps, guard refuses junction and hard link, alerts and the 1M-file panel gate pass (87 ms), task installs and removes; evening session with Maria: installer and uninstall pass, panel checklist items 1 to 11 pass with four findings, fullscreen skip and low I/O priority pass, slow first walk confirmed as cold metadata on the USB disk (remount test: 58.8 s on USB, 1.4 s on SSD); report `docs/hand-tests/2026-11-windows.md`
  - Next: the folder pin fix (mariyaholic/arkos#14, `d961687`) and the `$Extend` metafile fix (mariyaholic/arkos#15, `d4555e0`) are merged at Maria's request without a separate review, so their elevated NTFS tests come first; a separate PR for the panel findings (Snapshot row alignment, path truncation, 0 % bar, and preferences per data folder); a check of which tests leave `arkos-test-*` folders in `%TEMP%`; later session with Maria after reattaching the VHD: idle `schtasks /Run` (9.2), battery (9.4), mid-scan stop (9.5), the 100k-directory `measure.ps1` rerun, and the elevated NTFS tests for PRs #14 and #15; the prompt fixes (VHD size, `isLatest`, `RunLevel`, idle wait) are made in PR #13
  - Files: `docs/hand-tests/2026-11-windows.md`, `src/elevated.rs`, `docs/prompts/windows-hand-test.md`, `docs/measurements.md`
  - Verify: `cargo test --test elevated_windows -- --include-ignored` on real Windows; the report's later-session checklist
  - Blockers: items 9.2, 9.4 and 9.5 need Maria at the keyboard and the VHD reattached (V: is detached); the 100k-directory run needs an elevated prompt; no blocker from the slow first walk (cold metadata on the USB disk, not Arkos)

- **Walk throughput** (brief `docs/prompts/walk-speed-research.md`)
  - From→To: claude.review → research team (via Maria)
  - Done: 2026-11-25 baseline: 102k files/s at 12k directories, 31k at 100k, against a 150k floor; a bare `find` pass takes a quarter of the scan time, so the SQLite writer is the cost
  - Next: research team profiles and prototypes; Maria reviews the ranked report and branches
  - Files: `src/scan/walk.rs`, `src/rollup.rs`, `src/db/0001.sql`, `docs/measurements.md`
  - Verify: `scripts/measure.sh`, `scripts/measure.ps1`, `cargo test --release -- --ignored walk_throughput_on_100k`
  - Blockers: first Windows figure (2026-11-26, elevated, Defender on) is 13,401 files/s at 12k directories, an eighth of Linux, taken on a VHD on a USB hard disk, where a cold first walk of 34.6k files costs about 59 s (1.4 s on the internal SSD); the 100k-directory figure is pending

- **Schema 0002 layout and the suite ledger version**
  - From→To: claude.review → owner (Maria) and DupliCut
  - Done: owner decision 2026-11-25: the layout's migration takes the next free suite number, 0005 today; Arkos now accepts `user_version` up to 4 and creates its tables on a ledger another member started (`tests/suite_ledger.rs`); 32 MiB scan cache kept
  - Next: review and merge mariyaholic/duplicut#4 (DupliCut accepts versions up to 4, also fixes its Unix lock and path separator); 0005 code waits on the merge gate in `docs/schema-0002-plan.md` section 7 and on the walk research
  - Files: `src/db/mod.rs`, `docs/schema-0002-plan.md`, `docs/schema-contract.md`, `docs/h1-1.md`
  - Verify: `cargo test --test suite_ledger --test schema_contract --test contract`
  - Blockers: until duplicut#4 merges, a ledger that Haki or Mamoru moves past 2 locks DupliCut out; DupliCut has no CI

- **H2 features** (spec section 8: growth alerts, scheduled quiet snapshots, age and type heat, panel 1M-file gate)
  - From→To: claude.impl → claude.review
  - Done: `arkos alerts` and the scan's `growth:` line (`src/alerts.rs`); treemap colour by age or file type (`src/heat.rs`, `arkos panel --color`); `arkos schedule install|remove|status|run` (`src/schedule.rs`, uninstaller deletes the task); the 1M-file panel gate passes on Linux at 25 ms (`tests/panel_open.rs`); DupliCut reads snapshots (`duplicut/src/snapshot.rs`)
  - Next: review; the Windows hand test (sections 7 to 9) checks the task, the checks and the panel on real hardware; Haki has no repository yet, so its side of "consuming snapshots" waits
  - Files: `src/alerts.rs`, `src/heat.rs`, `src/schedule.rs`, `src/cli.rs`, `src/panel/mod.rs`, `installer/arkos.iss`, `tests/alerts.rs`, `tests/heat.rs`, `tests/schedule.rs`, `tests/panel_open.rs`, `docs/user-guide.md`
  - Verify: the checks below; `cargo test --release --features panel --test panel_open -- --ignored --nocapture`
  - Blockers: the mid-scan stop and the fullscreen check only run on Windows; CI covers them through `ARKOS_QUIET_TEST` in debug builds. Hand test 2026-11-26: install, task XML and remove pass; `schtasks /Run` stays `Queued` until the machine is idle 5 minutes; the panel gate passes on NTFS at 87 ms; the rest waits for the later session

Checks for every thread: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` (also
`--target x86_64-pc-windows-gnu` and `--features panel`), `cargo test --all-targets`,
`cargo test --no-default-features --all-targets`, `cargo test --features panel --all-targets`,
`cargo audit`.

## Verification
- 2026-11-18, Windows build under Wine 11 (MinGW, `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine`): 91 of 92 tests pass, including `state_machines.rs` and `long_paths_windows.rs`. `case_only_rename_shows_as_one_removed_and_one_added` fails because Wine on a case-sensitive host does not apply a case-only rename (`ren Foo foo` leaves `Foo`); real NTFS is expected to pass. Wine has no NTFS volume, so `mft_windows.rs` stays unrun.
- 2026-11-19, GitHub Actions on PR mariyaholic/arkos#3 at `2175ccc`: `check (ubuntu-latest)` and `check (windows-latest)` green. First green Windows CI; the case-only rename test passes on real NTFS. Two runner-only failures came from the `RUNNER~1` short temp path and were fixed in the tests (`754d784`, `2175ccc`).
- 2026-11-22, Linux x86_64 + MinGW cross-build (`x86_64-pc-windows-gnu`): all 141 tests pass under default and `--no-default-features`, zero Clippy warnings on Linux and Windows GNU, Windows release binary links at 2.2 MB (`<= 8 MB` gate), `scripts/measure.sh` (100k files / 12k dirs) records `diff` at 196 ms and peak working set at 24.5 MB (`<= 60 MB` gate).
- 2026-11-22, `--features panel` verification: 153 tests pass (including `tests/panel_navbar.rs`), zero Clippy warnings on Linux and Windows GNU with and without `--features panel`, and all 4 live `xvfb-run` screenshots (`panel-{dark,light}-{standard,compact}.png`) visually verified.
- 2026-11-24, eframe 0.33.3 (`--features panel`): 149 tests pass with default and no default features, 161 with `panel`; clippy clean on Linux and `x86_64-pc-windows-gnu` with and without `panel`; `cargo audit` reports no vulnerabilities (5 unmaintained warnings). Four `xvfb-run` screenshots match the 0.31 ones in navbar, controls, tokens and treemap drawing; the committed screenshots are kept.
- 2026-11-25, main at `33eb44a` plus this batch: 152 tests pass with default and no default features, 164 with `--features panel`; clippy clean; `cargo audit` reports nothing for the default build and 4 unmaintained warnings under `panel` (eframe's ttf-parser and zbus). `scripts/measure.sh` numbers are in `docs/measurements.md`.
- 2026-11-25, H2 batch (alerts, heat, schedule, panel gate) on top of `6b53783`: 177 tests pass with default and no default features, 190 with `--features panel`; clippy clean on Linux and `x86_64-pc-windows-gnu` with and without `panel`; `cargo audit` reports no vulnerabilities (4 unmaintained warnings under `panel`). The ignored 1M-file panel test opens the treemap in 25 ms (median of 3), age heat in 375 ms. `xvfb-run` screenshots of the Age and Video colours checked in dark and light themes.
- 2026-11-26, Windows 11 hand test on Maria's PC at `36bea45` (`x86_64-pc-windows-gnu`, no MSVC): 177 tests pass with default and no default features, 190 with `panel`; fmt and clippy clean; `v0.2.0-exp.1` release run green, hashes match. Ignored tests on real NTFS: `walk_matches_mft_on_the_same_tree` and `elevated_scan_refuses_a_junction_and_a_hard_link` pass, `a_pinned_folder_cannot_be_renamed_until_released` fails; `panel_opens_a_1m_file_snapshot_under_500_ms` passes at 87 ms. Report: `docs/hand-tests/2026-11-windows.md`.
- 2026-11-26, Windows 11 (`stable-x86_64-pc-windows-gnu`, unelevated), branch `fix/elevated-folder-pin`: the pin test failed on main with "a pinned folder was renamed" and passes with `FILE_LIST_DIRECTORY` added to the pin handle; `cargo test --all-targets` passes 178 tests (4 ignored), fmt and clippy clean. The pin test is no longer ignored.
- 2026-12-02, Linux x86_64 (`chore/arkos-release-polish` at `e8e4472`): `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo clippy --features panel --all-targets -- -D warnings` pass with zero warnings; `cargo test --all-targets` passes 178 tests (2 ignored), `cargo test --no-default-features --all-targets` passes 178 tests (2 ignored), and `cargo test --features panel --all-targets` passes 198 tests (3 ignored), each leaving 0 leftover temp folders in a fresh `TMPDIR`; live `xvfb-run` dark Stats and light Treemap screenshots visually checked; `gpt-6.2-astra` (`high`, read-only) re-verified all 11 audit findings, Task Scheduler ordering, UI calibration invariants, and `Env` drop order. Unrun in this Linux devbox: `--target x86_64-pc-windows-gnu`, `cargo audit`, `uika`, and real Windows NTFS/Task Scheduler tests.
