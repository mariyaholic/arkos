# Research brief: Arkos walk throughput

Send everything below the line to the research team. It stands on its own; the team needs read
access to `mariyaholic/arkos` and nothing else.

---

## The problem

Arkos (`mariyaholic/arkos`) is a read-only disk scanner written in Rust. Its default scan path, the
"walk", lists a folder tree with `std::fs::read_dir` and writes one row per directory and per file
into a SQLite database (`shimatsu.sqlite`). The product contract (`docs/spec-m0.md`, section 6)
sets the walk budget at **200,000 files/s or more, and fails it under 150,000 files/s**, measured
on Windows 11, NTFS, NVMe, warm cache, at 1M files.

We are under that floor and want a ranked set of changes that get over it, with evidence.

## What we measured (2026-11-25, Linux, 4-core container VM, release build, warm cache)

Fixture: `examples/gen_tree.rs`, 100,000 files, depth 12, seed 1. Numbers are medians of three.

| Tree | Bare pass, single-threaded `find` with a stat per entry | Arkos `scan --mode walk` | Arkos files/s |
|---|---|---|---|
| 12,000 directories | 230 ms | 920 ms | 102,000 |
| 100,000 directories | 800 ms | 3,100 ms | 31,000 |

Arkos takes about four times as long as a single-threaded pass over the same tree, even though its
filesystem side runs on 4 worker threads. Most of the time is therefore in the database side, and it
grows with the number of directories. No Windows number exists yet; a hand test on a real machine is
scheduled (`docs/prompts/windows-hand-test.md`), and Windows directory listing costs differ from
Linux's, so a proposal should say which costs it expects to carry over.

History: `docs/measurements.md` (35k to 80k files/s after writer tuning, 2026-11-18), and
`docs/h1-1.md` Q1 for what that tuning changed.

## How the walk works today

Code: `src/scan/walk.rs` (590 lines), `src/scan/mod.rs`, `src/rollup.rs`, `src/db/0001.sql`.

- 4 worker threads take directories from a depth-first work queue (`WorkQueue`), list each one
  with `read_dir` plus `DirEntry::metadata`, and send one `DirBatch` per directory (its path, name,
  mtime and a `Vec` of file entries) through a bounded channel (capacity 128) to a single writer.
- The writer thread inserts the directory row, keeps a token-to-rowid map so children can find
  their parent's id, then inserts each file row with a cached prepared statement. It commits every
  50,000 rows or every 2 seconds.
- During a scan: WAL mode, `synchronous = NORMAL`, `cache_size` 32 MiB, `wal_autocheckpoint = 0`,
  then one `wal_checkpoint(TRUNCATE)` at the end.
- After the walk, a separate rollup pass (`src/rollup.rs`) adds every directory's bytes and file
  count into its ancestors.

Per file row, SQLite maintains the `WITHOUT ROWID` primary key `(snapshot_id, dir_id, name)` and
three secondary indexes: `(snapshot_id, size DESC)`, `(snapshot_id, mtime)` and
`(snapshot_id, ext, size DESC)`. Per directory row it maintains the rowid, a unique index on
`(snapshot_id, path)` and two more indexes. Rows are inserted in walk order, so the secondary
indexes are filled in random order.

## Constraints

1. **Schema 0001 is frozen.** DupliCut and other suite members read these tables
   (`docs/schema-contract.md`). A schema change ships as a new migration with a matching DupliCut
   change. One is already planned: `docs/schema-0002-plan.md` removes two file indexes and shrinks
   rows to about 42 B per file. Treat it as available and say which of your gains depend on it.
2. **Peak working set at most 60 MB** during a scan, including the 32 MiB SQLite cache. Today's
   peak is 28 MB at 12k directories and 44 to 56 MB at 100k directories.
3. **No new runtime dependencies** without a strong case; `Cargo.toml` lists what exists
   (rusqlite with bundled SQLite 3.54.1, windows-sys, clap, serde). Raw Win32 calls through
   `windows-sys` are fine.
