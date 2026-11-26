# Prompt: Windows hand test of Arkos 0.2.0-exp.1

Paste everything below the line into a Claude Code session running on Maria's Windows 11 PC, opened
in a fresh clone of `mariyaholic/arkos`. It needs an Administrator PowerShell for sections 4 to 6.

---

You are testing Arkos (`mariyaholic/arkos`, atlas `mh-shimatsu-001`) on a real Windows 11 machine.
Arkos is a read-only disk scanner: it scans a volume into `shimatsu.sqlite`, diffs snapshots and
draws a treemap. Everything Windows-specific in it has only run in CI or under Wine. Your job is to
run what needs a real, elevated Windows session, and report what happened. Read `AGENTS.md`,
`WORKSTACK.md` and `LEARNINGS.md` first and follow them.

## Ground rules

- Never point Arkos at Maria's real data directory. In every shell, set a scratch home first:
  `$env:ARKOS_HOME = "$env:TEMP\arkos-handtest\home"` (sections 4 to 6 move it onto the test VHD).
- The MFT reader only reads, but run it on the test VHD from section 3, never on `C:` or another
  real drive.
- Do not change product code. If something fails, record it; a fix belongs in a separate PR that a
  reviewer looks at.
- Do not push to `main`, rewrite history, or delete anything outside the scratch folders and the VHD.
- Before pushing the release tag in section 2, ask Maria and wait for her yes: the tag publishes a
  prerelease on GitHub.
- When a step fails, keep going with the next independent step, and record the exact command, exit
  code and the last 30 lines of output.

## 0. Tools

Check, and install with `winget` where missing (ask before installing anything):
Git, PowerShell 7 (`pwsh`), Rust stable with the MSVC toolchain (`rustup default stable-msvc`,
Rust 1.89 or newer), Visual Studio 2022 Build Tools with the C++ workload, and the GitHub CLI
(`gh`) signed in to Maria's account. Record `rustc -V`, `cargo -V`, `pwsh -v` and the Windows build
(`[Environment]::OSVersion.Version`).

## 1. Build and the normal test suite (unelevated shell)

```powershell
git switch main; git pull --ff-only
cargo --version
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo test --no-default-features --all-targets
cargo test --features panel --all-targets
cargo build --release
.\target\release\arkos.exe --version     # expect: arkos 0.2.0-exp.1
```

Record the pass, fail and ignore counts of each test run.

## 2. Publish the experimental prerelease and install it

`release.yml` publishes only a tag that matches the crate version. Ask Maria first, then:

```powershell
git tag -a v0.2.0-exp.1 -m "Arkos 0.2.0-exp.1 (experimental MFT reader)" origin/main
git push origin v0.2.0-exp.1
gh run watch (gh run list --workflow release.yml --limit 1 --json databaseId -q '.[0].databaseId')
```

If the run fails, record the failing step and its log (`gh run view --log-failed`) and skip to
section 3 with your local build. If it passes:

```powershell
$dl = "$env:TEMP\arkos-handtest\dl"; New-Item -ItemType Directory -Force $dl | Out-Null
gh release download v0.2.0-exp.1 --dir $dl
Get-Content "$dl\SHA256SUMS.txt"
Get-ChildItem $dl -File | Where-Object Name -ne 'SHA256SUMS.txt' | Get-FileHash -Algorithm SHA256
```

Every hash must match its line in `SHA256SUMS.txt`. Check that the release is marked prerelease and
not latest. `gh release view --json isLatest` does not exist in gh 2.101, so use
`gh release view v0.2.0-exp.1 --json isPrerelease` for the prerelease flag and
`gh api repos/mariyaholic/arkos/releases/latest` for the latest check: a 404 means the repository has
no latest release, and any other answer passes only when its `tag_name` differs from
`v0.2.0-exp.1`. Then run the installer
(`arkos-0.2.0-exp.1-windows-x64-setup.exe`), open a new terminal and record `arkos --version`,
`arkos probe` and `arkos paths`. Uninstall it from Settings > Apps at the end of the session (after
section 9) and note whether `%LOCALAPPDATA%\mariyaholic\shimatsu` was kept (it should be, without
`/PURGE=1`) and whether the scheduled task from section 9 is gone
(`schtasks /Query /TN "\mariyaholic\Arkos quiet snapshot"` should fail).

## 3. Test volume

Create a 16 GB expandable VHDX formatted NTFS and mounted as `V:` (Administrator PowerShell). The
100k-file fixture of section 6 needs about 7.3 GB, because `gen_tree` sets file sizes with `set_len`,
which allocates clusters on NTFS. Put the VHDX on a drive with at least that much free space; it
grows as the fixture is written.

```powershell
$vhd = "$env:TEMP\arkos-handtest\arkos-test.vhdx"
@"
create vdisk file="$vhd" maximum=16384 type=expandable
select vdisk file="$vhd"
attach vdisk
create partition primary
format fs=ntfs quick label=ArkosTest
assign letter=V
"@ | Set-Content "$env:TEMP\arkos-handtest\vhd.txt"
diskpart /s "$env:TEMP\arkos-handtest\vhd.txt"
```

