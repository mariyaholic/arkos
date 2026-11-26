# Windows hand test of 0.2.0-exp.1, 2026-11-26

Prompt: `docs/prompts/windows-hand-test.md`, run by claude (Opus 5.5) in Claude Code on Maria's PC.
Main at `36bea45`. Logs stayed on the machine under `%TEMP%\arkos-handtest\logs`.

Result marks: **pass**, **fail**, **later** (needs Maria at the keyboard; she asked for these to
be run in a later session), **blocked** (could not run, with the reason).

## Summary

- Build, the three test runs and the release build pass with the GNU toolchain.
- The prerelease published, its hashes match, and it is marked prerelease and not latest.
- The MFT reader matches the walk on the test VHD apart from the expected gaps.
- The elevated guard refuses a junction and a hard link with exit 4, but the folder pin does not
  stop a rename: `a_pinned_folder_cannot_be_renamed_until_released` fails on NTFS, elevated and
  unelevated. Cause and proposed fix are in section 5.
- An unelevated scan into a home that the elevated run created took 65 to 96 s, against 1 s
  later in the day. The same slowness hit a fresh home on its first run (56 s) and the guard home
  scanned in 1 s when run again, so owner, hard link and ledger settings are not the cause. It
  looks like a cold-volume effect on the first walk after a long gap (section 5).
- Walk throughput on Windows is 13,401 files/s at 12k directories, about an eighth of the Linux
  figure, and the MFT reader takes 40 s over about 120k files.
- Growth alerts work, and the 1M-file panel gate passes at 87 ms (median).
- The scheduled task installs unelevated with the expected XML and removes cleanly. `schtasks /Run`
  only queued it, because `RunOnlyIfIdle` holds runs on demand too.
- Not run yet: the installer, the panel checklist, Narrator, the fullscreen, battery and mid-scan
  checks, and the 100k-directory measurement (the 14:57 rerun did not start because the UAC prompt
  was cancelled at 14:59; it waits for the later session).

Needs a decision:

1. The folder pin fix (section 5) is in draft PR #14 and awaits review. Whether to chase the
   first-scan slowness (cold V: metadata, section 5) further, which needs an elevated dismount or
   a reboot, now or after the later session is open.
2. Whether the walk speed on Windows (section 6) changes the order of the walk research, and
   whether the MFT reader's per-file stat in phase 2 should be replaced before it leaves
   experimental. The Windows figures come from a VHD on a USB hard disk, so they include disk
   cost; a rerun with the VHD on the internal SSD would separate it.
3. Prompt fixes: the `isLatest` field, the 2 GB VHD, the exported `RunLevel` and the `schtasks /Run`
   wait (sections 2, 3 and 9). They are made in this PR, in `docs/prompts/windows-hand-test.md`.

## 0. Machine and tools

| Item | Value |
|---|---|
| Windows | Windows 11 Home Single Language, `[Environment]::OSVersion.Version` 10.0.26200.0 |
| CPU, RAM | Intel Core i5-10300H, 15.8 GB; a laptop with a battery |
| `rustc -V` | rustc 1.100.0 (0ef1bc386 2026-11-09) |
| `cargo -V` | cargo 1.100.0 (3acc79c0c 2026-11-05) |
| Toolchain | `stable-x86_64-pc-windows-gnu` (default), MinGW gcc at `D:\rust\mingw64` |
| `pwsh -v` | PowerShell 7.7.0 |
| git, gh | git 2.51.0.windows.1, gh 2.101.0 signed in as mariyaholic |

Deviations from the prompt, each agreed with Maria at the start of the run:

- **MSVC not used.** Visual Studio Build Tools are not installed, and Maria chose to run with the
  GNU toolchain rather than install them. The `stable-x86_64-pc-windows-msvc` toolchain is present
  but has no linker. Every local build and test below is `x86_64-pc-windows-gnu`; the published
  release binaries come from CI and are MSVC.
- **Elevation through UAC.** The Claude Code session was unelevated. Sections 3 to 6 ran as one
  script started with `Start-Process pwsh -Verb RunAs`; Maria approved the UAC prompt.
