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
- The installer, uninstall, the desktop panel checklist (with Narrator) and the fullscreen skip
  and low I/O priority of the scheduled task passed with Maria at the keyboard (sections 2, 7, 9).
  The uninstaller keeps `%LOCALAPPDATA%\mariyaholic\shimatsu` but deletes `arkos.toml`, `locks` and
  `logs`; keeping a ledger there was not exercised.
- The panel has four findings: preferences are stored per data folder, the Snapshot row (shared by
  the Treemap and Stats tabs) is misaligned, the growth path column is truncated, and a 0 % bar
  draws as a blob (section 7).
- An unelevated scan took 65 to 96 s in the morning against 1 s later. A remount test showed the
  cause: the first walk of a volume with an empty cache took 58.8 s on the USB hard disk and 1.4 s
  on the internal SSD for the same 34.6k files. Arkos code is not involved (section 5).
- Walk throughput on Windows is 13,401 files/s at 12k directories, about an eighth of the Linux
  figure, and the MFT reader takes 40 s over about 120k files. These were taken on the USB disk.
- Growth alerts work, and the 1M-file panel gate passes at 87 ms (median).
- The scheduled task installs unelevated with the expected XML and removes cleanly. `schtasks /Run`
  only queued it in the morning, because `RunOnlyIfIdle` holds runs on demand too.
- 615 `arkos-test-*` folders (3.58 GB) were left in `%TEMP%` by the day's test runs
  (section 10).
- Not run yet: the idle `schtasks /Run` (9.2), the battery skip (9.4), the mid-scan stop (9.5),
  the 100k-directory measurement (the 14:57 rerun did not start because the UAC prompt was
  cancelled at 14:59), and the elevated NTFS tests for PRs #14 and #15.

Needs a decision:

