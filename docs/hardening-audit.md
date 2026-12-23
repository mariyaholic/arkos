# CLI hardening audit (2026-12-17, re-verified 2026-12-20, branch `fix/cli-hardening`)

This note records the explicit state machines and remaining gaps added on top of
[`state-machines.md`](state-machines.md). Reproducing tests are in `tests/adverse.rs` and
`tests/stress.rs`.

## Scan lifecycle

```mermaid
stateDiagram-v2
    [*] --> Locked: resolve_target, VolumeLock::acquire
    Locked --> Locked: dead running rows abandoned + partial rows deleted
    Locked --> Running: INSERT arkos_snapshots(state='running')
    Running --> Running: walk batches; verify_lock before each commit
    Running --> Complete: rollup, verify_lock, guarded UPDATE (state='running')
    Running --> Failed: scan error, interrupt, lock lost, root lost, rollup error
    Running --> Abandoned: sweep after crash (lock free) + partial rows deleted
    Running --> Abandoned: next scan under the volume lock + partial rows deleted
    Complete --> Deleted: prune --yes
    Failed --> Deleted: prune --yes
    Abandoned --> Deleted: prune --yes
```

| Transition | Trigger | Guards and behaviour |
|---|---|---|
| start -> running | `scan_with_finish` | lock held before the dead-row sweep and INSERT; dead rows found under the lock are marked `abandoned` and their `arkos_dirs`/`arkos_files` rows deleted in one transaction before INSERT |
| running -> running | each walk batch | `progress.verify_lock()` checks that the lock file is still the file the handle locks before every commit; interruption is checked per entry, per directory and per batch |
| running -> failed | any scan, rollup or completion write error | `fail_snapshot` deletes the snapshot's partial rows and sets `failed` in one transaction; lock released on return. If the guarded completion UPDATE changes 0 rows, the scan returns `Refused` and leaves the other state in place |
| running -> failed | SIGINT or SIGTERM (Unix) | handler sets an atomic flag; walk returns `Error::Busy("scan interrupted")`; active batch rolls back; exit 6; `fail_snapshot` runs |
| running -> abandoned | next writable open or next scan of the same volume | lock free, or scan holds the lock; `abandon_running_row` sets `abandoned`, `finished_at` and deletes partial rows in the same transaction |
| running -> complete | final guarded UPDATE | `AND state='running'`, row count must be 1; lock verified after walk and after rollup |
| any -> deleted | prune | single DELETE statement evaluates plan and delete on one ledger snapshot; incremental vacuum beyond 32 MiB |

Walk error policy:

- An unreadable root at depth 0 (`read_dir` error) fails the scan: Input exit 3 if the root
  disappeared, Io exit 1 for permission denied. It never produces an empty complete snapshot.
- A child directory that disappears while the root remains is counted `skipped`; permission and
  other per-entry errors are counted `denied`. The scan continues.
- A child `NotFound` or other error while the scan root can no longer be stat'ed (unplugged drive,
  unmount, renamed/deleted folder) fails the scan as root lost (Input exit 3).
- A file entry that disappears between listing and `metadata()` is counted `skipped`; other metadata
  errors are counted `denied` unless the root is gone.
- The `denied` warning says entries, not directories, because the count covers both.

The interrupt handler is installed when a scan starts (Unix). Windows has no handler yet; Ctrl-C
terminates the process and the next writable open sweeps the `running` row and deletes partial rows.
The MFT path verifies the lock after the scanner returns and before completion, not inside its phase
loop.

## Ledger open states

`open_ledger` reads `user_version` and the table layout inside one `read_tx` snapshot, then refuses
before writing any pragma or table:

| Condition | Result |
|---|---|
| file is not SQLite | `Refused`, message contains `ledger.not_a_database`, exit 4 |
| image corrupt or truncated | `Refused` with `ledger.corrupt` or `ledger.not_a_database`, exit 4; file untouched |
| `user_version=0` with `arkos_*` tables | `Refused` `ledger.inconsistent`, exit 4 |
| `user_version>=1` with only some `arkos_*` tables (no `arkos_snapshots`) | `Refused` `ledger.inconsistent: partial Arkos schema`, exit 4 |
| `user_version=0`, no Arkos tables, other tables exist | `Refused` `ledger.foreign`, exit 4; foreign database untouched |
| `user_version=0`, no tables | empty ledger; writable open creates 0001 in one transaction |
| `user_version` 1..4, other member's tables only | allowed; Arkos creates its tables and keeps the higher version |
| `user_version>4` | `Refused` `ledger.newer`, exit 4; nothing written |
| absent ledger and read verb | `None` (empty list/status, exit 3 for snapshot verbs); no file created |