- **Interactive items later.** The installer and uninstall, the panel checklist, Narrator, the
  fullscreen and battery checks and watching for console windows wait for a session with Maria
  at the keyboard.
- **VHD size and place.** The VHD is 16 GB expandable at `D:\arkos-handtest\arkos-test.vhdx`, not
  2 GB under `%TEMP%`. `gen_tree` sets sizes with `set_len`, which allocates clusters on NTFS, so
  section 6's fixture holds 7.3 GB (`bytes=7330222411`) and cannot fit in 2 GB. C: had 25 GB free
  and D: 78 GB. D: is an external USB hard disk (WD My Passport, disk 1, HDD) and C: is the
  internal NVMe SSD (disk 0), so the VHD file sits on a spinning disk.

## 1. Build and the normal test suite: pass

All commands ran in an unelevated shell at `36bea45` with `ARKOS_HOME=%TEMP%\arkos-handtest\home`.

| Command | Exit | Result |
|---|---|---|
| `cargo --version` | 0 | cargo 1.100.0 |
| `cargo fmt --check` | 0 | no output |
| `cargo clippy --all-targets -- -D warnings` | 0 | no warnings |
| `cargo test --all-targets` | 0 | 177 passed, 0 failed, 5 ignored (26 binaries) |
| `cargo test --no-default-features --all-targets` | 0 | 177 passed, 0 failed, 5 ignored |
| `cargo test --features panel --all-targets` | 0 | 190 passed, 0 failed, 6 ignored |
| `cargo build --release` | 0 | `arkos.exe` 2,404,864 bytes |
| `.\target\release\arkos.exe --version` | 0 | `arkos 0.2.0-exp.1` |

The ignored tests are the two budget gates (`diff_100k_under_2s`, `walk_throughput_on_100k`), the
three Windows-only ones run in sections 4 and 5, and, with `panel`,
`panel_opens_a_1m_file_snapshot_under_500_ms` (section 8).

## 2. Prerelease: pass, install later

- Maria approved the tag. `git tag -a v0.2.0-exp.1 ... origin/main` and `git push origin
  v0.2.0-exp.1` succeeded.
- `release.yml` run 45749455185 succeeded in 3 m 6 s and published at 2026-11-26T03:34:25Z.
- `gh release download` fetched four files. Every hash matches `SHA256SUMS.txt`:

  | File | Bytes | SHA-256 |
  |---|---|---|
  | `arkos-0.2.0-exp.1-windows-x64-setup.exe` | 3,101,586 | `b1874697...4c762ce1c` match |
  | `arkos-0.2.0-exp.1-windows-x64.zip` | 1,331,205 | `5cf9f738...f03c05fd95` match |
  | `arkos.exe` | 2,662,912 | `cadfc03e...4f315955b` match |

- `gh release view v0.2.0-exp.1 --json isPrerelease` gives `true`, `isDraft` `false`. gh 2.101
  has no `isLatest` field, so the prompt's `--json isPrerelease,isLatest` fails with "Unknown JSON
  field". `gh api repos/mariyaholic/arkos/releases/latest` returns 404: the repository has no
  latest release, so this prerelease is not marked latest.
- The downloaded `arkos.exe --version` prints `arkos 0.2.0-exp.1`.
- **Later:** running the installer, `arkos --version`, `arkos probe` and `arkos paths` from the
  installed copy, and the uninstall checks (data folder kept, scheduled task gone).

## 3. Test volume: pass

`diskpart` created, attached, formatted (NTFS, label `ArkosTest`) and lettered V: in 41 s. The fill:

