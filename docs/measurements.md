# Measurements

Each run names its date, platform, fixture and numbers. Gates are from spec section 6. Linux runs
are labelled and do not count toward the Windows gates. The first Windows run is dated
2026-11-26; the 1M-file scan, rollup, diff and DB rows are still unmeasured.

Method: `scripts/measure.sh` (Unix) or `scripts/measure.ps1` (Windows) builds release, generates
the fixture with `examples/gen_tree.rs`, runs scan three times (median), takes a second snapshot
after changing about one file in a hundred, then runs diff three times, tree three times
(`--depth 12`) and `list` ten times. Fixture sizes are sparse, so the byte totals are logical.

## 2026-11-17, Linux, 100k files

Platform: Linux 6.18 x86_64 in a 4-core container VM (not a Windows gate run). Build: release,
`opt-level = "s"`, LTO.

| Row | 100k files, 12k dirs | 100k files, 100k dirs | Gate (spec section 6) |
|---|---|---|---|
| Fixture hash | `7246fc3c7d94762b` | `06eac4a6e6256ae7` | |
| Walk files/s | 28,011 | 10,438 | at least 200,000 (fails under 150,000) |
| Rollup ms | 60 | 954 | under 3,000 at 1M files |
| Peak working set | 11.2 MB | 22.8 MB | at most 60 MB |
| DB bytes per snapshot | 24.5 MB | 65.4 MB | at most 75 MB per 1M files |
| Diff ms | 600 | 1,975 | under 2,000 at 1M files |
| Tree ms (`--depth 12`) | 52 | 256 | under 4,000 at 100k dirs |
| Tree output | 0.70 MB | 0.75 MB | under 40 MB |
| `list` cold ms | 28 | 27 | under 200 |
| Binary bytes | 2,065,368 | 2,065,368 | at most 8,000,000 |

Reading the numbers:

- Walk throughput is far below the gate on this machine, and it falls with directory count. Most of
  the wall time is spent writing rows to SQLite (`pwrite64` and WAL checkpoints every 256 pages),
  not reading the tree: `find -type f -printf` over the same 100k files takes 0.3 s. This host is
  not the Windows target, so the result is a pointer and not a verdict, but a Windows run should
  expect to look at the writer first.
- DB bytes per snapshot scale to about 245 bytes per file on the 12k-directory tree. At 1M files
  that is above the 75 MB gate. (Correction, 2026-11-18: the script divided by 2 while the ledger
  held 3 snapshots, so the DB rows in every table here are 1.5 times too high. The corrected
  figure is about 160 bytes per file, and 435 on the 100k-directory tree; see
  `schema-0002-plan.md`. Both scripts now divide by the snapshot count.) The second fixture has one directory per file, which inflates the
  directory rows; its 654 bytes per file is an upper bound for the shape, not a typical tree.
- Tree and `list` are well inside their gates. The tree output is small because the size floor
  drops rectangles under 4 by 4 units.
- The 1M-file rows (MFT, diff, rollup, DB bytes) are extrapolations in the gate column only; none
  of them has been measured at 1M files.

## 2026-11-18, Linux, 100k files, after writer tuning (H1.1 Q1)

Same host, fixtures and hashes as the 2026-11-17 run. The "before" column is a fresh run of
`scripts/measure.sh` at commit `528b5a0` on this host, because machine load drifts between days.
The change: a 32 MiB page cache and no automatic WAL checkpoint during the scan (a
`wal_checkpoint(TRUNCATE)` and the old defaults at the end), a commit every 50,000 rows or 2
seconds instead of 1,000 rows, and a cached prepared statement for the directory INSERT.

| Row | 12k dirs before | 12k dirs after | 100k dirs before | 100k dirs after | Gate |
|---|---|---|---|---|---|
| Walk files/s | 35,498 | 79,872 | 12,639 | 25,182 | at least 200,000 (fails under 150,000) |
| Scan wall ms | 2,817 | 1,252 | 7,912 | 3,971 | |
| Rollup ms | 48 | 44 | 851 | 1,523 | under 3,000 at 1M files |
| Peak working set | 11.3 MB | 25.2 MB | 22.5 MB | 56.1 MB | at most 60 MB |
| DB bytes per snapshot | 24.5 MB | 24.6 MB | 65.3 MB | 65.3 MB | at most 75 MB per 1M files |
| Diff ms | 516 | 707 | 1,793 | 1,900 | under 2,000 at 1M files |

Reading the numbers:

- Walk throughput rises 2.2 times on the 12k-directory tree and 2.0 times on the 100k-directory
  tree, and is still under the 150,000 files/s floor. The tuning does not remove the cost of
  updating the primary key and three secondary indexes for each row. Schema 0002 (see
  `schema-0002-plan.md`) removes two of those indexes and shrinks the rows.
- Peak working set on the 100k-directory tree is 56.1 MB, which is 4 MB under the 60 MB gate. The
  32 MiB cache is a fixed cost, so the peak does not grow with file count, but the margin is thin;
  a Windows run decides whether the cache size stays.
- Rollup and diff times moved with the host's load between runs (the diff and rollup code did not
  change). Treat differences under 30% in those rows as noise.

`cargo test --release -- --ignored` runs `walk_throughput_on_100k` and `diff_100k_under_2s`. On
this host the first fails by design of the gate (about 22,000 files/s against 150,000), and the
second passes.

## 2026-11-25, Linux, 100k files, main at `33eb44a`

