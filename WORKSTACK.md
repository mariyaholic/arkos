# WORKSTACK

## Threads
- **Arkos H1 roadmap** (PR mariyaholic/arkos#2, draft, branch `claude/upbeat-dijkstra-u4yyk4`)
  - From→To: claude.review → owner (Maria)
  - Done: 21 roadmap items, review fixes, state machines recorded (`docs/state-machines.md`) and 14 approved defects fixed; merged in PR mariyaholic/arkos#2
  - Next: elevated Windows run of `tests/mft_windows.rs` and `scripts/measure.ps1`; decide on the walk and DB-size misses (`docs/measurements.md`); decide the deferred items in `docs/state-machines.md` (SM-4, S-10 heartbeat)
  - Files: `docs/roadmap-h1.md`, `docs/architecture-h1.md`, `docs/state-machines.md`, `src/`, `tests/`, `.github/workflows/`
  - Verify: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` (Rust 1.100, also `--target x86_64-pc-windows-gnu`), `cargo test --all-targets`, `cargo test --no-default-features --all-targets`
  - Blockers: MFT reader never executed (needs elevated NTFS); walk 41k files/s on Linux vs 150k gate; DB 245 B/file vs 75 B gate needs a schema change

- **Arkos H1.1** (same branch)
  - From→To: claude.impl → claude.review (Opus)
  - Done: Q1 writer tuning (walk 35k to 80k files/s on Linux), Q2 lock identity check, Q3 heartbeat sidecar, Q4 `--experimental` MFT gate plus `scripts/compare-mft.ps1` and prerelease rule, Q5 placeholders and long-path test, Q6 `docs/schema-0002-plan.md`, deferred items updated
  - Next: review; Windows hand test of the MFT reader on a USB stick or VHD; owner decision on the 0002 migration number (DupliCut holds 0002 in spec section 4.2)
  - Files: `docs/h1-1.md`, `docs/schema-0002-plan.md`, `docs/measurements.md`, `docs/state-machines.md`, `src/lock.rs`, `src/scan/`, `src/db/mod.rs`, `scripts/`
  - Verify: the four checks above plus the Windows clippy target
  - Blockers: walk still under the 150k files/s floor; Windows-only code (identity check, placeholders, long-path test, compare-mft.ps1) is type-checked and unrun

- **Arkos H2 features, performance, and Windows installer** (branch `feat/features-perf-installer`)
  - From→To: gemini.impl → owner (Maria)
  - Done: added read-only `export` (RFC 4180 CSV), `search`, `stats`, and `top --ext`; optimized `walk` (DFS `WorkQueue`, `DirEntry::metadata`, single prepared statements), `diff` (linear join + bounded `BinaryHeap`, 707 ms to 196 ms on 100k files), and `rollup` (streaming pass, 50k batch); added Windows Inno Setup installer (`installer/arkos.iss`), winget templates, upgrade smoke test (`scripts/check-installed-upgrade.ps1`), upgraded `release.yml`, and WinHTTP + SHA-256 `arkos update`; fixed all 11 Implicit State-Machine Auditor findings and 5 post-fix re-verifier checks
  - Next: run Windows Actions CI and `scripts/check-installed-upgrade.ps1` on a Windows runner; tag a release to verify Inno Setup and winget packaging end to end
  - Files: `src/export.rs`, `src/search.rs`, `src/stats.rs`, `src/top.rs`, `src/diff.rs`, `src/rollup.rs`, `src/scan/walk.rs`, `src/scan/paths.rs`, `src/tree.rs`, `src/update.rs`, `src/config.rs`, `src/cli.rs`, `installer/arkos.iss`, `packaging/winget/`, `scripts/check-installed-upgrade.ps1`, `.github/workflows/release.yml`, `tests/`
  - Verify: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo clippy --target x86_64-pc-windows-gnu --all-targets -- -D warnings`, `cargo test --all-targets`, `cargo test --no-default-features --all-targets`, `cargo build --release --target x86_64-pc-windows-gnu`
  - Blockers: live Windows Inno Setup execution and WinHTTP network tests require a Windows runner

- **Arkos desktop panel (`--features panel`) and 44 px borderless navbar** (branch `feat/panel-borderless-navbar`)
  - From→To: gemini.impl → owner (Maria)
  - Done: added optional `panel = ["dep:eframe"]` feature with 44 px borderless top navbar (`12 px` padding, `20×20` embedded Arkos logo, `15 px` bright `"Arkos"`, `10 px` gap, `>= 32 px` tabs with `12×6` padding & `4 px` radius, drag spacer + double-click maximize/restore, `36×32` `—`/`□`/`×` controls with `F11` and `Ctrl+Q`, Uika Doloris dark & Sumimi light canon tokens, `560×400` min size, free edge resize, persisted `Compact`/`Standard`/`Wide`/`Maximized` presets, Windows `32×32` + `16×16` `WM_SETICON`, read-only Treemap/Search/Stats/Settings views, and 4 verified rendered screenshots)
  - Next: merged as PR mariyaholic/arkos#8; run interactive Windows test of `--features panel` for live `WM_SETICON` and borderless resize feel
  - Files: `Cargo.toml`, `assets/arkos-icon.svg`, `src/config.rs`, `src/probe.rs`, `src/lib.rs`, `src/cli.rs`, `src/panel/`, `tests/panel_navbar.rs`, `docs/screenshots/panel-*.png`
  - Verify: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo clippy --features panel --all-targets -- -D warnings`, `cargo clippy --target x86_64-pc-windows-gnu --all-targets -- -D warnings`, `cargo clippy --target x86_64-pc-windows-gnu --features panel --all-targets -- -D warnings`, `cargo test --all-targets`, `cargo test --features panel --all-targets`, `cargo test --no-default-features --all-targets`
  - Blockers: none

- **Arkos security review** (PR mariyaholic/arkos#3, merged; follow-up eframe upgrade on the same branch)
  - From→To: claude.review → owner (Maria)
  - Done: SQLite 3.54.1 (RUSTSEC-2026-0459), workflow secrets scoped and actions pinned, CI token read-only, compare-mft PATH fallback removed, atomic `--out`, bidi controls shown, elevated-run guard (`docs/elevated-writes.md`, option D, refuse); eframe 0.31 to 0.33.3 removes quick-xml 0.30 (RUSTSEC-2026-0194, -0195) from `--features panel`, with winit `wayland-dlopen` so a Linux panel build needs no Wayland headers
  - Next: owner merges the eframe PR; elevated hand test of the guard and the MFT reader on a USB stick or VHD; eframe 0.34 and later need Rust 1.92 or newer, above the crate's `rust-version` of 1.89
  - Files: `src/elevated.rs`, `src/db/mod.rs`, `src/tree.rs`, `src/lock.rs`, `.github/workflows/`, `scripts/compare-mft.ps1`, `tests/elevated_*.rs`, `tests/support/mod.rs`, `Cargo.toml`, `src/panel/mod.rs`, `tests/panel_navbar.rs`
  - Verify: the checks above plus `cargo audit`; after merging main (PRs mariyaholic/arkos#7, #8 and the H2 work) 149 tests pass with default and no default features, 161 with `--features panel`, clippy clean on Linux and `x86_64-pc-windows-gnu` with and without `panel`
  - Blockers: none for merge; a Linux panel run needs `libxkbcommon-x11` at run time (unchanged from 0.31); `a_pinned_folder_cannot_be_renamed_until_released` and the elevated scan test need real elevated NTFS

## Verification
- 2026-11-18, Windows build under Wine 11 (MinGW, `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine`): 91 of 92 tests pass, including `state_machines.rs` and `long_paths_windows.rs`. `case_only_rename_shows_as_one_removed_and_one_added` fails because Wine on a case-sensitive host does not apply a case-only rename (`ren Foo foo` leaves `Foo`); real NTFS is expected to pass. Wine has no NTFS volume, so `mft_windows.rs` stays unrun.
- 2026-11-19, GitHub Actions on PR mariyaholic/arkos#3 at `2175ccc`: `check (ubuntu-latest)` and `check (windows-latest)` green. First green Windows CI; the case-only rename test passes on real NTFS. Two runner-only failures came from the `RUNNER~1` short temp path and were fixed in the tests (`754d784`, `2175ccc`).
- 2026-11-22, Linux x86_64 + MinGW cross-build (`x86_64-pc-windows-gnu`): all 141 tests pass under default and `--no-default-features`, zero Clippy warnings on Linux and Windows GNU, Windows release binary links at 2.2 MB (`<= 8 MB` gate), `scripts/measure.sh` (100k files / 12k dirs) records `diff` at 196 ms and peak working set at 24.5 MB (`<= 60 MB` gate).
- 2026-11-22, `--features panel` verification: 153 tests pass (including `tests/panel_navbar.rs`), zero Clippy warnings on Linux and Windows GNU with and without `--features panel`, and all 4 live `xvfb-run` screenshots (`panel-{dark,light}-{standard,compact}.png`) visually verified.
- 2026-11-24, eframe 0.33.3 (`--features panel`): 149 tests pass with default and no default features, 161 with `panel`; clippy clean on Linux and `x86_64-pc-windows-gnu` with and without `panel`; `cargo audit` reports no vulnerabilities (5 unmaintained warnings). Four `xvfb-run` screenshots match the 0.31 ones in navbar, controls, tokens and treemap drawing; the committed screenshots are kept.