| Item | How | Check |
|---|---|---|
| 20,000 small files | 20 x 10 x 4 nested folders, 25 files each, 0 to 2 KiB of random bytes, under `V:\data\small` | 20,000 written |
| Hard link | 1 MiB `V:\data\links\original.bin` plus `hardlink.bin` | `fsutil hardlink list` shows both names |
| Alternate data stream | `V:\data\ads\host.txt`, 4 bytes, stream `extra` 262,144 bytes | `:$DATA=4 extra=262144` |
| Junction | `V:\data\junction-to-links` to `V:\data\links` | target `V:\data\links` |
| Long path | six 48-character segments under `V:\data\long`, file path 325 characters | created through `\\?\` |
| Names | `folder with spaces`, `café naïve résumé.txt`, `emoji 🎉📁.txt`, `Ångström ñandú.txt` | listed back intact |
| Denied folder | `V:\data\denied\inner\hidden.txt`, then `icacls /deny <user>:(OI)(CI)(RD)` | listing refused for the elevated token too |

The VHD stays attached for the later interactive items. Detach with `diskpart`: `select vdisk
file="D:\arkos-handtest\arkos-test.vhdx"`, then `detach vdisk`.

## 4. Experimental MFT reader: pass, two notes

Elevated, `ARKOS_HOME=V:\arkos-home`, `TMP=TEMP=V:\tmp`.

`cargo test --release --test mft_windows -- --ignored --nocapture`, exit 0:

```
running 1 test
test walk_matches_mft_on_the_same_tree ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.83s
```

No `skipped:` line, so the test ran with an elevated token on NTFS and compared all 400 files.

`pwsh -File scripts\compare-mft.ps1 -Root V:\ -Top 30`, exit 0:

```
mode            files         dirs              bytes     denied       ms
walk            20009         1039           25332611          2      220
mft             20009         1041           24284043         12     3310
mft-walk            0            2           -1048568

Files only in the walk (1 shown, top 30 by size):
           1048576  V:\data\links\original.bin

Files only in the MFT scan (1 shown, top 30 by size):
                 8  V:\data\denied\inner\hidden.txt

Folders only in the walk (0 shown, top 30 by size):

Folders only in the MFT scan (2 shown, top 30 by size):
                 8  V:\data\denied\inner
                 0  V:\System Volume Information\EfaSIDat