Fill it with a mix the readers are known to treat differently: about 20,000 small files in nested
folders (`scripts/measure.ps1` has a generator you may copy), a hard-linked file
(`New-Item -ItemType HardLink`), a file with an alternate data stream (`Set-Content -Stream`), a
junction to another folder, a path longer than 300 characters, a folder whose ACL denies your user
read access, and names with spaces, accents and emoji.

At the end, detach it: `diskpart` with `select vdisk file=...` then `detach vdisk`.

## 4. Experimental MFT reader (Administrator shell)

```powershell
$env:ARKOS_HOME = 'V:\arkos-home'
$env:TMP = 'V:\tmp'; $env:TEMP = 'V:\tmp'; New-Item -ItemType Directory -Force V:\tmp | Out-Null
cargo test --release --test mft_windows -- --ignored --nocapture
pwsh -File scripts\compare-mft.ps1 -Root V:\ -Top 30
```

`TMP` points the test's scratch tree at the VHD, so the MFT test reads the VHD's MFT and not
`C:`'s. Record the full output of both. For `compare-mft.ps1`, explain each path present on one
side only and sort them into the expected gaps listed in `docs/user-guide.md` (hardlinks, alternate
data streams, NTFS metafiles, folders the walk was denied) and anything else. Anything else is a
finding. Also attach the scan log lines for the MFT run from `V:\arkos-home\logs\arkos.log` (USN
range, record and directory counts, orphan parent FRNs, phase timings, Win32 error codes).

## 5. Elevated-run guard (Administrator shell)

```powershell
$env:ARKOS_HOME = 'V:\arkos-home'
cargo test --test elevated_windows -- --include-ignored --nocapture
cargo test --test elevated_db -- --nocapture
```

Then by hand, with a fresh home:

```powershell
$arkos = (Resolve-Path .\target\release\arkos.exe).Path
$env:ARKOS_HOME = 'V:\guard\home'
Remove-Item -Recurse -Force V:\guard -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force V:\guard\elsewhere | Out-Null
& $arkos scan --volume V: --mode walk; "exit=$LASTEXITCODE"      # creates the home; expect exit 0
Remove-Item -Recurse -Force V:\guard\home\logs
New-Item -ItemType Junction -Path V:\guard\home\logs -Target V:\guard\elsewhere
& $arkos scan --volume V: --mode walk; "exit=$LASTEXITCODE"      # expect exit 4 naming logs
```

Repeat with a hard link at `V:\guard\home\logs\arkos.log` pointing to a file outside the home
(expect exit 4 naming the file). Also run one ordinary unelevated scan with the same home to show
the guard does not affect normal runs.

## 6. Budget measurement (Administrator shell)

```powershell
$env:TMP = 'V:\tmp'; $env:TEMP = 'V:\tmp'
$env:ARKOS_MFT_VOLUME = 'V:'
pwsh -File scripts\measure.ps1 -Files 100000 -Dirs 12000
pwsh -File scripts\measure.ps1 -Files 100000 -Dirs 100000
```

The script builds its own fixture under `TMP` and sets its own `ARKOS_HOME`. `ARKOS_MFT_VOLUME`
turns on the MFT row, which scans the whole VHD. Record every row.
The Linux figures to compare with are in `docs/measurements.md` (walk about 80,000 files/s at 12k
directories, peak working set 56.1 MB at 100k directories against a 60 MB gate).

## 7. Desktop panel (normal shell, interactive)

```powershell
$env:ARKOS_HOME = 'V:\arkos-home'
cargo run --release --features panel -- panel
```

Check and record each item as pass, fail or note:

1. The taskbar and Alt+Tab show the Arkos icon (not the default window icon).
2. The window has no system title bar; the 44 px Arkos bar is the only one.
3. Dragging the empty middle of the bar moves the window; double-clicking it maximizes and restores.
4. Minimize, maximize/restore and close work; F11 toggles maximize; Ctrl+Q closes.
5. Every edge and corner resizes the window when it is not maximized, and the window will not go
   below 560 x 400.
6. Treemap, Search, Stats and Settings each open; the treemap shows the VHD snapshot.
7. Settings changes theme and window preset, and both survive a restart.
8. With Windows Narrator on (Ctrl+Win+Enter), the tabs and window buttons are read out by name.
9. Snap layouts (Win+Left, Win+Right, hovering maximize) behave the way they do for other apps.
10. The treemap's Colour picker switches between Depth, Age and each Type. Age shows recent
    folders in gold and old ones dark, with the legend beside the picker; hovering a tile shows its
    mean age or type share. Record how long the first switch to Age takes on the VHD snapshot.
