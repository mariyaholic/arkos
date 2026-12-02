//! CLI parser and command dispatcher for `arkos`.

use crate::alerts;
use crate::config::Config;
use crate::db::{self, map_db_err};
use crate::diff::diff_snapshots;
use crate::elevated;
use crate::exit::{Error, Exit, Result};
use crate::export::{export_csv_file, write_csv, ExportOptions};
use crate::fmt::{format_delta, format_size, unix_now, SIZE_NOTE};
use crate::logging::Logger;
use crate::paths::{create_new_file, PathEnvironment, Paths};
use crate::probe::{build_probe_doc, running_scans, status_probe_exit_with_locks};
use crate::progress::Reporter;
use crate::scan::{run_scan_with_progress, scan_with_finish, ScanMode};
use crate::schedule::{self, Outcome, Plan, RunRecord, State};
use crate::search::{search_snapshot, SearchOptions};
use crate::stats::query_stats;
use crate::top::{collect_rows, query_top_filtered, TopBy};
use crate::tree::write_tree_file;
use crate::update::{
    available_update, install_update, run_manual_check_with_prerelease, SemVer, UpdateCheckMode,
    UpdateCheckOutcome, UpdateInstallPhase, UpdateState,
};
use crate::volumes::volume_key;
use clap::{Parser, Subcommand};
use rusqlite::{params, Connection};
use serde::Serialize;
use serde_json::json;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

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