```

Gap analysis:

| Path | Side | Category |
|---|---|---|
| `V:\data\links\original.bin` | walk only | Hardlinks. The walk counts both names; the MFT reader keeps one name (`hardlink.bin`) and counts the file once. Accounts for -1,048,576 bytes. |
| `V:\data\denied\inner\hidden.txt` | MFT only | Folders the walk was denied. Accounts for +8 bytes. |
| `V:\data\denied\inner` | MFT only | Folders the walk was denied. |
| `V:\System Volume Information\EfaSIDat` | MFT only | Folders the walk was denied (the walk's `denied=2` is this folder and `V:\data\denied`). |

The byte difference, -1,048,568, is exactly the hard link minus `hidden.txt`. Nothing falls outside
the expected categories. The ADS, the junction, the long path and the accented and emoji names
show no gap: both readers size `host.txt` at 4 bytes and ignore the 256 KiB stream.

Notes (not failures):

1. **The MFT reader's `denied=12` overstates.** The log line below shows `orphan_dirs=1` with
   parent FRN `0xb000000000000b`, which is record 11, `$Extend`, and `late_files=9` although
   `records_phase1` equals `records_phase2` (21,072), so no files arrived between the phases. The
   9 are most likely the files under `$Extend` (`$Quota`, `$ObjId`, `$Reparse`, `$UsnJrnl` and the
   `$RmMetadata` tree), which sit below the orphan. `src/scan/usn.rs` counts any file whose parent
   is missing from `dir_ids` as a late file and as denied, so NTFS metafiles inflate both counters.
   The other 2 come from `src.stat(frn)` failing (line 525), most likely the two files in
   `System Volume Information`. Suggest: treat descendants of `$Extend` as metafiles (silent,
   like an excluded folder) and keep `late_files` for real late arrivals. The fix is in draft
   PR #15 and has not run on real NTFS.
2. **The MFT reader is 15 times slower than the walk here** (3,310 ms against 220 ms for 20k
   files), almost all in phase 2 (`phase2_ms=3181`), which opens each file by FRN to stat it.
   Section 6 shows the same at 100k files.

Scan log lines from `V:\arkos-home\logs\arkos.log`:

```
{"kind":"excluded_data_dir","message":"snapshot=1 path=V:\\arkos-home"}
{"kind":"scan_complete","message":"snapshot=1 volume=V: mode=walk files=20009 dirs=1039 bytes=25332611 denied=2 placeholders=0 scan_ms=220 rollup_ms=2"}
{"kind":"excluded_data_dir","message":"snapshot=2 path=V:\\arkos-home"}
{"kind":"scan_note","message":"snapshot=2 mft_diag usn_seen=0..5149440 usn_asked=0..max records_phase1=21072 records_phase2=21072 dirs=1041 orphan_dirs=1 orphan_parent_frns=[0xb00000000000b] late_files=9 phase1_ms=52 resolve_ms=1 dirs_ms=7 phase2_ms=3181 finalize_ms=18"}
{"kind":"scan_complete","message":"snapshot=2 volume=V: mode=mft files=20009 dirs=1041 bytes=24284043 denied=12 placeholders=0 scan_ms=3310 rollup_ms=7"}
```

USN range 0 to 5,149,440; 21,072 records in each phase; 1,041 directories; no Win32 error codes
were logged.

## 5. Elevated-run guard: fail (folder pin)

Elevated, `ARKOS_HOME=V:\arkos-home`, `TMP=TEMP=V:\tmp`.

`cargo test --test elevated_windows -- --include-ignored --nocapture`, exit 101: 8 passed, 1
failed.

```
thread 'a_pinned_folder_cannot_be_renamed_until_released' panicked at tests\elevated_windows.rs:147:5:
a pinned folder was renamed
test a_pinned_folder_cannot_be_renamed_until_released ... FAILED
test result: FAILED. 8 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.36s
```

`elevated_scan_refuses_a_junction_and_a_hard_link` passed with a real elevated token. The pin
test fails the same way from the unelevated session on C: (`cargo test --test elevated_windows
a_pinned_folder -- --ignored`, exit 101), so elevation plays no part. It was ignored in every
earlier run, Windows CI included, so this is its first run on NTFS.

Cause: `pin_dir` in `src/elevated.rs` (line 185) opens each folder with `FILE_READ_ATTRIBUTES`
only. Windows leaves handles that hold only attribute access out of sharing checks, so leaving out
`FILE_SHARE_DELETE` does not stop a rename or delete. The same file says so at line 300 for the
check handle ("Attribute-only access takes no part in sharing checks"). Suggested fix, for a
separate PR: open the pin with `FILE_LIST_DIRECTORY` (or `FILE_READ_DATA`, same bit) plus
`FILE_READ_ATTRIBUTES`, keep the share mode, and keep the test as the gate. The fix is in draft
PR #14. Until it merges, the refusals at the start of a run work, but the pin does not close the
window between the check and the writes that `docs/elevated-writes.md` describes.

`cargo test --test elevated_db -- --nocapture`, exit 0: 4 passed.

By hand, `ARKOS_HOME=V:\guard\home`:

| Step | Exit | Output |
|---|---|---|
| Fresh home, `scan --volume V: --mode walk` | 0 (expect 0) | `snapshot=1 volume=V: mode=walk dirs=1084 files=20031 size=29.1 MiB scan_ms=430`; `warning: 2 directories were not readable` |
| Junction at `logs` to `V:\guard\elsewhere` | 4 (expect 4) | `arkos: V:\guard\home\logs is a reparse point (junction or symbolic link); elevated runs refuse to write through one. Remove it, or run Arkos from a prompt that is not elevated` |
| `logs\arkos.log` hard-linked to `V:\guard\outside.txt` | 4 (expect 4) | `arkos: V:\guard\home\logs\arkos.log has 2 hard links; elevated runs refuse a file that is also reachable by another name` |
| Same home, unelevated, hard link still in place | 0 (expect 0) | `snapshot=2 volume=V: mode=walk dirs=2819 files=34481 size=1.1 GiB scan_ms=95863`; the log line went through the hard link into `V:\guard\outside.txt`, as an unelevated run is allowed to |

The guard leaves the ordinary unelevated run alone: **pass**. The volume by then also held what the
stopped section 6 run had left of its fixture, hence 34k files.

Finding: **the slowness does not come from the home.** The unelevated root scan of V: took
95,863 ms and 65,323 ms into `V:\guard\home`. Follow-up runs on 2026-11-26 evening, all unelevated
`scan --volume V: --mode walk` (about 34.6k files), each with its own `ARKOS_HOME`:

| Experiment | Home | Run | Wall ms | scan_ms | rollup_ms |
|---|---|---|---|---|---|
| E1 fresh home | `V:\probe\e1` | 1 | 58,700 | 55,726 | 12 |
| E1 | `V:\probe\e1` | 2 | 1,069 | 661 | 40 |
| E1 | `V:\probe\e1` | 3 | 1,350 | 871 | 12 |
| E2 user-owned copy of the guard home | `V:\probe\copy1` | 1 | 1,323 | 868 | 12 |
| E2 | `V:\probe\copy1` | 2 | 1,486 | 934 | 13 |
| E3 fresh home, log hard-linked | `V:\probe\e3` | 1 | 1,265 | 780 | 10 |
| E3 | `V:\probe\e3` | 2 | 1,025 | 728 | 12 |
| E6 the guard home itself | `V:\guard\home` | 1 | 1,816 | 1,033 | 48 |
| E7 fresh home, after 10 min idle and two plain listings | `V:\probe\e7` | 1 | 2,086 | 740 | 12 |

The first run into a brand-new home (E1 run 1) took 55,726 ms, as slow as the guard home. The
guard home, with its Administrators-owned ledger and lock, its second hard link and its three
snapshots, scanned in 1,033 ms when run again (E6). A user-owned copy of it (E2) and a fresh home
with a hard-linked log (E3) were also fast. So the owner, the hard link and an earlier snapshot do
not slow the scan. The ledger settings are the same as a fresh one: the copy is in WAL mode
(`journal_mode=wal`), `page_size` 4096, `auto_vacuum` 2, `user_version` 1, `freelist_count` 1. The
defensive settings (`SQLITE_DBCONFIG_DEFENSIVE`, `trusted_schema=OFF`, `quick_check`) are set per
connection in `src/db/mod.rs` and apply only when `elevated::enter` reports an active guard
(`src/cli.rs` line 373), so an unelevated run does not use them. The `V:\probe\home` run that took
1,063 ms had also run about 100 s after the slow guard run, and its home held two earlier
snapshots (of `V:\data` and `V:\tmp`), so it was not the clean fresh-home case described above.

Cause: the slow runs are the first root walk after a long gap (E1 run 1 came about 7 hours after
the previous run). That points at cold file-system metadata for V: (the volume's directory
entries not yet cached, possibly with Defender real-time protection checking opened files), not
at Arkos. The VHD file `D:\arkos-handtest\arkos-test.vhdx` is on D:, an external USB hard disk
(`Get-PhysicalDisk`: WD My Passport, MediaType HDD, BusType USB; disk 1). A spinning USB disk reads
cold metadata slowly at random and may spin down when idle, which fits a slow first walk. The
morning's two slow guard-home runs were consecutive: snapshot 2 at `at=1795667125` (95,863 ms) and
snapshot 3 at `at=1795668371` (65,323 ms), 1,246 s (about 21 minutes) apart. That contradicts a
rule that the run after a slow one is fast. The theory covers the pair only if 21 minutes was long
enough for the disk to idle or for the cache to be displaced (the stopped section 6 fixture
cleanup had been deleting files on V: earlier). Runs seconds to minutes apart were fast
(`V:\probe\home` about 100 s after snapshot 3, E1 runs 2 and 3, E6). A plain
`Get-ChildItem V:\ -Recurse -Force` after 10 idle minutes took 9,547 ms and 3,459 ms the second
time. Confidence is medium: the 10 minute gap did not reproduce the 55 s, and the cold state
cannot be forced without elevation or a reboot. No code path in the scan depends on the ledger's
owner or on an earlier snapshot: `scan_ms` covers the walk and its inserts (`src/scan/mod.rs`
lines 208 to 230), and the diff is a separate verb. No fix is proposed. To confirm, an elevated
step would dismount and remount the VHD (or reboot), then time one root scan into a fresh home and
into the guard home, and compare with Defender real-time protection off for the volume.

## 6. Budget measurement: 12k run done, 100k run pending

Elevated, `TMP=TEMP=V:\tmp`, `ARKOS_MFT_VOLUME=V:`, GNU release build.
`pwsh -File scripts\measure.ps1 -Files 100000 -Dirs 12000` printed its results; the run was then
stopped during the script's own fixture cleanup (`Remove-Item` over 112k entries), at Maria's
request, to free the machine. The `-Dirs 100000` run had not started. The rerun planned for 14:57
did not start, because the UAC prompt was cancelled at 14:59 and Maria was away. The column waits
for the later session.

| Row | Windows, 12k dirs | Windows, 100k dirs | Linux 2026-11-25, 12k dirs | Gate (spec section 6) |
|---|---|---|---|---|
| Fixture hash | `7246fc3c7d94762b` | pending | `7246fc3c7d94762b` | |
| Walk files/s | 13,401 | pending | 102,040 | at least 200,000 (fails under 150,000) |
| Scan wall ms | 7,462 | pending | 980 | |
| Rollup ms | 311 | pending | 41 | under 3,000 at 1M files |
| Peak working set | 30.5 MB (30,523,392 B) | pending | 27.8 MB | at most 60 MB |
| DB bytes per snapshot | 16.9 MB | pending | 18.7 MB | at most 75 MB per 1M files |
| Diff ms | 683 | pending | 122 | under 2,000 at 1M files |
| Tree ms | 168 | pending | 50 | under 4,000 at 100k dirs |
| Tree output bytes | 708,907 | pending | | under 40,000,000 |
| `list` cold ms | 80 | pending | | under 200 |
| Binary bytes | 2,404,864 (GNU) | | | at most 8,000,000 |
| MFT scan of all of V: ms | 40,492 | pending | not measurable | under 10,000 at 1M files |

Reading the numbers:

- The walk runs at 13,401 files/s, an eighth of the Linux figure on the same fixture and 11 times
  under the 150,000 floor. The run was elevated, so the guard pinned the data folders and opened
  the ledger in defensive mode, and Windows Defender real-time scanning was on; neither has been
  separated out yet. The walk research thread should get this figure.
- The MFT row scanned the whole VHD, about 121k files (the 100k fixture, section 3's 20k files and
  the ledgers), in 40.5 s. At that rate 1M files take more than 5 minutes against a 10 s gate.
  Section 4's log puts the time in phase 2 (`phase2_ms=3181` of 3,310 for 21k records), where
  each file is opened by FRN to read its size.
- Peak working set, DB bytes, rollup, diff, tree and `list` are inside their gates.
- The walk and MFT figures come from a VHD on a USB hard disk (section 0), so they mix disk cost
  with code cost. A rerun with the VHD on the internal SSD would separate them.

## 7. Desktop panel: later

All eleven checklist items need a person at the screen and wait for the later session. The panel
build itself passes (section 1), and the 1M-file open gate is in section 8.

## 8. Growth alerts and the 1M-file panel gate: pass

Growth alerts, unelevated, `ARKOS_HOME=V:\alerts\home`, `alert_min_bytes = 10485760`:

| Step | Exit | Output |
|---|---|---|
| First scan of `V:\alerts\tree` | 0 | `snapshot=1 ... dirs=2 files=1 size=6 B` |
| `fsutil file createnew ...\media\big.bin 52428800` | 0 | created |
| Second scan | 0 | `growth: 1 folder(s) grew past the alert thresholds since #1, largest +50.0 MiB at V:\alerts\tree\media (arkos alerts)` |
| `arkos alerts` | 0 | `growth #1 -> #2 (V: V:\alerts\tree), at least 10.0 MiB and 20%` then `+50.0 MiB     new  V:\alerts\tree\media` |
| `arkos alerts --json` | 0 | one alert: `path` `V:\alerts\tree\media`, `before_bytes` 0, `after_bytes` 52428800, `delta_files` 1, `percent` null, `more` 0 |

