//! CLI parser and command dispatcher for `arkos`.

use crate::alerts;
use crate::config::Config;
use crate::db::{self, map_db_err};
use crate::diff::diff_snapshots;
use crate::elevated;
use crate::exit::{Error, Exit, Result};
use crate::export::{export_csv_file, write_csv, ExportOptions};
use crate::fmt::{format_delta, format_size};
use crate::logging::Logger;
use crate::paths::{PathEnvironment, Paths};
use crate::probe::{build_probe_doc, running_scans, status_probe_exit_with_locks};
use crate::progress::Reporter;
use crate::scan::{run_scan_with_progress, ScanMode};
use crate::schedule;
use crate::search::{search_snapshot, SearchOptions};
use crate::stats::query_stats;
use crate::top::{query_top_filtered, TopBy};
use crate::tree::write_tree_file;
use crate::update::{
    available_update, install_update, run_manual_check_with_prerelease, SemVer, UpdateCheckMode,
    UpdateCheckOutcome, UpdateInstallPhase, UpdateState,
};
use crate::volumes::volume_key;
use clap::{Parser, Subcommand};
use rusqlite::params;
use serde::Serialize;
use std::io::{self, Write};
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(
    name = "arkos",
    version,
    about = "Arkos volume snapshot scanner and diff"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum ScheduleAction {
    /// Register a Windows Task Scheduler task that takes one quiet snapshot daily or weekly.
    Install {
        /// Drive letter or folder to scan.
        #[arg(long)]
        volume: String,
        /// Limit the scan to a subfolder of the volume.
        #[arg(long)]
        path: Option<PathBuf>,
        #[arg(long, value_enum, default_value_t = schedule::Every::Daily)]
        every: schedule::Every,
        /// Day of the week for --every weekly.
        #[arg(long, value_enum, default_value_t = schedule::Weekday::Sun)]
        day: schedule::Weekday,
        /// Local time of day, 24-hour (the task waits for the machine to be idle after it).
        #[arg(long, default_value = "03:00")]
        at: String,
        /// Complete snapshots to keep for this volume and root (default: snapshots_keep).
        #[arg(long)]
        keep: Option<u32>,
    },
    /// Delete the task. Snapshots it took stay.
    Remove,
    /// Show the installed plan, whether the task is registered, and the last run.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Take one quiet snapshot now: skip on battery or during a fullscreen game, scan in
    /// background mode, stop if either starts, then prune to --keep. The task runs this.
    Run {
        #[arg(long)]
        volume: String,
        #[arg(long)]
        path: Option<PathBuf>,
        #[arg(long)]
        keep: Option<u32>,
        /// Data folder to use, as recorded by `schedule install`.
        #[arg(long)]
        home: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Scan a volume or directory subtree into `shimatsu.sqlite`.
    Scan {
        #[arg(long)]
        volume: String,
        #[arg(long)]
        path: Option<PathBuf>,
        #[arg(long)]
        label: Option<String>,
        #[arg(long, value_enum, default_value_t = ScanMode::Auto)]
        mode: ScanMode,
        /// Allow `--mode mft`, the NTFS MFT reader, which is experimental and untested.
        #[arg(long)]
        experimental: bool,
        #[arg(long = "exclude")]
        excludes: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// List stored snapshots newest first.
    List {
        #[arg(long)]
        volume: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Diff two completed snapshots by directory and file deltas.
    Diff {
        a: i64,
        b: i64,
        #[arg(long, default_value_t = 0)]
        min_size: i64,
        #[arg(long, default_value_t = 50)]
        top: usize,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Folders that grew past the alert thresholds between two snapshots of the same root.
    ///
    /// Without --from and --to it compares the two newest completed snapshots of the volume and
    /// root of the newest scan (or of --volume and --root).
    Alerts {
        #[arg(long)]
        volume: Option<String>,
        /// The scan root exactly as `arkos list` shows it.
        #[arg(long)]
        root: Option<String>,
        #[arg(long, requires = "to")]
        from: Option<i64>,
        #[arg(long, requires = "from")]
        to: Option<i64>,
        /// Minimum growth in bytes (default: `alert_min_bytes` in arkos.toml, 1 GiB).
        #[arg(long)]
        min_bytes: Option<i64>,
        /// Minimum growth as a percent of the earlier size (default: `alert_min_percent`, 20).
        #[arg(long)]
        min_percent: Option<u32>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Show top files or directories in a snapshot.
    Top {
        #[arg(long)]
        snapshot: i64,
        #[arg(long, value_enum, default_value_t = TopBy::Size)]
        by: TopBy,
        #[arg(long)]
        dirs: bool,
        /// Filter file rows by extension (for example `mp4`, `tar.gz`, or `(none)`).
        #[arg(long)]
        ext: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Export a completed snapshot's files or directories to RFC 4180 CSV.
    Export {
        #[arg(long)]
        snapshot: i64,
        #[arg(long)]
        dirs: bool,
        #[arg(long, default_value_t = 0)]
        min_size: i64,
        #[arg(long)]
        ext: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
        /// Destination CSV file path (writes to stdout when omitted).
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Search files or directories in a completed snapshot by glob or substring.
    Search {
        #[arg(long)]
        snapshot: i64,
        pattern: String,
        #[arg(long)]
        dirs: bool,
        #[arg(long)]
        ext: Option<String>,
        #[arg(long, default_value_t = 0)]
        min_size: i64,
        #[arg(long)]
        max_size: Option<i64>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Show extension and file age-bucket breakdown for a completed snapshot.
    Stats {
        #[arg(long)]
        snapshot: i64,
        #[arg(long, default_value_t = 15)]
        top_ext: usize,
        #[arg(long)]
        json: bool,
    },
    /// Export a static self-contained HTML + SVG treemap.
    Tree {
        #[arg(long)]
        snapshot: i64,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value_t = 4)]
        depth: i32,
    },
    /// Install, remove or inspect the scheduled quiet snapshot, or run it once now.
    Schedule {
        #[command(subcommand)]
        action: ScheduleAction,
    },
    /// Open the desktop panel.
    Panel {
        /// Override the saved theme for this session (dark or light).
        #[arg(long)]
        theme: Option<String>,
        /// Override the saved window preset (compact, standard, wide, or maximized).
        #[arg(long, visible_alias = "size", alias = "window-preset")]
        preset: Option<String>,
        /// Select a completed snapshot at startup.
        #[arg(long)]
        snapshot: Option<i64>,
        /// Open the treemap, search, stats, or settings tab.
        #[arg(long, visible_alias = "view")]
        tab: Option<String>,
        /// Colour the treemap by depth, age, or a file type (video, images, audio, archives,
        /// documents, code, programs, other).
        #[arg(long, value_name = "MODE")]
        color: Option<String>,
        /// Save the rendered panel as a PNG and close.
        #[arg(long, value_name = "PNG")]
        screenshot: Option<PathBuf>,
    },
    /// Delete old completed snapshots while keeping the newest N per volume and root.
    Prune {
        #[arg(long)]
        keep: Option<u32>,
        #[arg(long)]
        volume: Option<String>,
        #[arg(long)]
        yes: bool,
        /// Print what would be deleted and exit 0 without deleting.
        #[arg(long, conflicts_with = "yes")]
        dry_run: bool,
        #[arg(long)]
        json: bool,
    },
    /// Show current scan/ledger health; supports `--probe` (exits 0/3/6).
    Status {
        #[arg(long)]
        probe: bool,
        #[arg(long)]
        json: bool,
    },
    /// Inspect or maintain `shimatsu.sqlite`.
    Db {
        #[command(subcommand)]
        action: DbAction,
    },
    /// Check for, configure, or install verified GitHub Release updates.
    Update {
        /// Query GitHub Releases for a newer version.
        #[arg(long)]
        check: bool,
        /// Download, verify SHA-256, and run the Windows installer for the latest release.
        #[arg(long)]
        install: bool,
        /// Show cached update state and policy without touching the network.
        #[arg(long, conflicts_with_all = ["check", "install"])]
        status: bool,
        /// Save update check policy in `arkos.toml` (`off`, `manual`, `daily`, `weekly`).
        #[arg(long)]
        set_policy: Option<String>,
        /// Allow prerelease versions when evaluating available updates.
        #[arg(long, conflicts_with = "no_prerelease")]
        allow_prerelease: bool,
        /// Ignore prerelease versions when evaluating available updates.
        #[arg(long, conflicts_with = "allow_prerelease")]
        no_prerelease: bool,
        #[arg(long)]
        json: bool,
    },
    /// Print resolved filesystem paths.
    Paths {
        #[arg(long)]
        json: bool,
    },
    /// Print the M0 capabilities and budgets probe JSON document.
    Probe,
}

#[derive(Debug, Subcommand)]
enum DbAction {
    Info {
        #[arg(long)]
        json: bool,
    },
    Migrate,
    Vacuum,
}

#[derive(Debug, Serialize)]
struct SnapshotSummary {
    id: i64,
    volume: String,
    root: String,
    label: Option<String>,
    mode: String,
    state: String,
    started_at: i64,
    files: i64,
    dirs: i64,
    bytes: i64,
    denied: i64,
}

/// Entrypoint returning the numeric 0..=6 exit code.
pub fn run() -> Exit {
    match try_run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("arkos: {err}");
            err.exit()
        }
    }
}

fn try_run() -> Result<Exit> {
    let cli = Cli::parse();
    #[cfg(not(feature = "panel"))]
    if matches!(cli.command, Command::Panel { .. }) {
        return Err(Error::Unsupported(
            "the desktop panel requires a build with --features panel".into(),
        ));
    }
    if matches!(cli.command, Command::Probe) {
        let doc = build_probe_doc();
        println!(
            "{}",
            serde_json::to_string_pretty(&doc).map_err(|e| Error::Cli(e.to_string()))?
        );
        return Ok(Exit::Ok);
    }

    let mut env = PathEnvironment::capture();
    if let Command::Schedule {
        action: ScheduleAction::Run {
            home: Some(home), ..
        },
    } = &cli.command
    {
        env.vars
            .insert("ARKOS_HOME".to_owned(), home.clone().into_os_string());
    }
    let paths = Paths::resolve(&env)?;
    // Keep the pins until the run ends; an elevated run refuses a redirected data directory.
    let pinned = elevated::enter(&paths, &elevated::data_chain(&paths, &env))?;
    let harden = pinned.is_active();
    let config = Config::load(&paths.config)?;

    #[cfg(feature = "panel")]
    if let Command::Panel {
        theme,
        preset,
        snapshot,
        tab,
        color,
        screenshot,
    } = cli.command
    {
        use crate::config::{PanelTheme, WindowPreset};
        use crate::panel::{self, navbar::Tab};
        use clap::ValueEnum;

        panel::run(
            paths,
            config,
            panel::Options {
                theme: theme.as_deref().map(PanelTheme::parse).transpose()?,
                preset: preset.as_deref().map(WindowPreset::parse).transpose()?,
                snapshot,
                tab: tab
                    .as_deref()
                    .map(|value| Tab::from_str(value, true))
                    .transpose()
                    .map_err(Error::Cli)?
                    .unwrap_or_default(),
                map_color: color
                    .as_deref()
                    .map(crate::heat::MapColor::parse)
                    .transpose()
                    .map_err(Error::Cli)?
                    .unwrap_or_default(),
                screenshot,
            },
        )?;
        return Ok(Exit::Ok);
    }

    if let Command::Paths { json } = cli.command {
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&paths).map_err(|e| Error::Cli(e.to_string()))?
            );
        } else {
            println!("home   {}", paths.home.display());
            println!("db     {}", paths.db.display());
            println!("locks  {}", paths.locks.display());
            println!("config {}", paths.config.display());
            println!("logs   {}", paths.logs.display());
        }
        return Ok(Exit::Ok);
    }

    paths.ensure_dirs()?;
    let logger = Logger::new(&paths.logs);

    match cli.command {
        Command::Scan {
            volume,
            path,
            label,
            mode,
            experimental,
            excludes,
            json,
        } => {
            if mode == ScanMode::Mft {
                if !experimental {
                    return Err(Error::Cli(
                        "--mode mft is experimental; pass --experimental to use it, or use --mode walk"
                            .into(),
                    ));
                }
                eprintln!(
                    "note: the MFT reader is experimental and untested; compare it with --mode walk (scripts/compare-mft.ps1)"
                );
            }
            let mut conn =
                db::open_and_migrate_with(&paths.db, &paths.locks, config.busy_timeout_ms, harden)?;
            let mut progress = Reporter::auto(json);
            let report = run_scan_with_progress(
                &mut conn,
                &paths,
                &config,
                &logger,
                &volume,
                path.as_deref(),
                label.as_deref(),
                mode,
                &excludes,
                &mut progress,
            )?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).map_err(|e| Error::Cli(e.to_string()))?
                );
            } else {
                println!(
                    "snapshot={} volume={} mode={} dirs={} files={} size={} scan_ms={} rollup_ms={}",
                    report.snapshot_id,
                    report.volume,
                    report.mode,
                    report.dirs,
                    report.files,
                    format_size(report.bytes.min(i64::MAX as u64) as i64),
                    report.scan_ms,
                    report.rollup_ms
                );
                println!("placeholders={}", report.placeholders);
                if let Some(w) = report.warning {
                    println!("warning: {w}");
                }
                println!("note: {}", crate::fmt::SIZE_NOTE);
                if let Some(line) = growth_note(&conn, &config, &report.volume, &report.root) {
                    println!("{line}");
                }
            }
            Ok(Exit::Ok)
        }
        Command::Schedule { action } => schedule_command(action, &paths, &config, &logger, harden),
        Command::List {
            volume,
            limit,
            json,
        } => {
            let volume = volume.as_deref().map(volume_key).transpose()?;
            let rows = match db::open_read(&paths.db, config.busy_timeout_ms)? {
                Some(conn) => list_snapshots(&conn, volume.as_deref(), limit)?,
                None => Vec::new(),
            };
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&rows).map_err(|e| Error::Cli(e.to_string()))?
                );
            } else {
                for r in rows {
                    println!(
                        "#{:<4} {:<6} {:<10} {:<5} {:>10} files {:>11}  denied={}  {}",
                        r.id,
                        r.volume,
                        r.state,
                        r.mode,
                        r.files,
                        format_size(r.bytes),
                        r.denied,
                        r.root
                    );
                }
            }
            Ok(Exit::Ok)
        }
        Command::Diff {
            a,
            b,
            min_size,
            top,
            out,
            json,
        } => {
            let conn = require_ledger(&paths, &config)?;
            let report = diff_snapshots(&conn, a, b, min_size, top)?;
            let text =
                serde_json::to_string_pretty(&report).map_err(|e| Error::Cli(e.to_string()))?;
            if let Some(p) = out {
                if let Some(parent) = p.parent().filter(|parent| !parent.as_os_str().is_empty()) {
                    std::fs::create_dir_all(parent).map_err(|source| Error::Io {
                        context: "create diff output directory",
                        source,
                    })?;
                }
                let mut file = std::fs::File::create_new(&p).map_err(|source| {
                    if source.kind() == io::ErrorKind::AlreadyExists {
                        Error::Refused(format!("output file already exists: {}", p.display()))
                    } else {
                        Error::Io {
                            context: "create diff output",
                            source,
                        }
                    }
                })?;
                file.write_all(text.as_bytes())
                    .map_err(|source| Error::Io {
                        context: "write diff output",
                        source,
                    })?;
            } else if json {
                println!("{text}");
            } else {
                println!(
                    "diff #{} -> #{} ({})",
                    report.snapshot_a, report.snapshot_b, report.volume
                );
                for d in &report.dirs {
                    println!(
                        "dir  {:<7} {:>11}  {}",
                        format!("{:?}", d.kind),
                        format_delta(d.delta_bytes),
                        d.path
                    );
                }
                for f in &report.files {
                    println!(
                        "file {:<7} {:>11}  {}",
                        format!("{:?}", f.kind),
                        format_delta(f.delta_bytes),
                        f.path
                    );
                }
            }
            Ok(Exit::Ok)
        }
        Command::Alerts {
            volume,
            root,
            from,
            to,
            min_bytes,
            min_percent,
            limit,
            json,
        } => {
            let conn = require_ledger(&paths, &config)?;
            let volume = volume.as_deref().map(volume_key).transpose()?;
            let pair = match (from, to) {
                (Some(a), Some(b)) => Some((a, b)),
                _ => alerts::latest_pair(&conn, volume.as_deref(), root.as_deref())?,
            };
            let Some((a, b)) = pair else {
                return Err(Error::Input(
                    "growth alerts need two completed snapshots of the same volume and root".into(),
                ));
            };
            let report = alerts::growth_alerts(
                &conn,
                a,
                b,
                alerts::AlertOptions {
                    min_bytes: min_bytes.unwrap_or(config.alert_min_bytes),
                    min_percent: min_percent.unwrap_or(config.alert_min_percent),
                    limit,
                },
            )?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).map_err(|e| Error::Cli(e.to_string()))?
                );
            } else {
                println!(
                    "growth #{} -> #{} ({} {}), at least {} and {}%",
                    report.snapshot_a,
                    report.snapshot_b,
                    report.volume,
                    report.root,
                    format_size(report.min_bytes),
                    report.min_percent
                );
                if report.alerts.is_empty() {
                    println!("no folder grew past the thresholds");
                }
                for alert in &report.alerts {
                    let pct = alert
                        .percent
                        .map_or_else(|| "new".to_owned(), |p| format!("+{p:.0}%"));
                    println!(
                        "{:>11} {:>7}  {}",
                        format_delta(alert.delta_bytes),
                        pct,
                        alert.path
                    );
                }
                if report.more > 0 {
                    println!("... {} more (raise --limit)", report.more);
                }
            }
            Ok(Exit::Ok)
        }
        Command::Top {
            snapshot,
            by,
            dirs,
            ext,
            limit,
            json,
        } => {
            let conn = require_ledger(&paths, &config)?;
            let items = query_top_filtered(&conn, snapshot, dirs, by, ext.as_deref(), limit)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&items).map_err(|e| Error::Cli(e.to_string()))?
                );
            } else {
                for item in items {
                    println!("{:>11}  {}", format_size(item.bytes), item.path);
                }
            }
            Ok(Exit::Ok)
        }
        Command::Export {
            snapshot,
            dirs,
            min_size,
            ext,
            limit,
            out,
        } => {
            let conn = require_ledger(&paths, &config)?;
            let opts = ExportOptions {
                dirs,
                min_size,
                ext,
                limit,
            };
            if let Some(out_path) = out {
                let rows = export_csv_file(&conn, snapshot, &opts, &out_path)?;
                println!("exported {rows} row(s) to {}", out_path.display());
            } else {
                let stdout = std::io::stdout();
                let mut handle = stdout.lock();
                write_csv(&conn, snapshot, &opts, &mut handle)?;
            }
            Ok(Exit::Ok)
        }
        Command::Search {
            snapshot,
            pattern,
            dirs,
            ext,
            min_size,
            max_size,
            limit,
            json,
        } => {
            let conn = require_ledger(&paths, &config)?;
            let opts = SearchOptions {
                pattern,
                dirs,
                ext,
                min_size,
                max_size,
                limit,
            };
            let hits = search_snapshot(&conn, snapshot, &opts)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&hits).map_err(|e| Error::Cli(e.to_string()))?
                );
            } else {
                for hit in hits {
                    println!("{:>11}  {}", format_size(hit.bytes), hit.path);
                }
            }
            Ok(Exit::Ok)
        }
        Command::Stats {
            snapshot,
            top_ext,
            json,
        } => {
            let conn = require_ledger(&paths, &config)?;
            let stats = query_stats(&conn, snapshot, top_ext)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&stats).map_err(|e| Error::Cli(e.to_string()))?
                );
            } else {
                println!(
                    "snapshot #{} {} ({}) files={} dirs={} size={}",
                    stats.snapshot_id,
                    stats.volume,
                    stats.root,
                    stats.total_files,
                    stats.total_dirs,
                    format_size(stats.total_bytes),
                );
                if !stats.extensions.is_empty() {
                    println!("extensions:");
                    for ext in &stats.extensions {
                        println!(
                            "  {:<12} {:>11} ({:>5.1}%)  {} files",
                            ext.ext,
                            format_size(ext.bytes),
                            ext.share_pct,
                            ext.files
                        );
                    }
                }
                println!("age:");
                for bucket in &stats.age_buckets {
                    println!(
                        "  {:<8} {:>11}  {} files",
                        bucket.label,
                        format_size(bucket.bytes),
                        bucket.files
                    );
                }
                println!("note: {}", crate::fmt::SIZE_NOTE);
            }
            Ok(Exit::Ok)
        }
        Command::Tree {
            snapshot,
            out,
            depth,
        } => {
            let conn = require_ledger(&paths, &config)?;
            write_tree_file(&conn, snapshot, &out, depth)?;
            println!("wrote treemap {}", out.display());
            Ok(Exit::Ok)
        }
        Command::Prune {
            keep,
            volume,
            yes,
            dry_run,
            json,
        } => {
            let keep = keep.unwrap_or(config.snapshots_keep);
            if !(1..=12).contains(&keep) {
                return Err(Error::Cli("--keep must be between 1 and 12".into()));
            }
            let volume = volume.as_deref().map(volume_key).transpose()?;
            let conn =
                db::open_and_migrate_with(&paths.db, &paths.locks, config.busy_timeout_ms, harden)?;
            if yes {
                let deleted = db::retention::prune_completed(&conn, volume.as_deref(), keep)?;
                if json {
                    println!(
                        "{}",
                        serde_json::json!({ "deleted_snapshots": deleted, "keep": keep })
                    );
                } else {
                    println!(
                        "pruned {deleted} snapshot(s), kept latest {keep} complete per volume and root"
                    );
                }
                return Ok(Exit::Ok);
            }
            let plan = db::retention::plan_prune(&conn, volume.as_deref(), keep)?;
            if json {
                println!(
                    "{}",
                    serde_json::json!({ "dry_run": dry_run, "keep": keep, "candidates": plan })
                );
            } else {
                println!(
                    "would delete {} snapshot(s), keeping latest {keep} complete per volume and root",
                    plan.len()
                );
                for c in &plan {
                    println!(
                        "  #{:<4} {:<6} {:>11}  {}",
                        c.id,
                        c.volume,
                        format_size(c.bytes),
                        c.root
                    );
                }
            }
            if dry_run {
                Ok(Exit::Ok)
            } else {
                Err(Error::Cli("nothing deleted; pass --yes to delete these snapshots, or --dry-run to preview".into()))
            }
        }
        Command::Status { probe, json } => {
            let (code, info, running) = match db::open_read(&paths.db, config.busy_timeout_ms)? {
                Some(conn) => (
                    status_probe_exit_with_locks(&conn, &paths.locks)?,
                    db::info(&conn)?,
                    running_scans(&conn, &paths.locks)?,
                ),
                None => (Exit::Ok, db::info(&empty_ledger()?)?, Vec::new()),
            };
            if probe && !json {
                println!("probe={}", code.code());
            } else if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "probe_exit": code.code(),
                        "db": info,
                        "running": running,
                    }))
                    .map_err(|e| Error::Cli(e.to_string()))?
                );
            } else {
                println!(
                    "user_version={} snapshots={} dirs={} files={} probe_exit={}",
                    info.user_version,
                    info.counts.get("arkos_snapshots").copied().unwrap_or(0),
                    info.counts.get("arkos_dirs").copied().unwrap_or(0),
                    info.counts.get("arkos_files").copied().unwrap_or(0),
                    code.code(),
                );
                for r in &running {
                    println!("scan #{} {} {}", r.id, r.volume, r.health);
                }
            }
            if probe {
                Ok(code)
            } else {
                Ok(Exit::Ok)
            }
        }
        Command::Db { action } => match action {
            DbAction::Info { json } => {
                let info = match db::open_read(&paths.db, config.busy_timeout_ms)? {
                    Some(conn) => db::info(&conn)?,
                    None => db::info(&empty_ledger()?)?,
                };
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&info)
                            .map_err(|e| Error::Cli(e.to_string()))?
                    );
                } else {
                    println!(
                        "sqlite={} user_version={} db_bytes={} wal_bytes={} snapshots={}",
                        info.sqlite_version,
                        info.user_version,
                        info.db_bytes,
                        info.wal_bytes,
                        info.counts.get("arkos_snapshots").copied().unwrap_or(0)
                    );
                }
                Ok(Exit::Ok)
            }
            DbAction::Migrate => {
                let conn = db::open_and_migrate_with(
                    &paths.db,
                    &paths.locks,
                    config.busy_timeout_ms,
                    harden,
                )?;
                let ver: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
                println!("migrated shimatsu.sqlite user_version={ver}");
                Ok(Exit::Ok)
            }
            DbAction::Vacuum => {
                let conn = db::open_and_migrate_with(
                    &paths.db,
                    &paths.locks,
                    config.busy_timeout_ms,
                    harden,
                )?;
                let reclaimed = db::vacuum(&conn)?;
                println!("vacuum reclaimed {reclaimed} bytes");
                Ok(Exit::Ok)
            }
        },
        Command::Update {
            check,
            install,
            status,
            set_policy,
            allow_prerelease,
            no_prerelease,
            json,
        } => {
            let state_path = UpdateState::path(&paths.home);
            let mut active_policy = config.update_check;

            if let Some(ref policy_str) = set_policy {
                let mode = UpdateCheckMode::parse(policy_str)?;
                Config::set_update_check_policy(&paths.config, mode)?;
                active_policy = mode;
            }

            let prerelease_preference =
                (allow_prerelease || no_prerelease).then_some(allow_prerelease);
            let current = SemVer::parse(env!("CARGO_PKG_VERSION"))?;

            if status
                || (!check && !install && (set_policy.is_some() || prerelease_preference.is_some()))
            {
                let mut state = UpdateState::load(&state_path)?;
                if let Some(allow) = prerelease_preference {
                    state.allow_prerelease = allow;
                    state.save(&state_path)?;
                }
                let avail = available_update(&current, &state);
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "current_version": current.to_string(),
                            "policy": active_policy.to_string(),
                            "state": state,
                            "available_update": avail,
                        }))
                        .map_err(|e| Error::Cli(e.to_string()))?
                    );
                } else {
                    println!("current={} policy={}", current, active_policy);
                    if let Some(avail) = avail {
                        println!("available={} ({})", avail.version, avail.release_url);
                    } else if let Some(ref latest) = state.latest_release {
                        if !state.allow_prerelease
                            && latest.version.prerelease.is_some()
                            && latest.version > current
                        {
                            println!("latest={} (prerelease ignored)", latest.version);
                        } else {
                            println!("latest={} (up to date)", latest.version);
                        }
                    } else {
                        println!("latest=unknown");
                    }
                    if let Some(ref err) = state.last_error {
                        println!("last_error={err}");
                    }
                }
                return Ok(Exit::Ok);
            }

            let outcome = run_manual_check_with_prerelease(
                &state_path,
                active_policy,
                prerelease_preference,
            )?;
            if install {
                match outcome {
                    UpdateCheckOutcome::UpToDate => {
                        if json {
                            println!(
                                "{}",
                                serde_json::json!({
                                    "current_version": current.to_string(),
                                    "status": "up_to_date",
                                })
                            );
                        } else {
                            println!("arkos {current} is already up to date");
                        }
                        return Ok(Exit::Ok);
                    }
                    UpdateCheckOutcome::UpdateAvailable(avail) => {
                        let result = install_update(&avail.version, |phase| {
                            if !json {
                                match phase {
                                    UpdateInstallPhase::Downloading => {
                                        eprintln!("downloading arkos {}...", avail.version);
                                    }
                                    UpdateInstallPhase::Verifying => {
                                        eprintln!("verifying SHA-256 checksum...");
                                    }
                                    UpdateInstallPhase::Installing => {
                                        eprintln!("launching installer...");
                                    }
                                    UpdateInstallPhase::Error(_) | UpdateInstallPhase::Idle => {}
                                }
                            }
                        });
                        if let Err(error) = result {
                            if let Err(save_err) =
                                UpdateState::load(&state_path).and_then(|mut state| {
                                    state.last_error = Some(error.to_string());
                                    state.save(&state_path)
                                })
                            {
                                eprintln!(
                                    "arkos: warning: could not save update error state: {save_err}"
                                );
                            }
                            return Err(error);
                        }
                        if json {
                            println!(
                                "{}",
                                serde_json::json!({
                                    "current_version": current.to_string(),
                                    "installing": avail.version.to_string(),
                                    "release_url": avail.release_url,
                                })
                            );
                        } else {
                            println!("started installer for arkos {}", avail.version);
                        }
                        return Ok(Exit::Ok);
                    }
                }
            }

            match outcome {
                UpdateCheckOutcome::UpToDate => {
                    if json {
                        println!(
                            "{}",
                            serde_json::json!({
                                "current_version": current.to_string(),
                                "status": "up_to_date",
                            })
                        );
                    } else {
                        println!("arkos {current} is up to date");
                    }
                }
                UpdateCheckOutcome::UpdateAvailable(avail) => {
                    if json {
                        println!(
                            "{}",
                            serde_json::json!({
                                "current_version": current.to_string(),
                                "status": "update_available",
                                "available_update": avail,
                            })
                        );
                    } else {
                        println!(
                            "update available: {} -> {} ({})",
                            current, avail.version, avail.release_url
                        );
                    }
                }
            }
            Ok(Exit::Ok)
        }
        Command::Paths { .. } | Command::Probe | Command::Panel { .. } => unreachable!(),
    }
}