// Each named option defaults to a long flag. Explicit attributes handle aliases and defaults.
macro_rules! commands {
    ($(enum $enum:ident {
        $(
            $(#[$doc:meta])* $variant:ident
            $( [$($sub:ident: $sub_ty:ty),*] )?
            $( $( ($($pos:ident: $pos_ty:ty),*) )? { $($arg:ident: $ty:ty $(=> ($($attrs:tt)*))?,)* } )?
        ),* $(,)?
    })*) => {
        $(
            #[derive(Debug, Subcommand)]
            enum $enum {
                $($(#[$doc])* $variant
                    $({$(#[command(subcommand)] $sub: $sub_ty,)*})?
                    $({$($($pos: $pos_ty,)*)? $(
                        #[arg(long)]
                        $(#[arg($($attrs)*)])?
                        $arg: $ty,
                    )*})?
                ),*
            }
        )*
    };
}

commands! {
    enum ScheduleAction {
        /// Register a daily or weekly quiet snapshot in Windows Task Scheduler.
        Install {
            volume: String => (help = "Drive letter or folder to scan."),
            path: Option<PathBuf> => (help = "Limit the scan to a subfolder."),
            every: schedule::Every => (value_enum, default_value_t = schedule::Every::Daily),
            day: schedule::Weekday => (value_enum, default_value_t = schedule::Weekday::Sun, help = "Day for a weekly task."),
            at: String => (default_value = "03:00", help = "Local start time in 24-hour format. The task waits for idle."),
            keep: Option<u32> => (help = "Completed snapshots to keep. Defaults to snapshots_keep."),
        },
        /// Remove the task and keep its snapshots.
        Remove,
        /// Show the scheduled plan, task registration and last run.
        Status {
            json: bool,
        },
        /// Take a quiet snapshot now and prune to --keep. The task runs this command.
        Run {
            volume: String,
            path: Option<PathBuf>,
            keep: Option<u32>,
            home: Option<PathBuf> => (help = "Data folder recorded by schedule install."),
        },
    }

    enum Command {
        /// Scan a volume or folder into shimatsu.sqlite.
        Scan {
            volume: String,
            path: Option<PathBuf>,
            label: Option<String>,
            mode: ScanMode => (value_enum, default_value_t = ScanMode::Auto),
            experimental: bool => (help = "Allow the experimental NTFS MFT reader."),
            excludes: Vec<String> => (long = "exclude"),
            json: bool,
        },
        /// List snapshots newest first.
        List {
            volume: Option<String>,
            limit: usize => (default_value_t = 20),
            json: bool,
        },
        /// Compare two completed snapshots.
        Diff (a: i64, b: i64) {
            min_size: i64 => (default_value_t = 0),
            top: usize => (default_value_t = 50),
            out: Option<PathBuf>,
            json: bool,
        },
        /// Show folder growth between snapshots of the same root. Defaults to the newest pair.
        Alerts {
            volume: Option<String>,
            root: Option<String> => (help = "Scan root as shown by arkos list."),
            from: Option<i64> => (requires = "to"),
            to: Option<i64> => (requires = "from"),
            min_bytes: Option<i64> => (help = "Minimum growth in bytes. Defaults to alert_min_bytes."),
            min_percent: Option<u32> => (help = "Minimum percent growth. Defaults to alert_min_percent."),
            limit: usize => (default_value_t = 20),
            json: bool,
        },
        /// Show the largest, oldest or most populated entries.
        Top {
            snapshot: i64,
            by: TopBy => (value_enum, default_value_t = TopBy::Size),
            dirs: bool,
            ext: Option<String> => (help = "File extension such as mp4, tar.gz, or (none)."),
            limit: usize => (default_value_t = 20),
            json: bool,
        },
        /// Export a completed snapshot to RFC 4180 CSV.
        Export {
            snapshot: i64,
            dirs: bool,
            min_size: i64 => (default_value_t = 0),
            ext: Option<String>,
            limit: Option<usize>,
            out: Option<PathBuf> => (help = "CSV destination. Defaults to stdout."),
        },
        /// Find files or folders by glob or substring.
        Search (pattern: String) {
            snapshot: i64,
            dirs: bool,
            ext: Option<String>,
            min_size: i64 => (default_value_t = 0),
            max_size: Option<i64>,
            limit: usize => (default_value_t = 50),
            json: bool,
        },
        /// Show extension and file age statistics.
        Stats {
            snapshot: i64,
            top_ext: usize => (default_value_t = 15),
            json: bool,
        },
        /// Export a self-contained HTML treemap.
        Tree {
            snapshot: i64,
            out: PathBuf,
            depth: i32 => (default_value_t = 4),
        },
        /// Manage scheduled quiet snapshots.
        Schedule [action: ScheduleAction],
        /// Open the desktop panel.
        Panel {
            theme: Option<String> => (help = "Dark or light theme override."),
            preset: Option<String> => (visible_alias = "size", alias = "window-preset", help = "Window preset override (compact, standard, wide, maximized)."),
            snapshot: Option<i64> => (help = "Completed snapshot to open."),
            tab: Option<String> => (visible_alias = "view", help = "Treemap, search, stats, or settings tab."),
            color: Option<String> => (value_name = "MODE", help = "Colour by depth, age, or file type."),
            screenshot: Option<PathBuf> => (value_name = "PNG", help = "Save a PNG and close."),
        },
        /// Keep the newest completed snapshots per volume and root.
        Prune {
            keep: Option<u32>,
            volume: Option<String>,
            yes: bool,
            dry_run: bool => (conflicts_with = "yes", help = "Preview which snapshots would be deleted."),
            json: bool,
        },
        /// Show ledger health. --probe exits 0, 3, or 6.
        Status {
            probe: bool,
            json: bool,
        },
        /// Inspect or maintain shimatsu.sqlite.
        Db [action: DbAction],
        /// Check for, configure, or install GitHub Release updates.
        Update {
            check: bool => (help = "Check GitHub Releases for a newer version."),
            install: bool => (help = "Verify SHA-256 and run the Windows installer."),
            status: bool => (conflicts_with_all = ["check", "install"], help = "Show cached update state and policy."),
            set_policy: Option<String> => (help = "Save off, manual, daily, or weekly in arkos.toml."),
            allow_prerelease: bool => (conflicts_with = "no_prerelease", help = "Include prerelease versions."),
            no_prerelease: bool => (conflicts_with = "allow_prerelease", help = "Ignore prerelease versions."),
            json: bool,
        },
        /// Show resolved filesystem paths.
        Paths {
            json: bool,
        },
        /// Print the M0 capabilities and budgets as JSON.
        Probe,
    }

    enum DbAction {
        Info {
            json: bool,
        },
        Migrate,
        Vacuum,
    }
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

fn json_text<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string_pretty(value).map_err(|e| Error::Cli(e.to_string()))
}

fn print_json<T: Serialize>(value: &T) -> Result<()> {
    println!("{}", json_text(value)?);
    Ok(())
}

macro_rules! output {
    ($json:expr, $value:expr, $text:block) => {
        if $json {
            print_json(&$value)?;
        } else {
            $text
        }
    };
    (compact $json:expr, $value:expr, $text:block) => {
        if $json {
            println!("{}", $value);
        } else {
            $text
        }
    };
}

/// Entrypoint returning the numeric 0..=6 exit code.
pub fn run() -> Exit {
    try_run().unwrap_or_else(|err| {
        eprintln!("arkos: {err}");
        err.exit()
    })
}

fn try_run() -> Result<Exit> {
    let command = Cli::parse().command;
    #[cfg(not(feature = "panel"))]
    if matches!(command, Command::Panel { .. }) {
        return Err(Error::Unsupported(
            "the desktop panel requires a build with --features panel".into(),
        ));
    }
    if matches!(command, Command::Probe) {
        print_json(&build_probe_doc())?;
        return Ok(Exit::Ok);
    }
    let mut env = PathEnvironment::capture();
    if let Command::Schedule {
        action: ScheduleAction::Run {
            home: Some(home), ..
        },
    } = &command
    {
        env.vars
            .insert("ARKOS_HOME".into(), home.clone().into_os_string());
    }
    let paths = Paths::resolve(&env)?;
    let pinned = elevated::enter(&paths, &elevated::data_chain(&paths, &env))?;
    let config = Config::load(&paths.config)?;

    #[cfg(feature = "panel")]
    if let Command::Panel {
        theme,
        preset,
        snapshot,
        tab,
        color,
        screenshot,
    } = command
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

    if let Command::Paths { json } = command {
        output!(json, paths, {
            println!("home   {}", paths.home.display());
            println!("db     {}", paths.db.display());
            println!("locks  {}", paths.locks.display());
            println!("config {}", paths.config.display());
            println!("logs   {}", paths.logs.display());
        });
        return Ok(Exit::Ok);
    }
    paths.ensure_dirs()?;
    let logger = Logger::new(&paths.logs);
    let read = || db::open_read(&paths.db, config.busy_timeout_ms);
    let write = || {
        db::open_and_migrate_with(
            &paths.db,
            &paths.locks,
            config.busy_timeout_ms,
            pinned.is_active(),
        )
    };
    let ledger = || {
        read()?.ok_or_else(|| {
            Error::Input(format!(
                "no ledger at {}; run `arkos scan` first",
                paths.db.display()
            ))
        })
    };

    match command {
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
                        "--mode mft is experimental; pass --experimental to use it, or use --mode walk".into(),
                    ));
                }
                eprintln!("note: the MFT reader is experimental and untested; compare it with --mode walk (scripts/compare-mft.ps1)");
            }
            let mut conn = write()?;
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
                &mut Reporter::auto(json),
            )?;
            output!(json, report, {
                println!(
                    "snapshot={} volume={} mode={} dirs={} files={} size={} scan_ms={} rollup_ms={}",
                    report.snapshot_id, report.volume, report.mode, report.dirs, report.files,
                    format_size(report.bytes.min(i64::MAX as u64) as i64), report.scan_ms, report.rollup_ms
                );
                println!("placeholders={}", report.placeholders);
                if let Some(warning) = report.warning {
                    println!("warning: {warning}");
                }
                println!("note: {SIZE_NOTE}");
                print_growth(growth_summary(&conn, &config, &report.volume, &report.root).as_ref());
            });
        }
        Command::Schedule { action } => schedule_command(action, &paths, &config, &logger, write)?,
        Command::List {
            volume,
            limit,
            json,
        } => {
            let volume = volume.as_deref().map(volume_key).transpose()?;
            let rows = read()?
                .map(|conn| list_snapshots(&conn, volume.as_deref(), limit))
                .transpose()?
                .unwrap_or_default();
            output!(json, rows, {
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
            });
        }
        Command::Diff {
            a,
            b,
            min_size,
            top,
            out,
            json,
        } => {
            let report = diff_snapshots(&ledger()?, a, b, min_size, top)?;
            if let Some(path) = out {
                let text = json_text(&report)?;
                create_new_file(
                    &path,
                    true,
                    "output file already exists",
                    "create diff output",
                )?
                .write_all(text.as_bytes())
                .map_err(|source| Error::Io {
                    context: "write diff output",
                    source,
                })?;
            } else {
                output!(json, report, {
                    println!(
                        "diff #{} -> #{} ({})",
                        report.snapshot_a, report.snapshot_b, report.volume
                    );
                    for (entry, kind, delta, path) in report
                        .dirs
                        .iter()
                        .map(|d| ("dir ", d.kind, d.delta_bytes, &d.path))
                        .chain(
                            report
                                .files
                                .iter()
                                .map(|f| ("file", f.kind, f.delta_bytes, &f.path)),
                        )
                    {
                        println!(
                            "{entry} {:<7} {:>11}  {path}",
                            format!("{kind:?}"),
                            format_delta(delta)
                        );
                    }
                });
            }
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
            let conn = ledger()?;
            let volume = volume.as_deref().map(volume_key).transpose()?;
            let (a, b) = match from.zip(to) {
                Some(pair) => pair,
                None => alerts::latest_pair(&conn, volume.as_deref(), root.as_deref())?
                    .ok_or_else(|| Error::Input(
                        "growth alerts need two completed snapshots of the same volume and root".into()
                    ))?,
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
            output!(json, report, {
                let size = format_size(report.min_bytes);
                println!(
                    "growth #{a} -> #{b} ({} {}), at least {size} and {}%",
                    report.volume, report.root, report.min_percent
                );
                if report.alerts.is_empty() {
                    println!("no folder grew past the thresholds");
                }
                for alert in &report.alerts {
                    let pct = alert
                        .percent
                        .map_or_else(|| "new".to_owned(), |p| format!("+{p:.0}%"));
                    println!(
                        "{:>11} {pct:>7}  {}",
                        format_delta(alert.delta_bytes),
                        alert.path
                    );
                }
                if report.more > 0 {
                    println!("... {} more (raise --limit)", report.more);
                }
            });
        }
        Command::Top {
            snapshot,
            by,
            dirs,
            ext,
            limit,
            json,
        } => {
            let items = query_top_filtered(&ledger()?, snapshot, dirs, by, ext.as_deref(), limit)?;
            output!(json, items, {
                for item in items {
                    println!("{:>11}  {}", format_size(item.bytes), item.path);
                }
            });
        }
        Command::Export {
            snapshot,
            dirs,
            min_size,
            ext,
            limit,
            out,
        } => {
            let conn = ledger()?;
            let opts = ExportOptions {
                dirs,
                min_size,
                ext,
                limit,
            };
            if let Some(path) = out {
                let rows = export_csv_file(&conn, snapshot, &opts, &path)?;
                println!("exported {rows} row(s) to {}", path.display());
            } else {
                write_csv(&conn, snapshot, &opts, io::stdout().lock())?;
            }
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
            let hits = search_snapshot(
                &ledger()?,
                snapshot,
                &SearchOptions {
                    pattern,
                    dirs,
                    ext,
                    min_size,
                    max_size,
                    limit,
                },
            )?;
            output!(json, hits, {
                for hit in hits {
                    println!("{:>11}  {}", format_size(hit.bytes), hit.path);
                }
            });
        }
        Command::Stats {
            snapshot,
            top_ext,
            json,
        } => {
            let stats = query_stats(&ledger()?, snapshot, top_ext)?;
            output!(json, stats, {
                println!(
                    "snapshot #{} {} ({}) files={} dirs={} size={}",
                    stats.snapshot_id,
                    stats.volume,
                    stats.root,
                    stats.total_files,
                    stats.total_dirs,
                    format_size(stats.total_bytes)
                );
                if !stats.extensions.is_empty() {
                    println!("extensions:");
                }
                for ext in &stats.extensions {
                    println!(
                        "  {:<12} {:>11} ({:>5.1}%)  {} files",
                        ext.ext,
                        format_size(ext.bytes),
                        ext.share_pct,
                        ext.files
                    );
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
                println!("note: {SIZE_NOTE}");
            });
        }
        Command::Tree {
            snapshot,
            out,
            depth,
        } => {
            write_tree_file(&ledger()?, snapshot, &out, depth)?;
            println!("wrote treemap {}", out.display());
        }
        Command::Prune {
            keep,
            volume,
            yes,
            dry_run,
            json,
        } => {
            let keep = check_keep(keep.unwrap_or(config.snapshots_keep))?;
            let volume = volume.as_deref().map(volume_key).transpose()?;
            let conn = write()?;
            if yes {
                let deleted = db::retention::prune_completed(&conn, volume.as_deref(), keep)?;
                output!(compact json, json!({ "deleted_snapshots": deleted, "keep": keep }), {
                    println!("pruned {deleted} snapshot(s), kept latest {keep} complete per volume and root");
                });
            } else {
                let plan = db::retention::plan_prune(&conn, volume.as_deref(), keep)?;
                output!(compact json, json!({ "dry_run": dry_run, "keep": keep, "candidates": plan }), {
                    println!("would delete {} snapshot(s), keeping latest {keep} complete per volume and root", plan.len());
                    for c in &plan {
                        println!("  #{:<4} {:<6} {:>11}  {}", c.id, c.volume, format_size(c.bytes), c.root);
                    }
                });
                if !dry_run {
                    return Err(Error::Cli("nothing deleted; pass --yes to delete these snapshots, or --dry-run to preview".into()));
                }
            }
        }
        Command::Status { probe, json } => {
            let (code, info, running) = match read()? {
                Some(conn) => (
                    status_probe_exit_with_locks(&conn, &paths.locks)?,
                    db::info(&conn)?,
                    running_scans(&conn, &paths.locks)?,
                ),
                None => (Exit::Ok, db::info(&empty_ledger()?)?, Vec::new()),
            };
            if json {
                print_json(&json!({ "probe_exit": code.code(), "db": info, "running": running }))?;
            } else if probe {
                println!("probe={}", code.code());
            } else {
                println!(
                    "user_version={} snapshots={} dirs={} files={} probe_exit={}",
                    info.user_version,
                    info.counts.get("arkos_snapshots").copied().unwrap_or(0),
                    info.counts.get("arkos_dirs").copied().unwrap_or(0),
                    info.counts.get("arkos_files").copied().unwrap_or(0),
                    code.code()
                );
                for r in &running {
                    println!("scan #{} {} {}", r.id, r.volume, r.health);
                }
            }
            if probe {
                return Ok(code);
            }
        }
        Command::Db { action } => match action {
            DbAction::Info { json } => {
                let conn = match read()? {
                    Some(conn) => conn,
                    None => empty_ledger()?,
                };
                let info = db::info(&conn)?;
                output!(json, info, {
                    println!(
                        "sqlite={} user_version={} db_bytes={} wal_bytes={} snapshots={}",
                        info.sqlite_version,
                        info.user_version,
                        info.db_bytes,
                        info.wal_bytes,
                        info.counts.get("arkos_snapshots").copied().unwrap_or(0)
                    );
                });
            }
            DbAction::Migrate => {
                let ver: u32 = write()?.pragma_query_value(None, "user_version", |r| r.get(0))?;
                println!("migrated shimatsu.sqlite user_version={ver}");
            }
            DbAction::Vacuum => println!("vacuum reclaimed {} bytes", db::vacuum(&write()?)?),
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
            let policy = match set_policy.as_deref() {
                Some(value) => {
                    let mode = UpdateCheckMode::parse(value)?;
                    Config::set_update_check_policy(&paths.config, mode)?;
                    mode
                }
                None => config.update_check,
            };
            let prerelease = (allow_prerelease || no_prerelease).then_some(allow_prerelease);
            let cached =
                status || (!check && !install && (set_policy.is_some() || prerelease.is_some()));
            update_command(&paths, policy, prerelease, cached, install, json)?;
        }
        Command::Paths { .. } | Command::Probe | Command::Panel { .. } => unreachable!(),
    }
    Ok(Exit::Ok)
}

fn update_command(
    paths: &Paths,
    policy: UpdateCheckMode,
    prerelease: Option<bool>,
    cached: bool,
    install: bool,
    json: bool,
) -> Result<()> {
    let state_path = UpdateState::path(&paths.home);
    let current = SemVer::parse(env!("CARGO_PKG_VERSION"))?;
    if cached {
        let mut state = UpdateState::load(&state_path)?;
        if let Some(allow) = prerelease {
            state.allow_prerelease = allow;
            state.save(&state_path)?;
        }
        let available = available_update(&current, &state);
        if json {
            return print_json(&json!({
                "current_version": current.to_string(), "policy": policy.to_string(),
                "state": state, "available_update": available,
            }));
        }
        println!("current={current} policy={policy}");
        if let Some(release) = available {
            println!("available={} ({})", release.version, release.release_url);
        } else if let Some(latest) = state.latest_release {
            let status = if !state.allow_prerelease
                && latest.version.prerelease.is_some()
                && latest.version > current
            {
                "prerelease ignored"
            } else {
                "up to date"
            };
            println!("latest={} ({status})", latest.version);
        } else {
            println!("latest=unknown");
        }
        if let Some(error) = state.last_error {
            println!("last_error={error}");
        }
        return Ok(());
    }

    let outcome = run_manual_check_with_prerelease(&state_path, policy, prerelease)?;
    match outcome {
        UpdateCheckOutcome::UpToDate => output!(compact json, json!({
            "current_version": current.to_string(), "status": "up_to_date",
        }), {
            let already = if install { "already " } else { "" };
            println!("arkos {current} is {already}up to date");
        }),
        UpdateCheckOutcome::UpdateAvailable(release) if install => {
            let version = &release.version;
            let result = install_update(version, |phase| {
                if json {
                    return;
                }
                match phase {
                    UpdateInstallPhase::Downloading => eprintln!("downloading arkos {version}..."),
                    UpdateInstallPhase::Verifying => eprintln!("verifying SHA-256 checksum..."),
                    UpdateInstallPhase::Installing => eprintln!("launching installer..."),
                    UpdateInstallPhase::Error(_) | UpdateInstallPhase::Idle => {}
                }
            });
            result.inspect_err(|error| {
                let saved = UpdateState::load(&state_path).and_then(|mut state| {
                    state.last_error = Some(error.to_string());
                    state.save(&state_path)
                });
                if let Err(save_err) = saved {
                    eprintln!("arkos: warning: could not save update error state: {save_err}");
                }
            })?;
            output!(compact json, json!({
                "current_version": current.to_string(), "installing": version.to_string(),
                "release_url": release.release_url,
            }), {
                println!("started installer for arkos {version}");
            });
        }
        UpdateCheckOutcome::UpdateAvailable(release) => output!(compact json, json!({
            "current_version": current.to_string(), "status": "update_available",
            "available_update": release,
        }), {
            println!("update available: {current} -> {} ({})", release.version, release.release_url);
        }),
    }

    Ok(())
}

fn empty_ledger() -> Result<Connection> {
    Connection::open_in_memory().map_err(map_db_err)
}

fn list_snapshots(
    conn: &Connection,
    volume: Option<&str>,
    limit: usize,
) -> Result<Vec<SnapshotSummary>> {
    let sql = "SELECT id, volume, root, label, mode, state, started_at, files, dirs, bytes, denied
               FROM arkos_snapshots WHERE (?2 IS NULL OR volume = ?2)
               ORDER BY started_at DESC, id DESC LIMIT ?1";
    collect_rows(conn, sql, params![limit as i64, volume], |r| {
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
    })
}

fn print_growth(growth: Option<&(i64, usize, alerts::GrowthAlert)>) {
    if let Some((a, count, top)) = growth {
        println!(
            "growth: {count} folder(s) grew past the alert thresholds since #{a}, largest {} at {} (arkos alerts)",
            format_delta(top.delta_bytes), top.path
        );
    }
}

fn growth_summary(
    conn: &Connection,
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
    Some((a, count, report.alerts.into_iter().next()?))
}

fn check_keep(keep: u32) -> Result<u32> {
    (1..=12)
        .contains(&keep)
        .then_some(keep)
        .ok_or_else(|| Error::Cli("--keep must be between 1 and 12".into()))
}

fn schedule_command(
    action: ScheduleAction,
    paths: &Paths,
    config: &Config,
    logger: &Logger,
    open: impl FnOnce() -> Result<Connection>,
) -> Result<()> {
    let home = &paths.home;
    let task = schedule::TASK_NAME;
    let schedule_log = |line: &str| logger.event("schedule", line);
    match action {
        ScheduleAction::Install {
            volume,
            path,
            every,
            day,
            at,
            keep,
        } => {
            let plan = Plan {
                volume: volume_key(&volume)?,
                path: path.map(|p| p.to_string_lossy().into_owned()),
                every,
                day,
                at: schedule::parse_time(&at)?,
                keep: check_keep(keep.unwrap_or(config.snapshots_keep))?,
                home: home.clone(),
                exe: std::env::current_exe().map_err(|source| Error::Io {
                    context: "find the arkos executable",
                    source,
                })?,
            };
            schedule::install(&plan)?;
            let mut state = State::load(home);
            state.plan = Some(plan);
            state.save(home)?;
            schedule_log(&format!("installed {task}"));
            let plan = state.plan.expect("installed plan");
            let when = match plan.every {
                schedule::Every::Daily => format!("daily after {}", plan.at),
                schedule::Every::Weekly => format!("weekly on {:?} after {}", plan.day, plan.at),
            };
            println!(
                "installed task {task} : {when}, once the machine has been idle {} minutes, on AC power",
                schedule::IDLE_MINUTES
            );
            println!(
                "it scans {} with the walk, unelevated, and keeps the newest {} snapshot(s)",
                plan.path.as_deref().unwrap_or(&plan.volume),
                plan.keep
            );
        }
        ScheduleAction::Remove => {
            let removed = schedule::remove()?;
            let mut state = State::load(home);
            let had_plan = state.plan.take().is_some();
            state.save(home)?;
            if removed {
                schedule_log(&format!("removed {task}"));
                println!("removed task {task}; its snapshots stay");
            } else if had_plan {
                println!("no task was registered; cleared the saved plan");
            } else {
                println!("no scheduled snapshot is installed");
            }
        }
        ScheduleAction::Status { json } => {
            let State { plan, last_run } = State::load(home);
            let registered = schedule::task_exists()?;
            output!(compact json, json!({
                "task": task, "registered": registered, "plan": plan, "last_run": last_run,
            }), {
                match registered {
                    Some(true) => println!("task {task} is registered"),
                    Some(false) => println!("task {task} is not registered"),
                    None => println!("no Task Scheduler on this system"),
                }
                if let Some(Plan { path, volume, every, day, at, keep, .. }) = plan {
                    let scope = path.as_deref().unwrap_or(&volume);
                    let day = if every == schedule::Every::Weekly { format!(" on {day:?}") } else { String::new() };
                    println!("plan: {scope} {every:?} at {at}{day}, keep {keep}");
                } else {
                    println!("plan: none");
                }
                if let Some(RunRecord { at, outcome, reason, snapshot, alerts, .. }) = last_run {
                    let reason = reason.map(|r| format!(" ({r})")).unwrap_or_default();
                    let snapshot = snapshot.map(|id| format!(", snapshot #{id}")).unwrap_or_default();
                    let alerts = alerts.filter(|n| *n > 0).map(|n| format!(", {n} growth alert(s)")).unwrap_or_default();
                    println!("last run: {outcome:?} at {at}{reason}{snapshot}{alerts}");
                } else {
                    println!("last run: never");
                }
            });
        }
        ScheduleAction::Run {
            volume, path, keep, ..
        } => {
            let keep = check_keep(keep.unwrap_or(config.snapshots_keep))?;
            if let Some(reason) = quiet_reason() {
                schedule_log(&format!("skipped: {reason}"));
                record_run(home, Outcome::Skipped, reason.to_owned())?;
                println!("skipped: {reason}");
                return Ok(());
            }
            let background = if schedule::enter_background_mode() {
                "on"
            } else {
                "off"
            };
            schedule_log(&format!("scan start, background mode {background}"));

            let attempt = (|| {
                let mut watch = QuietWatch::start(paths);
                let mut conn = open()?;
                let report = scan_with_finish(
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
                    || watch.disarm(),
                )?;
                let growth = growth_summary(&conn, config, &report.volume, &report.root);
                if let Some((a, count, top)) = &growth {
                    let size = format_delta(top.delta_bytes);
                    schedule_log(&format!(
                        "growth: {count} folder(s) since #{a}, largest {size} at {}",
                        top.path
                    ));
                }
                let pruned = db::retention::prune_completed(&conn, Some(&report.volume), keep)?;
                Ok((
                    conn,
                    report,
                    growth.map_or(0, |(_, count, _)| count),
                    pruned,
                ))
            })();
            let (conn, report, alerts, pruned) = attempt.or_else(|err: Error| {
                schedule_log(&format!("failed: {err}"));
                record_run(home, Outcome::Failed, err.to_string())?;
                Err(err)
            })?;
            save_run(
                home,
                RunRecord {
                    at: unix_now(),
                    outcome: Outcome::Scanned,
                    reason: None,
                    snapshot: Some(report.snapshot_id),
                    alerts: Some(alerts),
                    pruned: Some(pruned),
                },
            )?;
            let size = format_size(report.bytes.min(i64::MAX as u64) as i64);
            println!(
                "snapshot={} files={} size={size} pruned={pruned}",
                report.snapshot_id, report.files
            );
            print_growth(growth_summary(&conn, config, &report.volume, &report.root).as_ref());
        }
    }
    Ok(())
}

fn quiet_reason() -> Option<&'static str> {
    let (power, screen) = schedule::probe();
    schedule::quiet_reason(power, screen)
}

fn record_run(home: &Path, outcome: Outcome, reason: String) -> Result<()> {
    save_run(
        home,
        RunRecord {
            at: unix_now(),
            outcome,
            reason: Some(reason),
            snapshot: None,
            alerts: None,
            pruned: None,
        },
    )
}

fn save_run(home: &Path, run: RunRecord) -> Result<()> {
    let mut state = State::load(home);
    state.last_run = Some(run);
    state.save(home)
}

struct QuietWatch {
    done: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl QuietWatch {
    fn start(paths: &Paths) -> Self {
        let done = Arc::new(AtomicBool::new(false));
        let watch_done = Arc::clone(&done);
        let (home, logs) = (paths.home.clone(), paths.logs.clone());
        let watcher = thread::spawn(move || {
            while !watch_done.load(Ordering::Acquire) {
                thread::park_timeout(Duration::from_secs(schedule::WATCH_SECONDS));
                if watch_done.load(Ordering::Acquire) {
                    break;
                }
                if let Some(reason) =
                    quiet_reason().filter(|_| !watch_done.swap(true, Ordering::AcqRel))
                {
                    Logger::new(&logs).event("schedule", &format!("stopped: {reason}"));
                    let _ = record_run(&home, Outcome::Stopped, reason.to_owned());
                    eprintln!("stopped: {reason}");
                    std::process::exit(Exit::Busy.code());
                }
            }
        });
        Self {
            done,
            thread: Some(watcher),
        }
    }

    fn disarm(&mut self) {
        self.done.store(true, Ordering::Release);
        if let Some(watcher) = self.thread.take() {
            watcher.thread().unpark();
            let _ = watcher.join();
        }
    }
}

impl Drop for QuietWatch {
    fn drop(&mut self) {
        self.disarm();
    }
}