Panel open gate, unelevated, `TMP=TEMP=V:\tmp`:
`cargo test --release --features panel --test panel_open -- --ignored --nocapture`, exit 0
(release build with `panel` took 12 m 32 s).

| Row | Windows (NTFS VHD) | Linux 2026-11-25 | Gate |
|---|---|---|---|
| Ledger build (1M files) | 223,770 ms | | |
| Open on the treemap, depth colours | 87 ms median (76, 87, 159) | 25 ms | under 500 ms |
| Open with age heat | 1,322 ms | 375 ms | none |
| Open on the Stats tab | 1,402 ms | 340 ms | none |

The gate passes with a median of 87 ms. Age heat and Stats take about 3.5 to 4 times their Linux
times; both read every file row, and neither has a gate. Item 10 of the panel checklist (how long
the first switch to Age takes in a real window) waits for the later session.

## 9. Scheduled quiet snapshots: partly run, rest later

Unelevated, `ARKOS_HOME=V:\sched\home`.

`arkos schedule install --volume V: --path V:\alerts\tree --at 03:00 --keep 2`, exit 0:

```
installed task \mariyaholic\Arkos quiet snapshot : daily after 03:00, once the machine has been idle 5 minutes, on AC power
it scans V:\alerts\tree with the walk, unelevated, and keeps the newest 2 snapshot(s)
```