/// An in-memory ledger standing in for a ledger file that does not exist yet.
fn empty_ledger() -> Result<rusqlite::Connection> {
    rusqlite::Connection::open_in_memory().map_err(map_db_err)
}

/// Open the ledger read-only for a verb that needs a snapshot to exist.
fn require_ledger(paths: &Paths, config: &Config) -> Result<rusqlite::Connection> {
    db::open_read(&paths.db, config.busy_timeout_ms)?.ok_or_else(|| {
        Error::Input(format!(
            "no ledger at {}; run `arkos scan` first",
            paths.db.display()
        ))
    })
}

fn list_snapshots(
    conn: &rusqlite::Connection,
    volume: Option<&str>,
    limit: usize,
) -> Result<Vec<SnapshotSummary>> {
    let mut out = Vec::new();
    let sql = match volume {
        Some(_) => {
            "SELECT id, volume, root, label, mode, state, started_at, files, dirs, bytes, denied
             FROM arkos_snapshots WHERE volume = ?1 ORDER BY started_at DESC, id DESC LIMIT ?2"
        }
        None => {
            "SELECT id, volume, root, label, mode, state, started_at, files, dirs, bytes, denied
             FROM arkos_snapshots ORDER BY started_at DESC, id DESC LIMIT ?1"
        }
    };
    let mut stmt = conn.prepare(sql).map_err(map_db_err)?;
    let map_row = |r: &rusqlite::Row<'_>| {
        Ok(SnapshotSummary {
            id: r.get(0)?,
            volume: r.get(1)?,
            root: r.get(2)?,
            label: r.get(3)?,
            mode: r.get(4)?,
            state: r.get(5)?,
            started_at: r.get(6)?,
            files: r.get(7)?,
            dirs: r.get(8)?,
            bytes: r.get(9)?,
            denied: r.get(10)?,
        })
    };
    let rows = match volume {
        Some(v) => stmt.query_map(params![v, limit as i64], map_row),
        None => stmt.query_map(params![limit as i64], map_row),
    }
    .map_err(map_db_err)?;
    for r in rows {
        out.push(r.map_err(map_db_err)?);
    }
    Ok(out)
}

