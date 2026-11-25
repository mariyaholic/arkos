//! Restricted TOML subset configuration loader for `arkos.toml`.

use crate::exit::{Error, Result};
use crate::update::UpdateCheckMode;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{SystemTime, UNIX_EPOCH};

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct TemporaryConfig(Option<PathBuf>);

impl Drop for TemporaryConfig {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

/// Color face for the desktop panel (Uika canon: Doloris dark, Sumimi light).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PanelTheme {
    #[default]
    Dark,
    Light,
}

impl PanelTheme {
    pub fn parse(val: &str) -> Result<Self> {
        match val.to_ascii_lowercase().as_str() {
            "dark" | "doloris" => Ok(Self::Dark),
            "light" | "sumimi" => Ok(Self::Light),
            _ => Err(Error::Cli(format!("invalid panel_theme {val:?}"))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

impl std::fmt::Display for PanelTheme {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Window size presets persisted in `arkos.toml` for the desktop panel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WindowPreset {
    Compact,
    #[default]
    Standard,
    Wide,
    Maximized,
}

impl WindowPreset {
    /// Minimum allowed desktop window size in logical pixels.
    pub const MIN_SIZE: (f32, f32) = (560.0, 400.0);

    pub fn parse(val: &str) -> Result<Self> {
        match val.to_ascii_lowercase().as_str() {
            "compact" => Ok(Self::Compact),
            "standard" => Ok(Self::Standard),
            "wide" => Ok(Self::Wide),
            "maximized" => Ok(Self::Maximized),
            _ => Err(Error::Cli(format!("invalid window_preset {val:?}"))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Standard => "standard",
            Self::Wide => "wide",
            Self::Maximized => "maximized",
        }
    }

    /// Logical inner size `(width, height)` for non-maximized presets (and restore size for Maximized).
    pub fn dimensions(self) -> (f32, f32) {
        match self {
            Self::Compact => (680.0, 480.0),
            Self::Standard => (860.0, 580.0),
            Self::Wide => (1180.0, 760.0),
            Self::Maximized => (860.0, 580.0),
        }
    }

    pub fn starts_maximized(self) -> bool {
        matches!(self, Self::Maximized)
    }
}

impl std::fmt::Display for WindowPreset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Runtime configuration loaded from `arkos.toml` or defaults.
#[derive(Debug, Clone)]
pub struct Config {
    pub snapshots_keep: u32,
    pub detail_retention_days: u32,
    pub prefer_mft: bool,
    pub follow_junctions: bool,
    pub busy_timeout_ms: u64,
    pub detail_over_bytes: u64,
    pub excludes: Vec<String>,
    pub update_check: UpdateCheckMode,
    pub panel_theme: PanelTheme,
    pub window_preset: WindowPreset,
    /// Growth alerts: a folder alerts when it grew by at least this many bytes between two
    /// snapshots of the same root...
    pub alert_min_bytes: i64,
    /// ...and by at least this percent of its earlier size.
    pub alert_min_percent: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            snapshots_keep: 4,
            detail_retention_days: 90,
            prefer_mft: true,
            follow_junctions: false,
            busy_timeout_ms: 5_000,
            detail_over_bytes: 1_048_576,
            excludes: Vec::new(),
            update_check: UpdateCheckMode::Manual,
            panel_theme: PanelTheme::Dark,
            window_preset: WindowPreset::Standard,
            alert_min_bytes: 1 << 30,
            alert_min_percent: 20,
        }
    }
}

impl Config {
    /// Load configuration from `path`, returning defaults when absent.
    pub fn load(path: &Path) -> Result<Self> {
        let text = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => {
                return Err(Error::Io {
                    context: "read config",
                    source,
                })
            }
        };
        Self::parse(&text)
    }

    /// Update or insert `update_check = "<mode>"` in `arkos.toml` atomically.
    pub fn set_update_check_policy(path: &Path, mode: UpdateCheckMode) -> Result<()> {
        let existing = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(source) => {
                return Err(Error::Io {
                    context: "read config",
                    source,
                })
            }
        };
        let mut lines: Vec<String> = Vec::new();
        let mut replaced = false;
        let replacement = format!("update_check = \"{mode}\"");
        for raw in existing.lines() {
            let trimmed = raw.split('#').next().unwrap_or("").trim();
            if let Some((key, _)) = trimmed.split_once('=') {
                if key.trim() == "update_check" {
                    if !replaced {
                        lines.push(replacement.clone());
                        replaced = true;
                    }
                    continue;
                }
            }
            lines.push(raw.to_owned());
        }
        if !replaced {
            lines.push(replacement);
        }
        let mut content = lines.join("\n");
        content.push('\n');
        // Validate the resulting config before writing.
        Self::parse(&content)?;

        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|source| Error::Io {
            context: "create config directory",
            source,
        })?;
        let (mut temporary, mut file) = loop {
            let tmp_path = parent.join(format!(
                ".arkos.toml.tmp.{}.{}.{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos(),
                TEMP_SEQUENCE.fetch_add(1, Relaxed)
            ));
            match fs::File::create_new(&tmp_path) {
                Ok(file) => break (TemporaryConfig(Some(tmp_path)), file),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(source) => {
                    return Err(Error::Io {
                        context: "create temp config",
                        source,
                    });
                }
            }
        };
        let written = file
            .write_all(content.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        written.map_err(|source| Error::Io {
            context: "write temp config",
            source,
        })?;
        fs::rename(temporary.0.as_ref().unwrap(), path).map_err(|source| Error::Io {
            context: "replace config",
            source,
        })?;
        temporary.0 = None;
        Ok(())
    }

    /// Parse a simple key=value TOML subset.
    pub fn parse(text: &str) -> Result<Self> {
        let mut cfg = Self::default();
        for (idx, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() || line.starts_with('[') {
                continue;
            }
            let Some((key, val)) = line.split_once('=') else {
                return Err(Error::Cli(format!(
                    "arkos.toml:{}: expected key = value",
                    idx + 1
                )));
            };
            let key = key.trim();
            let val = val.trim();
            match key {
                "snapshots_keep" => {
                    let n: u32 = val
                        .parse()
                        .map_err(|_| Error::Cli("snapshots_keep must be an integer".into()))?;
                    if !(1..=12).contains(&n) {
                        return Err(Error::Cli("snapshots_keep must be between 1 and 12".into()));
                    }
                    cfg.snapshots_keep = n;
                }
                "detail_retention_days" => {
                    let n: u32 = val.parse().map_err(|_| {
                        Error::Cli("detail_retention_days must be an integer".into())
                    })?;
                    if !(7..=365).contains(&n) {
                        return Err(Error::Cli(
                            "detail_retention_days must be between 7 and 365".into(),
                        ));
                    }
                    cfg.detail_retention_days = n;
                }
                "prefer_mft" => {
                    cfg.prefer_mft = parse_bool(key, val)?;
                }
                "follow_junctions" => {
                    // Safety invariant: junctions are never followed in M0.
                    let requested = parse_bool(key, val)?;
                    if requested {
                        return Err(Error::Refused(
                            "follow_junctions=true is refused in M0".into(),
                        ));
                    }
                    cfg.follow_junctions = false;
                }
                "busy_timeout_ms" => {
                    cfg.busy_timeout_ms = val
                        .parse()
                        .map_err(|_| Error::Cli("busy_timeout_ms must be an integer".into()))?;
                }
                "detail_over_bytes" => {
                    cfg.detail_over_bytes = val
                        .parse()
                        .map_err(|_| Error::Cli("detail_over_bytes must be an integer".into()))?;
                }
                "excludes" => {
                    cfg.excludes = parse_string_array(val)?;
                }
                "alert_min_bytes" => {
                    let n: i64 = val
                        .parse()
                        .map_err(|_| Error::Cli("alert_min_bytes must be an integer".into()))?;
                    if n < 1 {
                        return Err(Error::Cli("alert_min_bytes must be at least 1".into()));
                    }
                    cfg.alert_min_bytes = n;
                }
                "alert_min_percent" => {
                    let n: u32 = val
                        .parse()
                        .map_err(|_| Error::Cli("alert_min_percent must be an integer".into()))?;
                    if n > 10_000 {
                        return Err(Error::Cli(
                            "alert_min_percent must be between 0 and 10000".into(),
                        ));
                    }
                    cfg.alert_min_percent = n;
                }
                "update_check" => {
                    let unquoted = strip_quotes(val)?;
                    cfg.update_check = UpdateCheckMode::parse(unquoted)?;
                }
                "panel_theme" => {
                    let unquoted = strip_quotes(val)?;
                    cfg.panel_theme = PanelTheme::parse(unquoted)?;
                }
                "window_preset" => {
                    let unquoted = strip_quotes(val)?;
                    cfg.window_preset = WindowPreset::parse(unquoted)?;
                }
                other => {
                    return Err(Error::Cli(format!("unknown config key: {other}")));
                }
            }
        }
        Ok(cfg)
    }

    /// Update or insert `panel_theme` and `window_preset` in `arkos.toml` atomically.
    pub fn set_panel_preferences(
        path: &Path,
        theme: PanelTheme,
        preset: WindowPreset,
    ) -> Result<()> {
        let existing = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(source) => {
                return Err(Error::Io {
                    context: "read config",
                    source,
                })
            }
        };
        let mut lines: Vec<String> = Vec::new();
        let mut replaced_theme = false;
        let mut replaced_preset = false;
        let theme_line = format!("panel_theme = \"{theme}\"");
        let preset_line = format!("window_preset = \"{preset}\"");
        for raw in existing.lines() {
            let trimmed = raw.split('#').next().unwrap_or("").trim();
            if let Some((key, _)) = trimmed.split_once('=') {
                match key.trim() {
                    "panel_theme" => {
                        if !replaced_theme {
                            lines.push(theme_line.clone());
                            replaced_theme = true;
                        }
                        continue;
                    }
                    "window_preset" => {
                        if !replaced_preset {
                            lines.push(preset_line.clone());
                            replaced_preset = true;
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            lines.push(raw.to_owned());
        }
        if !replaced_theme {
            lines.push(theme_line);
        }
        if !replaced_preset {
            lines.push(preset_line);
        }
        let mut content = lines.join("\n");
        content.push('\n');
        Self::parse(&content)?;

        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|source| Error::Io {
            context: "create config directory",
            source,
        })?;
        let (mut temporary, mut file) = loop {
            let seq = TEMP_SEQUENCE.fetch_add(1, Relaxed);
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let tmp_path = parent.join(format!(
                ".arkos.toml.tmp.{}.{now}.{seq}",
                std::process::id()
            ));
            match fs::File::create_new(&tmp_path) {
                Ok(file) => break (TemporaryConfig(Some(tmp_path)), file),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(source) => {
                    return Err(Error::Io {
                        context: "create temp config",
                        source,
                    })
                }
            }
        };
        file.write_all(content.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|source| Error::Io {
                context: "write temp config",
                source,
            })?;
        drop(file);
        let tmp_path = temporary.0.as_ref().expect("temporary config path");
        fs::rename(tmp_path, path).map_err(|source| Error::Io {
            context: "replace config",
            source,
        })?;
        temporary.0 = None;
        Ok(())
    }
}

fn strip_quotes(val: &str) -> Result<&str> {
    let trimmed = val.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        Ok(&trimmed[1..trimmed.len() - 1])
    } else if !trimmed.contains('"') && !trimmed.contains('\'') {
        Ok(trimmed)
    } else {
        Err(Error::Cli(format!("invalid string literal: {val}")))
    }
}

fn parse_bool(key: &str, val: &str) -> Result<bool> {
    match val {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(Error::Cli(format!("{key} must be true or false"))),
    }
}

fn parse_string_array(val: &str) -> Result<Vec<String>> {
    let trimmed = val.trim();
    if !trimmed.starts_with('[') || !trimmed.ends_with(']') {
        return Err(Error::Cli("excludes must be a string array".into()));
    }
    let inner = trimmed[1..trimmed.len() - 1].trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    inner
        .split(',')
        .map(|item| {
            let s = item.trim();
            if s.len() >= 2
                && ((s.starts_with('"') && s.ends_with('"'))
                    || (s.starts_with('\'') && s.ends_with('\'')))
            {
                Ok(s[1..s.len() - 1].to_owned())
            } else {
                Err(Error::Cli(format!("invalid exclude glob literal: {s}")))
            }
        })
        .collect()
}