`arkos schedule status` before the run: registered, `plan: V:\alerts\tree Daily at 03:00, keep 2`,
`last run: never`.

| # | Item | Result |
|---|---|---|
| 1 | Install needs no elevation; task XML | **pass.** Install ran from an unelevated token without interaction and finished in 6 s. The exported XML has `InteractiveToken`, `DisallowStartIfOnBatteries`, `StopIfGoingOnBatteries`, `RunOnlyIfIdle` (5 min, wait 12 h), `ExecutionTimeLimit` 2 h, and the action `%SystemRoot%\System32\conhost.exe --headless D:\...\arkos.exe schedule run --volume V: --path V:\alerts\tree --keep 2 --home V:\sched\home`. It has no `RunLevel` element: `task_xml` writes `<RunLevel>LeastPrivilege</RunLevel>`, and Task Scheduler leaves the default out when it exports. The prompt's check should accept a missing `RunLevel`. Whether a UAC prompt appeared on screen was not watched. |
| 2 | `schtasks /Run` takes a snapshot | **blocked.** `schtasks /Run` printed `SUCCESS`, but the task went to `Status: Queued` with `Last Result: 0`, no `arkos.exe` process appeared in 15 s of sampling, `schedule status` still said `last run: never`, and `arkos list` was empty. `RunOnlyIfIdle` also applies to a run on demand, so the task waits for 5 idle minutes; the machine was in use. The prompt's 15-second wait cannot work while that condition is set. Rerun with the PC left idle for 5 minutes, or use `arkos schedule run` for the scan itself. The console-window check needs someone watching. |
| 3 | Fullscreen skip | **later** (needs a game or a slideshow) |
| 4 | Battery skip | **later** (this is a laptop; needs unplugging) |
| 5 | Mid-scan stop on `C:\Windows` | **later** (needs a game) |
| 6 | Low I/O priority in Task Manager | **later** (needs the task to run, item 2) |
| 7 | `schedule remove`, then `schtasks /Query` fails | **pass.** `removed task \mariyaholic\Arkos quiet snapshot; its snapshots stay`; the query then exits 1 with `ERROR: The system cannot find the path specified.` The task was not reinstalled: the uninstall check it serves is in the later session, and a 03:00 task pointing at a VHD that may be detached would only fail. |

## Later session checklist

With Maria at the keyboard and V: attached:

1. Section 2: run the installer, record `arkos --version`, `arkos probe`, `arkos paths`; at the
   end, reinstall the task (section 9 item 7), uninstall, and check the data folder is kept and
   the task is gone.
2. Section 7: the eleven panel items.
3. Section 9: items 2 to 6, leaving the PC idle 5 minutes for item 2.
4. Section 6: `pwsh -File scripts\measure.ps1 -Files 100000 -Dirs 100000` elevated, and fill the
   100k-directory column.
5. Detach the VHD.
