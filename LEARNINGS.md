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