Same fixtures and script (`scripts/measure.sh`, seed 1) on a 4-core container VM, after the H2
walk, diff and rollup work. Not a Windows gate run. The "bare pass" row is a single-threaded
`find -printf '%s %T@ %y'` over the same tree, which lists and stats every entry and writes nothing.

| Row | 12k dirs | 100k dirs | Gate |
|---|---|---|---|
| Walk files/s | 102,040 | 30,797 | at least 200,000 (fails under 150,000) |
| Scan wall ms | 980 | 3,247 | |
| Bare pass ms (`find` with stat) | 230 | 800 | |
| Rollup ms | 41 | 384 | under 3,000 at 1M files |
| Peak working set | 27.8 MB | 44.0 MB | at most 60 MB |
| DB bytes per snapshot | 18.7 MB | 62.8 MB | at most 75 MB per 1M files |
| Diff ms | 122 | 649 | under 2,000 at 1M files |
| Tree ms | 50 | 240 | under 4,000 at 100k dirs |

The scan takes about four times as long as the bare pass, so most of its time is in the SQLite
writer rather than in listing. The walk is still under the floor; `docs/prompts/walk-speed-research.md`
is the brief for the research team that takes it from here.

## 2026-11-25, Linux, panel open at 1M files (H2 gate)

`cargo test --release --features panel --test panel_open -- --ignored --nocapture` writes one
completed snapshot straight into a fresh ledger (1,000,000 files in 50,000 leaf folders, 55,561
folders, depth 4, rolled up, then `ANALYZE`), then times `Panel::new` plus the first frame of a
1280 x 800 headless egui context. The time covers the ledger open, the snapshot list and the
treemap query and layout; it leaves out the GPU upload, which a real window adds.

| Row | Result | Gate |
|---|---|---|
| Open on the treemap, depth colours (median of 3) | 25 ms (23, 25, 25) | under 500 ms, kill at the gate |
| Open on the treemap, age heat (reads every file row once) | 375 ms | none |
| Open on the Stats tab (extension and age totals, growth alerts) | 340 ms | none |

The treemap reads at most 2,049 folder rows through `arkos_dirs_bytes` and no file rows;
`the_treemap_query_reads_folders_by_size_index_only` in the same test file pins that plan in the
normal suite. The Windows hand test repeats the run on NTFS.

## 2026-11-26, Windows 11, 100k files (hand test)

Platform: Windows 11 Home 10.0.26200, Intel Core i5-10300H, 15.8 GB, on a 16 GB NTFS VHD whose file
sits on an external USB hard disk (WD My Passport). Build: release, `x86_64-pc-windows-gnu` (no MSVC
on this machine), main at `36bea45`. `scripts/measure.ps1` ran from an elevated prompt, so the
elevated guard and the hardened ledger were active, and Windows Defender real-time protection was
on. Full report: `docs/hand-tests/2026-11-windows.md`.

| Row | 12k dirs | 100k dirs | Gate |
|---|---|---|---|
| Fixture hash | `7246fc3c7d94762b` | pending | |
| Walk files/s | 13,401 | pending | at least 200,000 (fails under 150,000) |
| Scan wall ms | 7,462 | pending | |
| Rollup ms | 311 | pending | under 3,000 at 1M files |
| Peak working set | 30.5 MB | pending | at most 60 MB |
| DB bytes per snapshot | 16.9 MB | pending | at most 75 MB per 1M files |
| Diff ms | 683 | pending | under 2,000 at 1M files |
| Tree ms | 168 | pending | under 4,000 at 100k dirs |
| Tree output | 0.71 MB | pending | under 40 MB |
| `list` cold ms | 80 | pending | under 200 |
| Binary bytes (GNU) | 2,404,864 | 2,404,864 | at most 8,000,000 |
| MFT scan, whole VHD (about 121k files) | 40,492 ms | pending | under 10,000 at 1M files |

Panel open at 1M files (`tests/panel_open.rs`, `--release --features panel`, unelevated, ledger
under `TMP` on the VHD):

| Row | Result | Gate |
|---|---|---|
| Open on the treemap, depth colours (median of 3) | 87 ms (76, 87, 159) | under 500 ms |
| Open with age heat | 1,322 ms | none |
| Open on the Stats tab | 1,402 ms | none |
| Ledger build | 223,770 ms | none |

First walk after a remount (unelevated, `scan --volume X: --mode walk`, fresh home on each volume,
34,654 files; both VHDs detached at 22:08:04 and reattached at 22:09:04):

| Volume | Disk | Run | Wall ms | scan_ms |
|---|---|---|---|---|
| W: | internal SSD | 1 | 2,213 | 1,402 |
| W: | internal SSD | 2 | 1,415 | 1,016 |
| V: | USB hard disk | 1 | 59,382 | 58,839 |
| V: | USB hard disk | 2 | 1,471 | 1,078 |

Reading the numbers:

- The first walk after a remount took 58.8 s on the USB hard disk and 1.4 s on the internal SSD
  for the same files. The slow first walk is cold metadata reads on the USB disk, not Arkos code.
- The walk is about an eighth of the Linux 2026-11-25 figure on the same fixture. The elevated
  guard and Defender have not been separated from the walk's own cost yet.
- The MFT reader spends nearly all its time in phase 2, which opens each file by FRN to read its
  size; at this rate 1M files take more than 5 minutes.
- These Windows figures come from a VHD on a USB hard disk, so they mix disk cost with code
  cost. A rerun with the VHD on the internal SSD would separate them.
- The 100k-directory column waits for the later hands-on session; the 14:57 rerun on 2026-11-26
  did not start because the UAC prompt was cancelled.