/// One line for `scan`'s text output when the new snapshot shows growth alerts against the one
/// before it. Any error leaves the line out: the scan itself has already succeeded.
fn growth_note(
    conn: &rusqlite::Connection,
    config: &Config,
    volume: &str,
    root: &str,
) -> Option<String> {
    let (a, count, top) = growth_summary(conn, config, volume, root)?;
    Some(format!(
        "growth: {count} folder(s) grew past the alert thresholds since #{a}, largest {} at {} (arkos alerts)",
        format_delta(top.delta_bytes),
        top.path
    ))
}

/// The earlier snapshot, the number of alerts and the largest alert for the newest pair.
fn growth_summary(
    conn: &rusqlite::Connection,
    config: &Config,
    volume: &str,
    root: &str,
) -> Option<(i64, usize, alerts::GrowthAlert)> {
    let (a, b) = alerts::latest_pair(conn, Some(volume), Some(root)).ok()??;
    let report = alerts::growth_alerts(
        conn,
        a,
        b,
        alerts::AlertOptions {
            min_bytes: config.alert_min_bytes,
            min_percent: config.alert_min_percent,
            limit: 1,
        },
    )
    .ok()?;
    let count = report.alerts.len() + report.more;
    let top = report.alerts.into_iter().next()?;
    Some((a, count, top))
}

