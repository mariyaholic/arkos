![Arkos treemap](docs/screenshots/treemap.png)

# Arkos

_made by [maria](https://github.com/mariyaholic)_

I made Arkos to scan a Windows volume or folder once and save the result as a
SQLite snapshot. I'm fond of this one. I can find my largest and oldest files,
see which folders take up the most space, get stats by extension and file age,
search a snapshot, export CSV, and compare two snapshots. I can also export a
static HTML treemap and open it offline. Arkos reads file metadata and leaves
the scanned files untouched. Scanning and reporting make zero network calls.

Arkos is part of the Shimatsu suite, with atlas card `mh-shimatsu-001`.
DupliCut reads the snapshots Arkos writes.

## Install and upgrade

Download and run `arkos-<version>-windows-x64-setup.exe` from
[GitHub Releases](https://github.com/mariyaholic/arkos/releases). Each release
also includes the portable `arkos-<version>-windows-x64.zip`, the standalone
`arkos.exe`, and `SHA256SUMS.txt`.

Setup defaults to `%LOCALAPPDATA%\Programs\Arkos` for a per-user install and
`C:\Program Files\Arkos` for an all-users install. You can choose **Add Arkos
to PATH**. On a first install, the optional **Check for Arkos updates daily**
task saves the `daily` update policy.

To upgrade, run the new setup EXE. Setup replaces `arkos.exe` in place and
keeps `arkos.toml`, your update policy, and `shimatsu.sqlite`.

Uninstalling keeps user data by default. You can choose to remove Arkos's
settings, logs, update state, and locks. To remove the shared `shimatsu.sqlite`
ledger as well, run the uninstaller with `/PURGE=1` and confirm when prompted.

## Usage

Open a new PowerShell window with Arkos on `PATH`. Use the snapshot IDs from
`arkos list` in place of `1` and `2`.

```powershell
$folder = "$env:USERPROFILE\Downloads"
arkos scan --volume $folder --label before
arkos list --volume $folder
arkos top --snapshot 1 --ext mp4
arkos top --snapshot 1 --by mtime
arkos top --snapshot 1 --dirs
arkos search --snapshot 1 '*.pdf'
arkos stats --snapshot 1
arkos export --snapshot 1 --out files.csv
arkos scan --volume $folder --label after
arkos diff 1 2 --top 20
arkos tree --snapshot 2 --out report.html
arkos status
```

To keep the latest four complete snapshots of the folder, preview the
deletions with `--dry-run`, then apply them with `--yes`.

```powershell
arkos prune --volume $folder --keep 4 --dry-run
arkos prune --volume $folder --keep 4 --yes
```

`--mode auto` always walks the filesystem. `--mode mft --experimental` reads
the NTFS master file table, requires an elevated prompt, and is untested on
real volumes. See the [experimental MFT reader](docs/user-guide.md#the-experimental-mft-reader)
in the user guide.

### Treemap report

Open `report.html` in your browser to see folder sizes as nested rectangles.
Arkos writes a static HTML file with inline SVG and Uika canon tokens. The
report contains zero scripts and makes zero network requests.

![Arkos full report](docs/screenshots/treemap-full.png)

### Updates

The `update_check` policy defaults to `manual`. Arkos makes zero automatic
update requests under any policy.

- Run `arkos update` on Windows to check for a newer release.
- Run `arkos update --status` to read the saved policy and cached result offline.
- Run `arkos update --install` on Windows to check for and install a newer release.
- Run `arkos update --set-policy <policy>` with `off`, `manual`, `daily`, or
  `weekly` to save the policy in `arkos.toml`.
- Run `arkos update --allow-prerelease` or `arkos update --no-prerelease` to
  save your release preference. Add `--check` to check immediately.

For a stable release check, Arkos sends one HTTPS `HEAD` request to GitHub
Releases. With prereleases enabled, it fetches `/releases.atom` over HTTPS.
Arkos restricts update requests to allowed GitHub hosts. It verifies the
installer's SHA-256 against `SHA256SUMS.txt` before launching setup silently.

### Data

On Windows, Arkos stores snapshots in
`%LOCALAPPDATA%\mariyaholic\shimatsu\shimatsu.sqlite`. Set `ARKOS_HOME` to an
absolute folder path to store Arkos data there. Run `arkos paths` to see the
resolved data paths. Arkos stores update state in `update-state.json` outside
SQLite to keep Schema 0001 compatible with DupliCut.

### Data safety and behaviour

Arkos keeps the ledger safe when a scan stops early or a state file is damaged.

- If a scan is killed or the machine loses power, the snapshot stays `running` until
  the next scan of that volume. That scan marks it `abandoned` and deletes the partial
  folder and file rows in the same transaction.
- On Unix, Ctrl-C or `SIGTERM` during a scan stops the walk, rolls back the current
  batch, marks the snapshot `failed`, and exits with code 6. On Windows, Ctrl-C ends
  the process and the next scan cleans the partial snapshot as above.
- A corrupt, truncated or foreign `shimatsu.sqlite` is refused with a clear `arkos:`
  error and exit code 4, and the file is left untouched. Arkos also refuses a partial
  Arkos schema and a ledger from a newer version. To recover a damaged ledger, restore
  a backup; Arkos does not rebuild it.
- If the scan root is removed, renamed or becomes unreadable during a scan, the scan
  fails with a clear error and does not save a complete snapshot.
- If the volume lock file is removed or replaced during a scan, the scan stops with
  exit code 6 before the next batch commits.
- Mapped network drives and UNC shares are refused. Scan a local folder instead.
- A damaged `arkos.toml`, `schedule.json` or `update-state.json` fails with a clear
  error that names the file, and the file is not overwritten. Delete the file to use
  the defaults again.
- On Unix, Arkos writes config and state files to a temporary file, syncs it, renames
  it, and syncs the folder entry.

See the [CLI hardening audit](docs/hardening-audit.md) for the state machines,
remaining gaps and measured results. A Wine 9.0 run of the Windows build passed
long paths, verbatim paths, symlinks, locked files, a denied child folder and the
elevated-write checks. Mapped network drives, NTFS junctions, the MFT reader and
Task Scheduler still need a real Windows machine.

## Build from source

```powershell
cargo build --release
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo test --no-default-features --all-targets
```

## Docs

- [User guide](docs/user-guide.md)
- [M0 build contract](docs/spec-m0.md)
- [Schema contract](docs/schema-contract.md)
- [State machines](docs/state-machines.md)
- [CLI hardening audit](docs/hardening-audit.md)
- [Performance measurements](docs/measurements.md)

## License

MIT — see [`LICENSE`](LICENSE).

Thank you for reading. ♡
