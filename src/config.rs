//! Restricted TOML subset configuration loader for `arkos.toml`.

use crate::exit::{Error, Result};
use crate::paths::{atomic_write, lock_file, parent_dir};
use crate::update::UpdateCheckMode;
use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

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

impl fmt::Display for PanelTheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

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
            Self::Standard | Self::Maximized => (860.0, 580.0),
            Self::Wide => (1180.0, 760.0),
        }
    }

    pub fn starts_maximized(self) -> bool {
        matches!(self, Self::Maximized)
    }
}

impl fmt::Display for WindowPreset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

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
    pub alert_min_bytes: i64,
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
        Self::parse(&read_config(path)?)
    }

    /// Update or insert `update_check = "<mode>"` in `arkos.toml` atomically.
    pub fn set_update_check_policy(path: &Path, mode: UpdateCheckMode) -> Result<()> {
        Self::set_keys(path, &[("update_check", mode.as_str())])
    }

    /// Update or insert `panel_theme` and `window_preset` in `arkos.toml` atomically.
    pub fn set_panel_preferences(
        path: &Path,
        theme: PanelTheme,
        preset: WindowPreset,
    ) -> Result<()> {
        Self::set_keys(
            path,
            &[
                ("panel_theme", theme.as_str()),
                ("window_preset", preset.as_str()),
            ],
        )
    }

    /// Update or insert only `panel_theme` in `arkos.toml` atomically.
    pub fn set_panel_theme(path: &Path, theme: PanelTheme) -> Result<()> {
        Self::set_keys(path, &[("panel_theme", theme.as_str())])
    }

    /// Update or insert only `window_preset` in `arkos.toml` atomically.
    pub fn set_window_preset(path: &Path, preset: WindowPreset) -> Result<()> {
        Self::set_keys(path, &[("window_preset", preset.as_str())])
    }

    fn set_keys(path: &Path, updates: &[(&str, &str)]) -> Result<()> {
        let io_error = |source| Error::Io {
            context: "replace config",
            source,
        };
        fs::create_dir_all(parent_dir(path)).map_err(io_error)?;
        let _lock = lock_file(&path.with_extension("toml.lock")).map_err(io_error)?;
        let mut seen = vec![false; updates.len()];
        let mut content = String::new();
        use fmt::Write as _;
        for raw in read_config(path)?.lines() {
            let updated = uncomment(raw)
                .split_once('=')
                .and_then(|(key, _)| updates.iter().position(|(k, _)| *k == key.trim()));
            match updated {
                Some(pos) if !seen[pos] => {
                    let (key, value) = updates[pos];
                    writeln!(content, "{key} = \"{value}\"").unwrap();
                    seen[pos] = true;
                }
                Some(_) => {}
                None => writeln!(content, "{raw}").unwrap(),
            }
        }
        for ((key, value), done) in updates.iter().zip(seen) {
            if !done {
                writeln!(content, "{key} = \"{value}\"").unwrap();
            }
        }
        Self::parse(&content)?;
        atomic_write(
            path,
            content.as_bytes(),
            ".arkos.toml.tmp",
            "replace config",
        )
    }

    /// Parse a simple key=value TOML subset.
    pub fn parse(text: &str) -> Result<Self> {
        let mut cfg = Self::default();
        for (idx, raw) in text.lines().enumerate() {
            let line = uncomment(raw).trim();
            if line.is_empty() || line.starts_with('[') {
                continue;
            }
            let Some((key, val)) = line.split_once('=') else {
                return Err(Error::Cli(format!(
                    "arkos.toml:{}: expected key = value",
                    idx + 1
                )));
            };
            let (key, val) = (key.trim(), val.trim());
            match key {
                "snapshots_keep" => cfg.snapshots_keep = parse_range(key, val, 1, 12)?,
                "detail_retention_days" => {
                    cfg.detail_retention_days = parse_range(key, val, 7, 365)?;
                }
                "prefer_mft" => cfg.prefer_mft = parse_bool(key, val)?,
                "follow_junctions" if parse_bool(key, val)? => {
                    return Err(Error::Refused(
                        "follow_junctions=true is refused in M0".into(),
                    ));
                }
                "follow_junctions" => {}
                "busy_timeout_ms" => cfg.busy_timeout_ms = parse_int(key, val)?,
                "detail_over_bytes" => cfg.detail_over_bytes = parse_int(key, val)?,
                "excludes" => cfg.excludes = parse_string_array(val)?,
                "alert_min_bytes" => {
                    let n: i64 = parse_int(key, val)?;
                    if n < 1 {
                        return Err(Error::Cli("alert_min_bytes must be at least 1".into()));
                    }
                    cfg.alert_min_bytes = n;
                }
                "alert_min_percent" => cfg.alert_min_percent = parse_range(key, val, 0, 10_000)?,
                "update_check" => cfg.update_check = UpdateCheckMode::parse(strip_quotes(val)?)?,
                "panel_theme" => cfg.panel_theme = PanelTheme::parse(strip_quotes(val)?)?,
                "window_preset" => cfg.window_preset = WindowPreset::parse(strip_quotes(val)?)?,
                other => return Err(Error::Cli(format!("unknown config key: {other}"))),
            }
        }
        Ok(cfg)
    }
}

fn read_config(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(source) => Err(Error::Io {
            context: "read config",
            source,
        }),
    }
}

fn split_unquoted(text: &str, delimiter: char) -> impl Iterator<Item = &str> {
    let mut quote = None;
    text.split(move |c| {
        if quote == Some(c) {
            quote = None;
        } else if quote.is_none() && matches!(c, '\'' | '"') {
            quote = Some(c);
        }
        c == delimiter && quote.is_none()
    })
}

fn uncomment(line: &str) -> &str {
    split_unquoted(line, '#').next().unwrap_or_default()
}

fn parse_int<T: std::str::FromStr>(key: &str, val: &str) -> Result<T> {
    val.parse()
        .map_err(|_| Error::Cli(format!("{key} must be an integer")))
}

fn parse_range(key: &str, val: &str, min: u32, max: u32) -> Result<u32> {
    let n: u32 = parse_int(key, val)?;
    if !(min..=max).contains(&n) {
        return Err(Error::Cli(format!("{key} must be between {min} and {max}")));
    }
    Ok(n)
}

fn strip_quotes(val: &str) -> Result<&str> {
    quoted(val)
        .or_else(|| (!val.contains(['"', '\''])).then_some(val))
        .ok_or_else(|| Error::Cli(format!("invalid string literal: {val}")))
}

fn quoted(val: &str) -> Option<&str> {
    ['"', '\'']
        .into_iter()
        .find_map(|quote| val.strip_prefix(quote)?.strip_suffix(quote))
}

fn parse_bool(key: &str, val: &str) -> Result<bool> {
    match val {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(Error::Cli(format!("{key} must be true or false"))),
    }
}

fn parse_string_array(val: &str) -> Result<Vec<String>> {
    let inner = val
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .map(str::trim)
        .ok_or_else(|| Error::Cli("excludes must be a string array".into()))?;
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    split_unquoted(inner, ',')
        .map(str::trim)
        .map(|s| {
            quoted(s)
                .map(str::to_owned)
                .ok_or_else(|| Error::Cli(format!("invalid exclude glob literal: {s}")))
        })
        .collect()
}