4. The scan must stay crash-safe: a killed scan leaves a `running` row that the next start marks
   `abandoned`, and never a half-visible snapshot (`docs/state-machines.md`, machine 1).
5. Results must not change: `tests/diff_golden.rs`, `tests/contract.rs` and the rest of the suite
   pin the rows a scan produces.
6. The walk runs unelevated. The elevated MFT reader (`src/scan/mft.rs`) is a separate, experimental
   path and is out of scope.

## Decisions already made

The owner has settled these. Take them as fixed, and do not spend experiments on them unless your
numbers show one of them blocks the floor; in that case, say so in the report and leave the change
to the owner.

| Date | Decision | Where it is recorded |
|---|---|---|
| 2026-11-18 | Tune the writer before any schema change (done; it took the walk from 35k to 80k files/s) | `docs/h1-1.md` row 1, Q1 |
| 2026-11-18 | The new layout ships only together with a matching DupliCut change | `docs/h1-1.md` row 2 |
| 2026-11-25 | The new layout's migration takes the next free suite number, 0005 today; `user_version` is one counter for the whole shared ledger and Arkos accepts up to 4 | `docs/schema-0002-plan.md` section 5 |
| 2026-11-25 | The 32 MiB SQLite cache during a scan stays | `docs/h1-1.md` row 9 |
| 2026-11-26 | Scheduled quiet snapshots keep waiting for 5 idle minutes before they start, so the walk's speed there matters less than in a manual scan | `docs/h1-1.md` row 10 |
| 2026-11-26 | Scheduled runs prune to `--keep` together with manual scans of the same volume and root | `docs/h1-1.md` row 11 |

The MFT reader stays experimental and out of scope (constraint 6). Release signing, the branch
name and the six won't-fix scan findings in `docs/h1-1.md` are also settled.

## Questions to answer

1. Where does the time go? Profile the writer and the workers separately (for example `perf` on
   Linux, Windows Performance Recorder on Windows) and attribute the 920 ms and the 3,100 ms to:
   directory listing and stat, channel hand-off, SQLite B-tree work per index, page cache misses,
   WAL writes, and the rollup pass.
2. Which of these, alone and combined, close the gap, and by how much?
   - Building secondary indexes after the bulk insert instead of during it (drop and recreate per
     scan, or a staging table copied with `INSERT ... SELECT ... ORDER BY`), and what that does to
     crash safety and to concurrent readers.
   - Inserting files sorted by the index keys, or batching many directories per statement.
   - Splitting the work so more than one thread prepares rows (SQLite still has one writer).
   - On Windows: `FindFirstFileExW` with `FindExInfoBasic` and `FIND_FIRST_EX_LARGE_FETCH`, or
     `GetFileInformationByHandleEx(FileIdExtdDirectoryInfo)`, which return size and times with the
     listing and avoid a stat per file.
   - Computing the rollup in the writer as directories complete, removing the second pass.
   - The schema 0002 layout's effect on insert cost.
   - SQLite settings beyond those listed above (page size, `temp_store`, `locking_mode=EXCLUSIVE`
     during the scan, `mmap_size`).
3. Why does throughput fall from 102k to 31k files/s when the same 100k files sit in 100k
   directories instead of 12k? Is it the per-directory rows and indexes, the token map, the queue,
   or the filesystem?

## What to deliver

- A short report: the profile breakdown, each experiment with its before and after numbers on the
  two fixtures above (and at 1M files if feasible), and a ranked list of changes with expected gain,
  risk, effort and whether it needs the schema 0002 migration.
- Prototype branches or patches against `main` for the top three, each passing `cargo test
  --all-targets` and `scripts/measure.sh`, with the numbers it produced.
- A Windows measurement with `scripts/measure.ps1` for at least the best candidate, if the team has
  a Windows 11 machine with an NVMe drive.

Do not merge into `main`; send the report and branches to Maria (repository owner) for review.