The version and layout check runs inside `read_tx`, so a concurrent first migration cannot be seen
between the two queries. `atomic_write` syncs the temp file, renames, and syncs the parent directory
on Unix. The low-level `db::open` keeps its pre-test behaviour; CLI paths use `open_read` and
`open_and_migrate_with`, which enforce the layout checks.

## Lock, config and state lifecycle

- Missing, unlocked, garbage or replaced-while-free lock files are recovered on the next acquire.
- A held lock whose file is unlinked or replaced mid-scan is detected by `VolumeLock::verify()`
  before the next commit, after the walk and before completion: exit 6 (`volume lock ... was removed
  or replaced during the scan`) and the batch rolls back.
- Same-volume concurrent scans: one holds the lock, the other exits 6 after `busy_timeout_ms`.
  Different-volume scans both succeed through SQLite's busy timeout. Readers do not take write
  transactions or sweep and keep working during a live scan.
- `arkos.toml` is parsed under a sidecar lock and replaced atomically. A malformed file fails with
  Cli exit 2, includes the config path, and is not overwritten. `schedule.json` and
  `update-state.json` validate before any scheduler or network work, fail with Input exit 3 on
  corrupt JSON, and leave the bytes unchanged. Missing files read as defaults.

## Remaining gaps

| Gap | Current behaviour | Needed next |
|---|---|---|
| Windows Ctrl-C | process termination; next open sweeps `running` and cleans partial rows | `SetConsoleCtrlHandler` for graceful abort |
| Real Windows runs | Wine 9.0 on Linux ran the Windows release build: long/verbatim paths, symlinks, locked files, denied child and elevated guard passed; NTFS junctions, mapped drives, MFT reader and Task Scheduler were not exercised | run on real NTFS with Task Scheduler: mapped network drive refusal (`GetDriveTypeW`), junctions/reparse points, MFT reader, scheduled task execution |
| Scan resume | interrupted/crashed scan restarts from zero; abandoned partial rows are deleted | out of scope for 0001 |
| Corrupt ledger repair | clear refusal; no automatic rebuild or backup | restore from backup; schema 0002 backup plan is not implemented |
| Lock loss window | verified at commit boundaries (<= 2 s or batch), not on every stat | acceptable race; detected before a complete snapshot commits |
| Schema 0002 layout marker | not implemented; merge gate in `schema-0002-plan.md` still open | follow plan when DupliCut is ready |
| Windows memory measurements | peak RSS measured on Linux and under Wine only; Wine numbers include the Wine runtime | measure on Windows hardware |

## Measured stress results

Re-run on 2026-12-20 against the final branch code. Linux 6.18 x86_64 container, 4 cores, release
build, command `cargo test --locked --release --test stress -- --ignored --nocapture`. Fixture
generated by `tests/support/fixture.rs`: 15,000 files, 800 dirs, depth 6, seed 11, 1,109,300,513
logical bytes, manifest hash `6e70b289b92ef6bb`; generation 2,236 ms. Query rows are medians of 5 CLI
runs including process startup. Both ignored tests run in parallel, so engine timings include host
load from the other test.

| Operation | Result |
|---|---|
| First scan | 1,102.3 ms wall, peak RSS 12.9 MiB, 13,608 files/s |
| Mutation during scan | complete snapshot, integrity_check ok |
| `list --json` / `search '*.txt'` / `top --limit 20` / `stats` / `diff 1 latest --top 20` / `tree --depth 6` | 18.9 / 28.0 / 30.8 / 44.9 / 58.7 / 34.7 ms |
| Prune cycles (3 x scan + `--dry-run` + `--yes --keep 2`) | 2 complete snapshots kept each cycle, integrity_check ok |
| Concurrent scans, different volumes | both exit 0, 1,340.5 ms wall |
| Concurrent scans, same volume (`busy_timeout_ms=100`) | statuses `[0, 6]`, 902.9 ms wall, one complete snapshot, integrity_check ok |
| Concurrent reads during a scan | 18 `list --json` calls succeeded while scan took 1,129.9 ms |
| Ledger size after cycles | 6,598,656 bytes |

Interrupt stress (55,000 files, 1,000 dirs, depth 5, seed 19):

| Case | Result |
|---|---|
| SIGINT while scan runs | exit 6, abort in 105.8 ms, snapshot `failed`, 0 partial rows, integrity_check ok; restart scan completes |
| SIGKILL after a committed batch | partial rows before sweep `(892 dirs, 49,118 files)`; next scan sweeps row to `abandoned`, deletes partial rows `(0, 0)`, integrity_check ok; restart scan completes |
| Ignored stress run | 186.1 s for the two heavy tests in parallel (248.2 s including the release build), including creating and deleting ~70k fixture files |

