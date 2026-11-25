# Arkos user guide

Arkos reads file metadata from a Windows volume or folder, records a snapshot in a local SQLite
ledger, and totals file sizes by folder. You can query and compare snapshots, export CSV, and
write a static HTML treemap. Scanning and reporting make zero network calls. Only `arkos update`
contacts GitHub Releases, when you ask it to check or install an update.

## Install

Download and run `arkos-<version>-windows-x64-setup.exe` from
[GitHub Releases](https://github.com/mariyaholic/arkos/releases). For portable use, extract
`arkos-<version>-windows-x64.zip` and run `.\arkos.exe` from the extracted folder. You can also
download the standalone `arkos.exe` or build it from source with `cargo build --release`.

To verify a download, run PowerShell's `Get-FileHash -Algorithm SHA256` on the file and compare
the result with the entry for that filename in `SHA256SUMS.txt` from the same release.

On Windows, the ledger lives at `%LOCALAPPDATA%\mariyaholic\shimatsu\shimatsu.sqlite` by default.
Set `ARKOS_HOME` to an absolute folder path to store it elsewhere. Run `arkos paths` to see the
resolved paths.

## Commands

| Command | Example |
|---|---|
| `scan` | `arkos scan --volume C: --label before-update` |
| `list` | `arkos list --volume C: --limit 5` |
| `top` | `arkos top --snapshot 3 --dirs --limit 10` |
| `top --ext` | `arkos top --snapshot 3 --ext mp4 --limit 10` |
| `search` | `arkos search --snapshot 3 '*.pdf'` |
| `stats` | `arkos stats --snapshot 3 --top-ext 10` |
| `export` | `arkos export --snapshot 3 --out files.csv` |
| `diff` | `arkos diff 2 3 --top 20 --min-size 1048576` |
| `alerts` | `arkos alerts` or `arkos alerts --from 2 --to 3 --min-bytes 536870912` |
| `tree` | `arkos tree --snapshot 3 --out report.html --depth 4` |
| `schedule` | `arkos schedule install --volume C: --every weekly --day sat` |
| `prune` | `arkos prune --keep 4 --dry-run` then `arkos prune --keep 4 --yes` |
| `status` | `arkos status --probe` |
| `db` | `arkos db info` |
| `update` | `arkos update --status` |

Text output uses human sizes (`1.4 GiB`). Add `--json` where a command offers it for raw byte
counts. `scan` draws a progress line on stderr when stderr is a terminal. `--volume` takes a drive
letter or an existing folder, and `--path` limits a scan to a subfolder of the volume.

`search` matches names and paths by substring or by a glob with `*` and `?`. Use `top --ext` to
filter file results by extension, or pass `--ext '(none)'` to find files without an extension.
`stats` groups files by extension and age. `export` writes CSV to standard output when you omit
`--out`. Pass `--dirs` to export folders.

`diff --top N` selects the N largest changes across folders and files by absolute size change.
`prune` keeps the newest N complete snapshots for each volume and root. Full-volume and folder
scans have separate retention limits. Use `--dry-run` to preview deletions and `--yes` to apply
them. A plain `prune` prints the plan and exits 2.

## Updates

On Windows, run `arkos update` to check for a newer release, or `arkos update --install` to check
and install it. Arkos verifies the installer against the SHA-256 in `SHA256SUMS.txt` before
launching setup silently.

The `update_check` policy defaults to `manual`. Run `arkos update --set-policy <policy>` with
`off`, `manual`, `daily`, or `weekly` to save the policy. Arkos checks for updates only when you
request a check or install. Run `arkos update --status` to read the policy and cached result
offline. Run `arkos update --allow-prerelease` or `arkos update --no-prerelease` to save your
release preference. Add `--check` to check immediately.

## Growth alerts

`arkos alerts` compares the two newest completed snapshots of one volume and root (the root of
the newest scan unless `--volume` and `--root` say otherwise; `--from` and `--to` pick any two)
and lists the folders that grew by at least `alert_min_bytes` and by at least `alert_min_percent`
of their earlier size. The defaults are 1 GiB and 20%, set in `arkos.toml`:

```toml
alert_min_bytes = 1073741824
alert_min_percent = 20
```

Folder sizes include everything below them, so one large download grows every folder above it.
An alert names the deepest folder that explains the growth: a folder is left out when one of its
subfolders also passes the thresholds and holds at least half of its growth. A folder whose growth
is spread over many subfolders, none of them large enough alone, is listed itself. A folder that
did not exist in the earlier snapshot shows `new` instead of a percent.

`arkos scan` prints one `growth:` line after a scan when the new snapshot has alerts against the
one before it, and the panel's Stats tab lists them under "Growth since #N". Alerts never change
or delete anything.

## Scheduled quiet snapshots

`arkos schedule install --volume C:` registers one Windows Task Scheduler task, `\mariyaholic\Arkos
quiet snapshot`, for your user. Nothing is scheduled until you run it. Options:

| Option | Default | Meaning |
|---|---|---|
| `--path` | whole volume | scan only this folder of the volume |
| `--every` | `daily` | `daily` or `weekly` |
| `--day` | `sun` | weekday for `--every weekly` (`mon` to `sun`) |
| `--at` | `03:00` | local time; the task starts at the first idle moment after it |
| `--keep` | `snapshots_keep` | complete snapshots to keep for this volume and root |

The task stays out of the way:

- It runs unelevated and always uses the walk, so it never shows a UAC prompt.
- Task Scheduler starts it only on AC power and only after 5 minutes without keyboard or mouse
  input. A missed start (the PC was off or asleep) runs at the next idle moment.
- Before it scans, Arkos checks again and skips the run on battery or while a fullscreen game,
  video or presentation holds the screen. It repeats the check every 10 seconds during the scan
  and stops the scan if either starts. A stopped scan leaves no snapshot; the next open marks it
  `abandoned`.
- The scan runs in Windows background mode, which lowers its disk and memory priority.
- After the scan it deletes snapshots of the same volume and root beyond `--keep`, as
  `arkos prune --keep N --yes` would. It never runs `VACUUM`.

Scheduled snapshots carry the label `scheduled`. The task's growth alerts go to the log and to
the panel's Stats tab; it shows no notifications.

`arkos schedule status` shows the saved plan, whether the task is registered and how the last run
ended (`Scanned`, `Skipped` with the reason, `Stopped`, or `Failed`). `arkos schedule run` takes
one quiet snapshot now, the same way the task does. `arkos schedule remove` deletes the task and
keeps the snapshots; uninstalling Arkos deletes it too.

The task records the data folder in use when you install it (`ARKOS_HOME` included), so it writes
to the same ledger later. On Linux and macOS there is no install verb: run
`arkos schedule run --volume /home` from cron or a systemd timer.

## Treemap colours

The panel's treemap has a Colour picker above the map:

- **Depth** (default) alternates two shades by folder depth.
- **Age** colours each tile by the byte-weighted mean age of its files, measured from the time the
  snapshot was taken: gold for files changed today, fading to the panel shade for files untouched
  for three years or more. The scale is logarithmic, so a week and a month look different while two
  and four years do not.
- **Type** colours each tile by the share of its bytes in one file type: video, images, audio,
  archives and disk images, documents, code and data, programs, or other. The type comes from the
  extension.

Hover a tile to read its age or share. Age and type read every file row of the snapshot once, the
first time you pick them, so a large snapshot takes a moment. `arkos panel --color age` (or
`depth`, or a type such as `video`) opens the panel with that colour.

## Exit codes

| Code | Name | Meaning |
|---|---|---|
| 0 | ok | Done. |
| 1 | io | A file or database operation failed. |
| 2 | cli | Bad arguments, `--mode mft` without `--experimental`, or `prune` without `--yes` or `--dry-run`. |
| 3 | input | A snapshot does not exist, is not complete, or the two snapshots are on different volumes. |
| 4 | refused | `--mode mft` without an elevated token, an existing output file, or another scan on the volume. The ledger is also refused when a newer Arkos wrote it. |
| 5 | unsupported | `--mode mft` on a build without the feature or on a volume that is not NTFS. |
| 6 | busy | The volume lock or the database stayed busy past the timeout. |

## Why the walk is the default

The walk works on every filesystem and needs no elevation, and `--mode auto` always uses it. The
snapshot records the path that actually ran. A scan of a subfolder always walks, because the MFT
reader covers a whole volume.

## The experimental MFT reader

`--mode mft` reads the NTFS master file table through the USN enumeration call. It has never run
on a real volume, so it is off unless you ask for it: `--mode mft` alone exits 2 and names the
flag, and `--mode mft --experimental` runs it and prints one line on stderr saying it is
experimental and untested. It needs an elevated prompt and a volume root such as `X:`. The
snapshot still records `mode` as `mft`. If the volume cannot be opened or has more than a million
folders, `--mode mft` exits 5 and says why.

Try it on a small USB stick or a mounted VHD first, then compare it with the walk:

```
scripts\compare-mft.ps1 -Root X:\
```

The script scans the root with the walk and with the MFT reader, runs `arkos diff` between the
two snapshots, and prints the file and folder counts, the total bytes, and the largest paths that
appear on one side only. Some gaps are expected:

- Hardlinks: the MFT reader counts a hardlinked file once, and the walk counts every name.
- Alternate data streams: the two readers may size a file with extra streams differently.
- NTFS metafiles such as `$MFT` and `$LogFile`: the MFT reader can see them and the walk cannot.
- Folders the walk was denied: the walk counts them in `denied` and skips them, and the MFT reader
  lists them.
- Files that changed between the two scans.

Any other gap is worth reporting. The scan log (`arkos paths` shows where it is) records the USN
range seen, the record and folder counts of each phase, the parent numbers of orphaned folders,
the time of each phase and any Win32 error code, in an `mft_diag` line.

Experimental builds are published as prereleases: a tag with a hyphen, such as `v0.2.0-exp.1`,
makes a GitHub prerelease that is not marked latest.

## When another scan holds the lock

Only one scan runs on a volume at a time. A running scan writes a small file next to its lock
(`<lock file>.hb`) at most every 5 seconds from its own loop. If you start a second scan and the
first still holds the lock, the error (exit 6) names the first scan's process id. When that scan
has not progressed for over 120 seconds, the error says it looks stalled and suggests ending that
process; Arkos does not end it for you. `arkos status` lists each running scan as `running` or
`stalled (N s)`.

## Cloud placeholders and long paths

Files that a cloud provider keeps online (OneDrive and similar) carry a recall or offline
attribute. The scan counts them as `placeholders` in the text and JSON output and in the log, and
records their logical size like any other file, so a placeholder adds its full size to the totals
although it may use no disk space. Arkos never opens a placeholder for reading, so it does not
download one. On Windows the walk reaches paths longer than 260 characters.

## What `denied` means

`denied` counts folders or files that Arkos could not read, usually for lack of permission. They
are counted and skipped, never guessed, and the report warns when the number is above zero. Run
elevated, or accept the gap. `skipped` counts entries left out on purpose: your `--exclude`
patterns, Arkos's own data folder when it sits inside the scan, and names that are not valid
Unicode (these are listed in the log).

## Renames that differ only in case

`diff` compares paths byte for byte. Renaming `Foo` to `foo` therefore shows as one removed entry
and one added entry, for folders and files alike.

## How sizes are counted

Sizes are logical and counted per name. A hardlinked file can be counted more than once by the
walk, and allocated size on disk can be smaller for compressed, sparse or cloud placeholder files.
Every report says so. The ledger layout for other tools is in `schema-contract.md`.

## Running elevated

Run Arkos from an ordinary prompt unless you need `--mode mft`, which is the one feature that asks
for an elevated token. Your data folder (`ARKOS_HOME`, or `%LOCALAPPDATA%\mariyaholic\shimatsu`)
belongs to your account, and other programs that run as you can change it. An elevated Arkos
therefore guards it, for every verb:

- It holds the folders from the data root down to `locks` and `logs` open for the whole run, so
  none of them can be renamed, deleted or replaced while Arkos runs.
- It exits 4 and names the folder when one of them is a junction or symbolic link, or resolves to a
  different place than expected. It never falls back to another folder, so there is still one
  ledger.
- It exits 4 and names the file when `shimatsu.sqlite`, its `-wal` and `-shm` files, `arkos.log`
  and its rotated copies, or a lock or heartbeat file is a link or has more than one hard link.
- It opens the ledger with SQLite's defensive mode on, triggers and views that call functions off,
  and a `quick_check` before the first write. A failed check exits 4. Run `arkos db vacuum` from a
  prompt that is not elevated to repair the ledger.

If an elevated run refuses, remove the link it names, or scan from a prompt that is not elevated.

On Linux and macOS Arkos has no elevated mode and none of this runs. Do not run it under `sudo`:
with `HOME` kept, root would write into your data folder, and nothing guards that folder there.
Use `ARKOS_HOME` for a separate folder if you need one.