11. After section 8, reopen the panel with `$env:ARKOS_HOME = 'V:\alerts\home'`: the Stats tab of
    the newer snapshot lists `media` under "Growth since #N".

## 8. Growth alerts and the 1M-file panel gate

Growth alerts (normal shell):

```powershell
$arkos = (Resolve-Path .\target\release\arkos.exe).Path
$env:ARKOS_HOME = 'V:\alerts\home'
New-Item -ItemType Directory -Force V:\alerts\tree\media, V:\alerts\home | Out-Null
'seed' | Set-Content V:\alerts\tree\seed.txt
'alert_min_bytes = 10485760' | Set-Content V:\alerts\home\arkos.toml
& $arkos scan --volume V: --path V:\alerts\tree --mode walk
fsutil file createnew V:\alerts\tree\media\big.bin 52428800
& $arkos scan --volume V: --path V:\alerts\tree --mode walk     # expect a "growth: 1 folder(s)" line naming media
& $arkos alerts; & $arkos alerts --json
```

Panel open gate (normal shell; the test writes about 200 MB under `TMP`):

```powershell
$env:TMP = 'V:\tmp'; $env:TEMP = 'V:\tmp'
cargo test --release --features panel --test panel_open -- --ignored --nocapture
```

Record the three open times, the age-heat time and the Stats time. The gate is a median under
500 ms; Linux measured 25 ms (`docs/measurements.md`).

## 9. Scheduled quiet snapshots (normal, unelevated shell)

```powershell
$arkos = (Resolve-Path .\target\release\arkos.exe).Path
$env:ARKOS_HOME = 'V:\sched\home'
& $arkos schedule install --volume V: --path V:\alerts\tree --at 03:00 --keep 2
& $arkos schedule status
schtasks /Query /TN "\mariyaholic\Arkos quiet snapshot" /XML
schtasks /Run /TN "\mariyaholic\Arkos quiet snapshot"
schtasks /Query /TN "\mariyaholic\Arkos quiet snapshot" /FO LIST     # Status: Queued until the machine is idle
```

`RunOnlyIfIdle` also holds a run started with `schtasks /Run`. The task stays `Queued` until the
machine has been idle for about 5 minutes. Leave the keyboard and mouse alone for 6 minutes, polling
the status line every 30 seconds, and then run:

```powershell
& $arkos schedule status; & $arkos list
```

Check and record:

1. Install needs no elevation and shows no UAC prompt. The task XML has `InteractiveToken`, either
   `<RunLevel>LeastPrivilege</RunLevel>` or no `RunLevel` element (an export drops the element
   because `LeastPrivilege` is the default, so both pass), `DisallowStartIfOnBatteries`,
   `RunOnlyIfIdle` and an action that starts `conhost.exe --headless` with
   `--home V:\sched\home`.
2. `schtasks /Run` takes a snapshot, after the idle wait described above, with no console window
   appearing at any point. `schedule status` says `Scanned`; `arkos list` shows it with the label
   `scheduled`; Task Scheduler's Last Run Result is `0x0`.
3. Fullscreen skip: run `Start-Sleep 20; & $arkos schedule run --volume V: --path V:\alerts\tree`
   and within 20 seconds put a game in exclusive or borderless fullscreen (or start a PowerPoint
   slideshow with F5). Expect `skipped` and a status reason naming the game or fullscreen app.
   Record which game and which fullscreen mode you used.
4. Battery skip, on a laptop only: unplug, run the same command, expect `skipped: on battery`.
5. Mid-scan stop: start a longer read-only walk,
   `& $arkos schedule run --volume C: --path C:\Windows`, switch to the fullscreen game within
   10 seconds, and expect exit 6, status `Stopped`, no new snapshot in `arkos list`, and the
   `running` row marked `abandoned` by the next `arkos status`. This walk only reads `C:\Windows`;
   the data folder stays on the VHD.
6. In Task Manager's Details tab, the scheduled `arkos.exe` shows a low I/O priority while it scans.
7. `& $arkos schedule remove`, then `schtasks /Query` for the task fails. Reinstall it before the
   uninstall check in section 2.

## 10. Report

Create a branch `docs/windows-hand-test` and add:

- `docs/hand-tests/2026-11-windows.md` with the machine details from section 0 and one section per
  section above: commands, results, counts, the compare-mft gap analysis, the measurement table,
  the panel checklist and the schedule checklist. Mark every item pass, fail or blocked, with the reason.
- A line in `WORKSTACK.md` under `## Verification`, and updates to the open threads' `Next` and
  `Blockers` lines in the 6-line handoff format.
- `LEARNINGS.md`: a structured SIM entry for each unexpected failure or workaround, or the note
  `no new SIM incident`.
- `docs/measurements.md`: a new dated Windows section with the section 6 numbers and the
  section 8 panel times.

Commit, push the branch, open a draft PR titled "docs: Windows hand test of 0.2.0-exp.1", and give
Maria a short summary: what passed, what failed, and what needs a decision. Do not merge it.