## Adverse cases (`tests/adverse.rs`, 15 tests, all pass)

Root renamed mid-scan fails with Input exit 3 and leaves `failed` with no partial rows; removed lock
file aborts before commit (Busy exit 6); dead-scan sweep deletes partial rows; garbage ledger refused
as `ledger.not_a_database` without modification; truncated ledger refused clearly; foreign SQLite DB
refused as `ledger.foreign` without writing; partial Arkos schema refused; corrupt `arkos.toml` fails
with the path in the message and is not overwritten; corrupt `update-state.json` and `schedule.json`
fail with exit 3 and are not overwritten; corrupt/wiped locks recover; locked and 1 GiB sparse files
are scanned read-only with mtimes unchanged and no update state created; permission-denied entry is
counted (`denied=1`) and the scan continues; unreadable root fails cleanly; read-only ledger fails
write without corruption; 12-case deterministic random corruption matrix each either reads valid
JSON or fails with a clear `arkos: ...` error (exit 4) and the read-only case leaves the file
untouched. The 15 adverse tests run in under 5 s in the default debug suite.

## Wine check (2026-12-23)

Wine 9.0 (Ubuntu 24.04 packages, unpacked without root) ran the release `x86_64-pc-windows-gnu`
build linked with MinGW-w64 GCC 13 on Linux (ext4, gVisor). These are Wine results, not real
Windows results.

| Case | Result |
|---|---|
| `--help`, `--version`, `probe`, `paths` | exit 0; features report `walk` and `mft` |
| Small folder scan | complete snapshot, 3 dirs, 3 files, 18 bytes |
| Long paths | root scan 9 dirs/1 file and a 351-character root path both complete; stored path 351 chars, no `\\?\` prefix; `long_paths_windows` test passes |
| UNC and verbatim paths | `\\localhost\share\dir` refused exit 5 (`lock.unsupported_fs`); `\\?\C:\...` scans exit 0 |
| Symlinks | Linux-created directory symlinks are walked as size-0 link entries, not followed (loop to parent stays `(0)`); `cmd mklink /J` and `CreateSymbolicLinkW` are Wine stubs that return success without creating a link, so a real NTFS junction was not tested |
| Locked file | another process held `held.txt` with share mode 0 (a second open failed with error 32); scan exit 0, file counted (12 B), mtime unchanged |
| Denied child | `chmod 000` child counted `denied=1`, scan complete, exit 0 with warning |
| Elevated guard | Wine token reports elevated=1 and `C:` reports NTFS; symlinked `logs` folder and hardlinked `arkos.log` are refused with exit 4, a clean chain is pinned and scanned exit 0 |
| MFT reader | `--mode mft --experimental` on `C:\` reaches `DeviceIoControl` and fails with os error 50 (Wine does not support `FSCTL_ENUM_USN_DATA`); no volume can be enumerated under Wine |
| Task Scheduler | Wine's `schtasks.exe` returns exit 0 for every action (`/Bogus` too) and has no task store; `schedule install/status/remove` exit 0, but registration and execution are not verified |
| Mapped network drive | not set up: port 445 is closed, `net use` is a stub and `GetDriveTypeW("C:\\")` returns 3 (fixed) |
| Windows-only tests | `long_paths_windows`: 1 passed. `elevated_windows`: 5 passed (including the pinned-folder rename), 1 ignored; `junctions_at_logs_or_home_are_refused_and_named` fails because Wine's `CreateSymbolicLinkW` creates no link, so the guard sees a plain folder (not an Arkoz bug) |
| Wine memory (Wine numbers) | 5,000 files, 201 dirs, 5.12 MB fixture: scan 714 ms, peak RSS 109,116 KiB (~106.6 MiB) against a 94,364 KiB (`--version`) Wine baseline; DB 692,224 bytes, integrity_check ok |

Toolchain checks (2026-12-20): `cargo fmt --check`; Linux `cargo clippy --locked --all-targets -- -D
warnings`; `cargo test --locked --all-targets` (28 suites); `cargo clippy --locked --no-default-features
--all-targets -- -D warnings`; `cargo test --locked --no-default-features --all-targets`; Windows target
`x86_64-pc-windows-gnu` check and Clippy with Zig 0.15.2 as C/link driver. The Wine run on
2026-12-23 used a release Windows exe built with MinGW-w64 GCC 13; no source code changed.