fn check_keep(keep: u32) -> Result<u32> {
    if (1..=12).contains(&keep) {
        Ok(keep)
    } else {
        Err(Error::Cli("--keep must be between 1 and 12".into()))
    }
}

fn schedule_command(
    action: ScheduleAction,
    paths: &Paths,
    config: &Config,
    logger: &Logger,
    harden: bool,
) -> Result<Exit> {
    use schedule::{Outcome, Plan, RunRecord, State};
    match action {
        ScheduleAction::Install {
            volume,
            path,
            every,
            day,
            at,
            keep,
        } => {
            let volume = volume_key(&volume)?;
            let plan = Plan {
                volume,
                path: path.map(|p| p.to_string_lossy().into_owned()),
                every,
                day,
                at: schedule::parse_time(&at)?,
                keep: check_keep(keep.unwrap_or(config.snapshots_keep))?,
                home: paths.home.clone(),
                exe: std::env::current_exe().map_err(|source| Error::Io {
                    context: "find the arkos executable",
                    source,
                })?,
            };
            schedule::install(&plan)?;
            let mut state = State::load(&paths.home);
            state.plan = Some(plan.clone());
            state.save(&paths.home)?;
            logger.event("schedule", &format!("installed {}", schedule::TASK_NAME));
            let when = match plan.every {
                schedule::Every::Daily => format!("daily after {}", plan.at),
                schedule::Every::Weekly => format!("weekly on {:?} after {}", plan.day, plan.at),
            };
            println!(
                "installed task {} : {when}, once the machine has been idle {} minutes, on AC power",
                schedule::TASK_NAME,
                schedule::IDLE_MINUTES
            );
            println!(
                "it scans {} with the walk, unelevated, and keeps the newest {} snapshot(s)",
                plan.path.as_deref().unwrap_or(&plan.volume),
                plan.keep
            );
            Ok(Exit::Ok)
        }
        ScheduleAction::Remove => {
            let removed = schedule::remove()?;
            let mut state = State::load(&paths.home);
            let had_plan = state.plan.take().is_some();
            state.save(&paths.home)?;
            if removed {
                logger.event("schedule", &format!("removed {}", schedule::TASK_NAME));
                println!("removed task {}; its snapshots stay", schedule::TASK_NAME);
            } else if had_plan {
                println!("no task was registered; cleared the saved plan");
            } else {
                println!("no scheduled snapshot is installed");
            }
            Ok(Exit::Ok)
        }
        ScheduleAction::Status { json } => {
            let state = State::load(&paths.home);
            let registered = schedule::task_exists()?;
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "task": schedule::TASK_NAME,
                        "registered": registered,
                        "plan": state.plan,
                        "last_run": state.last_run,
                    })
                );
                return Ok(Exit::Ok);
            }
            match registered {
                Some(true) => println!("task {} is registered", schedule::TASK_NAME),
                Some(false) => println!("task {} is not registered", schedule::TASK_NAME),
                None => println!("no Task Scheduler on this system"),
            }
            match &state.plan {
                Some(plan) => println!(
                    "plan: {} {:?} at {}{}, keep {}",
                    plan.path.as_deref().unwrap_or(&plan.volume),
                    plan.every,
                    plan.at,
                    if plan.every == schedule::Every::Weekly {
                        format!(" on {:?}", plan.day)
                    } else {
                        String::new()
                    },
                    plan.keep
                ),
                None => println!("plan: none"),
            }
            match &state.last_run {
                Some(run) => println!(
                    "last run: {:?} at {}{}{}{}",
                    run.outcome,
                    run.at,
                    run.reason
                        .as_deref()
                        .map(|r| format!(" ({r})"))
                        .unwrap_or_default(),
                    run.snapshot
                        .map(|id| format!(", snapshot #{id}"))
                        .unwrap_or_default(),
                    run.alerts
                        .filter(|n| *n > 0)
                        .map(|n| format!(", {n} growth alert(s)"))
                        .unwrap_or_default()
                ),
                None => println!("last run: never"),
            }
            Ok(Exit::Ok)
        }
        ScheduleAction::Run {
            volume,
            path,
            keep,
            home: _,
        } => {
            let keep = check_keep(keep.unwrap_or(config.snapshots_keep))?;
            let record = |outcome, reason: Option<String>| RunRecord {
                at: crate::fmt::unix_now(),
                outcome,
                reason,
                snapshot: None,
                alerts: None,
                pruned: None,
            };
            let save = |run: RunRecord| {
                let mut state = State::load(&paths.home);
                state.last_run = Some(run);
                state.save(&paths.home)
            };

            let (power, screen) = schedule::probe();
            if let Some(reason) = schedule::quiet_reason(power, screen) {
                logger.event("schedule", &format!("skipped: {reason}"));
                save(record(Outcome::Skipped, Some(reason.to_owned())))?;
                println!("skipped: {reason}");
                return Ok(Exit::Ok);
            }
            let background = schedule::enter_background_mode();
            logger.event(
                "schedule",
                &format!(
                    "scan start, background mode {}",
                    if background { "on" } else { "off" }
                ),
            );

            // Stop the scan if the machine goes on battery or a fullscreen game starts. The
            // process exits; its `running` row is marked abandoned on the next open.
            let done = std::sync::Arc::new(std::sync::Mutex::new(false));
            let watch_done = done.clone();
            let watch_home = paths.home.clone();
            let watch_logs = paths.logs.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(schedule::WATCH_SECONDS));
                let (power, screen) = schedule::probe();
                let Some(reason) = schedule::quiet_reason(power, screen) else {
                    continue;
                };
                let finished = watch_done.lock().unwrap_or_else(|e| e.into_inner());
                if *finished {
                    return;
                }
                Logger::new(&watch_logs).event("schedule", &format!("stopped: {reason}"));
                let mut state = State::load(&watch_home);
                state.last_run = Some(RunRecord {
                    at: crate::fmt::unix_now(),
                    outcome: Outcome::Stopped,
                    reason: Some(reason.to_owned()),
                    snapshot: None,
                    alerts: None,
                    pruned: None,
                });
                let _ = state.save(&watch_home);
                eprintln!("stopped: {reason}");
                std::process::exit(Exit::Busy.code());
            });

            let mut conn =
                db::open_and_migrate_with(&paths.db, &paths.locks, config.busy_timeout_ms, harden)?;
            let scan = run_scan_with_progress(
                &mut conn,
                paths,
                config,
                logger,
                &volume,
                path.as_deref(),
                Some("scheduled"),
                ScanMode::Walk,
                &[],
                &mut Reporter::off(),
            );
            *done.lock().unwrap_or_else(|e| e.into_inner()) = true;
            let report = match scan {
                Ok(report) => report,
                Err(err) => {
                    logger.event("schedule", &format!("failed: {err}"));
                    save(record(Outcome::Failed, Some(err.to_string())))?;
                    return Err(err);
                }
            };
            let alerts = growth_summary(&conn, config, &report.volume, &report.root);
            if let Some((a, count, top)) = &alerts {
                logger.event(
                    "schedule",
                    &format!(
                        "growth: {count} folder(s) since #{a}, largest {} at {}",
                        format_delta(top.delta_bytes),
                        top.path
                    ),
                );
            }
            let pruned = db::retention::prune_completed(&conn, Some(&report.volume), keep)?;
            let mut run = record(Outcome::Scanned, None);
            run.snapshot = Some(report.snapshot_id);
            run.alerts = Some(alerts.as_ref().map_or(0, |(_, count, _)| *count));
            run.pruned = Some(pruned);
            save(run)?;
            println!(
                "snapshot={} files={} size={} pruned={pruned}",
                report.snapshot_id,
                report.files,
                format_size(report.bytes.min(i64::MAX as u64) as i64)
            );
            if let Some(line) = growth_note(&conn, config, &report.volume, &report.root) {
                println!("{line}");
            }
            Ok(Exit::Ok)
        }
    }
}