1. The folder pin fix (section 5) was merged to main on 2026-11-26 as `d961687` (#14), and the
   `$Extend` metafile fix (section 4) as `d4555e0` (#15), at Maria's request and without a
   separate review. Both still need their elevated NTFS test (later-session checklist).
2. Whether the walk speed on Windows (section 6) changes the order of the walk research, and
   whether the MFT reader's per-file stat in phase 2 should be replaced before it leaves
   experimental. The Windows figures come from a VHD on a USB hard disk, where a cold first walk
   costs about 59 s for 34.6k files; whether to rerun the speed figures with the VHD on the
   internal SSD.
3. Prompt fixes: the `isLatest` field, the 2 GB VHD, the exported `RunLevel` and the `schtasks /Run`
   wait (sections 2, 3 and 9). They are made in this PR, in `docs/prompts/windows-hand-test.md`.
4. The panel fixes (Snapshot row alignment, path truncation, the 0 % bar) as their own PR, and
   whether panel preferences should move from the data folder's `arkos.toml` to a per-user file.
5. The test fixture leak (section 10): a separate check to find which tests leave `arkos-test-*`
   folders on Windows and why.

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
  fullscreen and battery checks and watching for console windows waited for a session with Maria
  at the keyboard. That session ran on the evening of 2026-11-26 (sections 2, 7 and 9); the
  battery, idle-run and mid-scan items did not run and are on the checklist at the end.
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

## 2. Prerelease, install and uninstall: pass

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

Install and uninstall, Maria at the keyboard (evening session, about 20:01 to 21:30):

- Maria ran `arkos-0.2.0-exp.1-windows-x64-setup.exe` from the release download. It installed for
  all users: `C:\Program Files\Arkos`, the uninstall key under HKLM, and `C:\Program Files\Arkos`
  on the machine PATH. The installer offers a per-user or all-users choice through
  `PrivilegesRequiredOverridesAllowed=dialog`, and the all-users path needs elevation.
- The installed `arkos.exe` has SHA256
  `CADFC03E53A9FA9C21ED516BA86AF93D52330F6399E12B185DE43422F315955B`, the same as the release
  asset.
- With a scratch `ARKOS_HOME`: `arkos --version` prints `arkos 0.2.0-exp.1` (exit 0). `arkos probe`
  exits 0 (class on-demand, features walk and mft, compiled mft true, panel false, ipc false).
  `arkos paths` exits 0 and lists home, db, locks, config and logs under the scratch home.
- The installer created `%LOCALAPPDATA%\mariyaholic\shimatsu` with `arkos.toml`
  (`update_check = "daily"`), `locks` and `logs`, and no ledger.
- Uninstall from Settings > Apps (about 21:30, with the scheduled task installed beforehand):
  `C:\Program Files\Arkos`, the machine PATH entry and the uninstall key are gone, and so is the
  task (`schtasks /Query` exits 1, "The system cannot find the path specified.").
  `%LOCALAPPDATA%\mariyaholic\shimatsu` is kept but empty: the uninstaller deleted `arkos.toml`,
  `locks` and `logs`. No ledger existed there, so keeping `shimatsu.sqlite` was not exercised.
  Result: pass, with that note.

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

The VHD stayed attached through the evening session and was detached at 22:10. To reattach it, use
elevated `diskpart`: `select vdisk file="D:\arkos-handtest\arkos-test.vhdx"`, then `attach vdisk`.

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
   like an excluded folder) and keep `late_files` for real late arrivals. The fix was merged as
   `d4555e0` (#15) and has not run on real NTFS.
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
`FILE_READ_ATTRIBUTES`, keep the share mode, and keep the test as the gate. The fix was merged
as `d961687` (#14): `pin_dir` now opens each folder with `FILE_LIST_DIRECTORY` and
`FILE_READ_ATTRIBUTES`, and `windows-latest` CI runs the pin test on NTFS.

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

Finding: **the slowness does not come from the home, and the evening remount test names the cause
(below).** The unelevated root scan of V: took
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

Cause (confirmed by a remount test in the evening session, confidence high): the slow first walk
is cold metadata reads on the USB hard disk after the volume's cache is empty. The VHD file
`D:\arkos-handtest\arkos-test.vhdx` is on D:, an external USB hard disk (`Get-PhysicalDisk`: WD My
Passport, MediaType HDD, BusType USB; disk 1). Arkos code is not involved, and no fix is needed in
Arkos. No code path in the scan depends on the ledger's owner or on an earlier snapshot:
`scan_ms` covers the walk and its inserts (`src/scan/mod.rs` lines 208 to 230).

The test, with elevated `diskpart` and unelevated scans, ran from 21:53 to 22:10. An 8 GB VHDX was
created on C: (internal NVMe SSD) as W:, and `robocopy V:\ W:\` copied 34,654 files (1.3 GB) at
2.9 MB/s from the USB disk in 8 minutes. Both VHDs were detached at 22:08:04 and reattached at
22:09:04. Each volume then got a fresh home and two root walks (`arkos scan --volume X: --mode
walk`):

| Volume | Disk | Run | Wall ms | scan_ms |
|---|---|---|---|---|
| W: | internal SSD | 1 | 2,213 | 1,402 |
| W: | internal SSD | 2 | 1,415 | 1,016 |
| V: | USB hard disk | 1 | 59,382 | 58,839 |
| V: | USB hard disk | 2 | 1,471 | 1,078 |

The same files walk in 1.4 s on the SSD with an empty cache and in 58.8 s on the USB disk; the
second walk on the USB disk takes 1.1 s. This also explains the morning's two slow guard-home runs
and E1 run 1 above: each was the first walk after the volume's cache had been emptied. It matters
for the Windows speed figures, which were all taken on the USB disk (section 6).

A first attempt at 21:36 to 21:45 did the same disk steps, but its four scans failed to start (exit
`0xC0000142`) while the Claude Code session restarted. Its logs are `remount-try1.log` and
`remount-scans-try1.log` under `%TEMP%\arkos-handtest\logs`.

Cleanup: both VHDs were detached at 22:10:48 and the SSD VHDX was deleted. V: is now detached; its
file `D:\arkos-handtest\arkos-test.vhdx` (7.69 GB) is kept.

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
  with code cost. The remount test in section 5 shows the cost: a cold first walk of 34.6k files
  took 58.8 s on the USB disk and 1.4 s on the SSD. A rerun with the VHD on the internal SSD
  would separate them.

## 7. Desktop panel: pass, four findings

Maria at the keyboard. Build: `cargo build --release --features panel` (exit 0),
`ARKOS_HOME=V:\arkos-home`, snapshot #2 (`V:\`, 20,009 files). The 1M-file open gate is in
section 8.

| # | Item | Result |
|---|---|---|
| 1 | Taskbar and Alt+Tab icon | **pass** |
| 2 | No system title bar | **pass** |
| 3 | Drag, double-click maximize and restore | **pass** |
| 4 | Minimize, maximize, close, F11, Ctrl+Q | **pass** |
| 5 | Edge and corner resize, 560 x 400 minimum | **pass** |
| 6 | Treemap, Search, Stats and Settings open | **pass** |
| 7 | Theme and window preset survive a restart | **pass, with finding 1.** `V:\arkos-home\arkos.toml` has `panel_theme = "light"` and `window_preset = "standard"`; the window reopened at 1075 x 725 with the light theme. |
| 8 | Narrator reads tabs and window buttons | **pass.** Narrator reads them by name. |
| 9 | Snap layouts | **pass** |
| 10 | Colour picker, Age | **pass.** The switch to Age was instant on this snapshot. Maria suggests a short transition. |
| 11 | Stats tab of `V:\alerts\home` | **pass, with finding 3.** "Growth since #1" lists the 50 MiB growth. |

Findings:

1. **Panel preferences follow the data folder, not the user.** They live in the data folder's
   `arkos.toml`. Opening the panel on `V:\alerts\home` (item 11) showed the dark theme and wrote
   `panel_theme = "dark"` into that folder's `arkos.toml` at 20:13:53. Maria read this as "the theme
   wasn't saved". Whether preferences should live in a per-user file is a decision.
2. **The Snapshot row (shared by the Treemap and Stats tabs) is misaligned.**
   The "Snapshot" label sits at the top, the dropdown sits about 10 px lower than the Refresh
   button, and their bottoms differ by about 9 px (seen on the Stats tab in a screenshot). The
   dropdown is wrapped in `ui.allocate_ui(vec2(width, 0.0), ...)` in
   `snapshot_picker` (`src/panel/mod.rs`, around line 248), which aligns differently from the label
   and the button.
3. **The path column in "Growth since #1" is cut to `V:\a…`** although the row has room for the
   full path.
4. **The 0.0 % `txt` bar in "Extension share" draws as a round blob.**

The fixes for findings 2 to 4 belong in their own PR.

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

## 9. Scheduled quiet snapshots: pass, three items still open

Unelevated, `ARKOS_HOME=V:\sched\home`. Items 1 and 7 ran in the morning session. Items 3 and 6 ran
in the evening session with Maria at the keyboard, and items 2, 4 and 5 did not run.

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
| 2 | `schtasks /Run` takes a snapshot | **later.** Not run in the evening session; it stays on the checklist. Morning result: `schtasks /Run` printed `SUCCESS`, but the task went to `Status: Queued` with `Last Result: 0`, no `arkos.exe` process appeared in 15 s of sampling, `schedule status` still said `last run: never`, and `arkos list` was empty. `RunOnlyIfIdle` also applies to a run on demand, so the task waits for 5 idle minutes; the machine was in use. The prompt's 15-second wait cannot work while that condition is set. Rerun with the PC left idle for 5 minutes, or use `arkos schedule run` for the scan itself. The console-window check needs someone watching. |
| 3 | Fullscreen skip | **pass, with a note.** Maria started a PowerPoint slideshow (F5). The first try at 20:21:12 scanned (snapshot #1), most likely before the slideshow was up. The second try at 20:22:35 printed `skipped: a fullscreen app or presentation is running`, status `Skipped`, no new snapshot. A logger of `SHQueryUserNotificationState` read `QUNS_BUSY` (2) with `POWERPNT` in front from 20:21:44 to 20:22:53. Note: the reason does not name the app, which the prompt expected. |
| 4 | Battery skip | **later.** Not run. The countdown run started late (21:28) and ran on AC (snapshot #2, no Kernel-Power 105 event); Maria chose to skip it. |
| 5 | Mid-scan stop on `C:\Windows` | **later.** Not exercised. The slideshow was already up (`QUNS_BUSY` from 20:23:58) when the `C:\Windows` walk started at 20:25:06, so the run skipped at the start (exit 0, no snapshot, `arkos status` exit 0). Maria asked to mark it and move on. CI covers the stop path only through `ARKOS_QUIET_TEST`. |
| 6 | Low I/O priority | **pass.** `NtQueryInformationProcess(ProcessIoPriority)` on the running `schedule run` process returned 0 (very low); CPU priority was Normal. |
| 7 | `schedule remove`, then `schtasks /Query` fails | **pass.** Morning: `removed task \mariyaholic\Arkos quiet snapshot; its snapshots stay`; the query then exited 1 with `ERROR: The system cannot find the path specified.` Evening: the task was reinstalled at 20:16 (`schedule install --volume V: --path V:\alerts\tree --at 03:00 --keep 2`, exit 0) and the uninstaller removed it (section 2). |

The reinstalled task's XML has `InteractiveToken`, no `RunLevel` element,
`DisallowStartIfOnBatteries` and `RunOnlyIfIdle`, and the action `conhost.exe --headless ...
schedule run --volume V: --path V:\alerts\tree --keep 2 --home V:\sched\home`.

## 10. Test leftovers: some tests leave their fixture folders behind

The day's test runs left 615 `arkos-test-*` folders in `%TEMP%` (3.58 GB; for example
`arkos-test-18960-treemap-2`, 0.22 GB each). They were created between 10:49 and 16:56 by the cargo
test runs of the morning and of the agent PR work, and were deleted at about 22:20 with Maria's
yes. Some tests on Windows leave their fixture folders behind. A separate check should find which
tests do and why, for example a fixture that keeps a handle open or an ACL that blocks deletion.
It is recorded in `LEARNINGS.md`.

## Later session checklist

What is left, with Maria at the keyboard:

1. Reattach the VHD: elevated `diskpart`, `select vdisk file="D:\arkos-handtest\arkos-test.vhdx"`,
   then `attach vdisk`. V: was detached at 22:10.
2. Section 9 item 2: `schtasks /Run` with the PC left idle for 5 minutes.
3. Section 9 item 4: the battery skip, on battery power.
4. Section 9 item 5: the mid-scan stop. Start the `C:\Windows` walk first, then the slideshow.
5. Section 6: `pwsh -File scripts\measure.ps1 -Files 100000 -Dirs 100000` elevated, and fill the
   100k-directory column.
6. Elevated NTFS tests for the open PRs: `cargo test --test elevated_windows -- --include-ignored`
   for PR #14 and `cargo test --test mft_windows -- --include-ignored` for PR #15.
7. Detach the VHD.
