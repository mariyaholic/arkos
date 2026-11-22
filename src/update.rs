//! Release checks and verified Windows installer updates.

use crate::exit::{Error, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{SystemTime, UNIX_EPOCH};

const RELEASES_URL: &str = "https://github.com/mariyaholic/arkos/releases";
const RELEASE_TAG_PATH: &str = "/mariyaholic/arkos/releases/tag/";
const CHECKSUMS_FILE: &str = "SHA256SUMS.txt";
const HOUR: u64 = 60 * 60;
const CLOCK_SKEW_TOLERANCE: u64 = 5 * 60;
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Semantic version precedence. Build metadata is validated and discarded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Option<String>,
}

impl SemVer {
    pub fn parse(version: &str) -> Result<Self> {
        version.parse()
    }
}

fn numeric(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn identifiers_valid(value: &str, prerelease: bool) -> bool {
    value.split('.').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && !(prerelease && part.len() > 1 && part.starts_with('0') && numeric(part))
    })
}

impl FromStr for SemVer {
    type Err = Error;

    fn from_str(version: &str) -> Result<Self> {
        let invalid = || Error::Input(format!("invalid semantic version {version:?}"));
        let value = version.strip_prefix('v').unwrap_or(version);
        let value = match value.split_once('+') {
            Some((base, metadata)) if identifiers_valid(metadata, false) => base,
            Some(_) => return Err(invalid()),
            None => value,
        };
        let (core, prerelease) = match value.split_once('-') {
            Some((core, pre)) if identifiers_valid(pre, true) => (core, Some(pre.to_owned())),
            Some(_) => return Err(invalid()),
            None => (value, None),
        };
        let mut parts = core.split('.');
        let mut component = || {
            let part = parts.next().ok_or_else(invalid)?;
            if !numeric(part) || (part.len() > 1 && part.starts_with('0')) {
                return Err(invalid());
            }
            part.parse::<u64>().map_err(|_| invalid())
        };
        let version = Self {
            major: component()?,
            minor: component()?,
            patch: component()?,
            prerelease,
        };
        if parts.next().is_some() {
            return Err(invalid());
        }
        Ok(version)
    }
}

impl TryFrom<String> for SemVer {
    type Error = Error;

    fn try_from(value: String) -> Result<Self> {
        value.parse()
    }
}

impl From<SemVer> for String {
    fn from(value: SemVer) -> Self {
        value.to_string()
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(pre) = &self.prerelease {
            write!(f, "-{pre}")?;
        }
        Ok(())
    }
}

fn compare_prereleases(left: &str, right: &str) -> Ordering {
    for (left, right) in left.split('.').zip(right.split('.')) {
        let comparison = match (numeric(left), numeric(right)) {
            (true, true) => left.len().cmp(&right.len()).then_with(|| left.cmp(right)),
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => left.cmp(right),
        };
        if comparison != Ordering::Equal {
            return comparison;
        }
    }
    left.split('.').count().cmp(&right.split('.').count())
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.prerelease, &other.prerelease) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(left), Some(right)) => compare_prereleases(left, right),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateCheckMode {
    Off,
    #[default]
    Manual,
    Daily,
    Weekly,
}

impl UpdateCheckMode {
    pub fn parse(mode: &str) -> Result<Self> {
        mode.parse()
    }

    fn error_backoff(self) -> u64 {
        match self {
            Self::Weekly => 24 * HOUR,
            Self::Off | Self::Manual | Self::Daily => 6 * HOUR,
        }
    }
}

impl FromStr for UpdateCheckMode {
    type Err = Error;

    fn from_str(mode: &str) -> Result<Self> {
        match mode {
            "off" => Ok(Self::Off),
            "manual" => Ok(Self::Manual),
            "daily" => Ok(Self::Daily),
            "weekly" => Ok(Self::Weekly),
            _ => Err(Error::Cli(format!("invalid update check mode {mode:?}"))),
        }
    }
}

impl fmt::Display for UpdateCheckMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Off => "off",
            Self::Manual => "manual",
            Self::Daily => "daily",
            Self::Weekly => "weekly",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvailableUpdate {
    pub version: SemVer,
    pub release_url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UpdateInstallPhase {
    #[default]
    Idle,
    Downloading,
    Verifying,
    Installing,
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    UpToDate,
    UpdateAvailable(AvailableUpdate),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateState {
    /// Unix timestamp in seconds of the last successful check.
    pub last_checked_epoch: Option<u64>,
    pub retry_after_epoch: Option<u64>,
    pub last_error: Option<String>,
    pub latest_release: Option<AvailableUpdate>,
    pub allow_prerelease: bool,
}

impl UpdateState {
    pub fn path(home: impl AsRef<Path>) -> PathBuf {
        home.as_ref().join("update-state.json")
    }

    /// Missing state has the same behavior as a fresh installation.
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        match fs::read(path) {
            Ok(bytes) => {
                if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
                    return Err(Error::Input("update state must be a JSON object".into()));
                }
                serde_json::from_slice(&bytes)
                    .map_err(|error| Error::Input(format!("invalid update state: {error}")))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(Error::Io {
                context: "read update state",
                source,
            }),
        }
    }

    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        let directory = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|error| Error::Input(format!("could not encode update state: {error}")))?;
        let save = || -> io::Result<()> {
            fs::create_dir_all(directory)?;
            let (mut temporary, mut file) = loop {
                let temporary = directory.join(temporary_name("arkos-update-state"));
                match OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&temporary)
                {
                    Ok(file) => break (TemporaryFile(Some(temporary)), file),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error),
                }
            };
            let written = file.write_all(&bytes).and_then(|()| file.sync_all());
            drop(file);
            written?;
            fs::rename(temporary.0.as_ref().unwrap(), path)?;
            temporary.0 = None;
            Ok(())
        };
        save().map_err(|source| Error::Io {
            context: "save update state",
            source,
        })
    }
}

struct TemporaryFile(Option<PathBuf>);

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

fn since_epoch() -> std::time::Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

fn temporary_name(prefix: &str) -> String {
    format!(
        "{prefix}-{}-{}-{}",
        std::process::id(),
        since_epoch().as_nanos(),
        TEMP_SEQUENCE.fetch_add(1, Relaxed)
    )
}

pub fn should_auto_check(mode: UpdateCheckMode, state: &UpdateState, now_epoch: u64) -> bool {
    let interval = match mode {
        UpdateCheckMode::Off | UpdateCheckMode::Manual => return false,
        UpdateCheckMode::Daily => 24 * HOUR,
        UpdateCheckMode::Weekly => 7 * 24 * HOUR,
    };
    if state
        .last_checked_epoch
        .is_some_and(|last| last > now_epoch.saturating_add(CLOCK_SKEW_TOLERANCE))
    {
        return true;
    }
    if let Some(retry_after) = state
        .retry_after_epoch
        .filter(|&retry| retry <= now_epoch.saturating_add(mode.error_backoff()))
    {
        return now_epoch >= retry_after;
    }
    state
        .last_checked_epoch
        .is_none_or(|last| now_epoch.saturating_sub(last) >= interval)
}

pub fn available_update(current: &SemVer, state: &UpdateState) -> Option<AvailableUpdate> {
    state
        .latest_release
        .as_ref()
        .filter(|release| {
            release.version > *current
                && (state.allow_prerelease || release.version.prerelease.is_none())
        })
        .cloned()
}

/// Run an explicit check, keeping the previous release and recording a retry deadline on failure.
pub fn run_manual_check(
    state_path: impl AsRef<Path>,
    mode: UpdateCheckMode,
) -> Result<UpdateCheckOutcome> {
    run_manual_check_with_prerelease(state_path.as_ref(), mode, None)
}

pub(crate) fn run_manual_check_with_prerelease(
    state_path: &Path,
    mode: UpdateCheckMode,
    allow_prerelease: Option<bool>,
) -> Result<UpdateCheckOutcome> {
    let initial = UpdateState::load(state_path)?;
    let effective_allow = allow_prerelease.unwrap_or(initial.allow_prerelease);
    let current = SemVer::parse(env!("CARGO_PKG_VERSION"))?;
    let checked = check_latest_release_with_prerelease(effective_allow);
    let now = since_epoch().as_secs();
    // Reload before saving so concurrent preference updates are preserved.
    let mut state = UpdateState::load(state_path)?;
    if let Some(allow) = allow_prerelease {
        state.allow_prerelease = allow;
    }
    match checked {
        Ok((version, release_url)) => {
            state.last_checked_epoch = Some(now);
            state.retry_after_epoch = None;
            state.last_error = None;
            state.latest_release = Some(AvailableUpdate {
                version,
                release_url,
            });
            state.save(state_path)?;
            Ok(match available_update(&current, &state) {
                Some(update) => UpdateCheckOutcome::UpdateAvailable(update),
                None => UpdateCheckOutcome::UpToDate,
            })
        }
        Err(error) => {
            if state
                .last_checked_epoch
                .is_some_and(|last| last > now.saturating_add(CLOCK_SKEW_TOLERANCE))
            {
                state.last_checked_epoch = None;
            }
            state.retry_after_epoch = Some(now.saturating_add(mode.error_backoff()));
            state.last_error = Some(error.to_string());
            state.save(state_path)?;
            Err(error)
        }
    }
}

pub fn installer_asset_name(version: &SemVer) -> String {
    format!("arkos-{version}-windows-x64-setup.exe")
}

pub fn portable_asset_name(version: &SemVer) -> String {
    format!("arkos-{version}-windows-x64.zip")
}

pub fn installer_download_url(version: &SemVer) -> String {
    format!(
        "{RELEASES_URL}/download/v{version}/{}",
        installer_asset_name(version)
    )
}

pub fn checksums_download_url(version: &SemVer) -> String {
    format!("{RELEASES_URL}/download/v{version}/{CHECKSUMS_FILE}")
}

pub fn latest_release_url() -> &'static str {
    concat!("https://github.com/mariyaholic/arkos/releases", "/latest")
}

pub fn is_allowed_download_host(url: &str) -> bool {
    download_url_parts(url).is_some()
}

/// Resolve an HTTPS redirect and enforce the download allowlist.
pub fn resolve_redirect_location(base_url: &str, location: &str) -> Result<String> {
    let invalid = || Error::Refused("update redirect is outside the HTTPS allowlist".into());
    let (_, resource) = download_url_parts(base_url).ok_or_else(invalid)?;
    let url = if location.starts_with("//") {
        format!("https:{location}")
    } else if location.starts_with('/') {
        let origin = &base_url[..base_url.len() - resource.len()];
        format!("{origin}{location}")
    } else {
        location.to_owned()
    };
    if !is_allowed_download_host(&url) {
        return Err(invalid());
    }
    Ok(url)
}

fn download_url_parts(url: &str) -> Option<(&str, &str)> {
    if url.contains(|c: char| c == '\\' || c.is_whitespace() || c.is_control()) {
        return None;
    }
    let rest = url.strip_prefix("https://")?;
    let (authority, resource) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let host = authority.strip_suffix(":443").unwrap_or(authority);
    let allowed = [
        "github.com",
        "objects.githubusercontent.com",
        "release-assets.githubusercontent.com",
    ]
    .iter()
    .any(|allowed| host.eq_ignore_ascii_case(allowed));
    (allowed && safe_download_resource(resource)).then_some((host, resource))
}

fn safe_download_resource(resource: &str) -> bool {
    let path = resource
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    // Reject encoded separators and percent signs that can hide traversal after decoding.
    if ["%2f", "%5c", "%25"].iter().any(|part| path.contains(part))
        || path
            .split('/')
            .any(|segment| matches!(segment, "." | ".." | "%2e" | "%2e." | ".%2e" | "%2e%2e"))
    {
        return false;
    }
    !resource.match_indices('%').any(|(offset, _)| {
        resource
            .get(offset + 1..offset + 3)
            .and_then(|hex| u8::from_str_radix(hex, 16).ok())
            .is_some_and(|byte| byte.is_ascii_control())
    })
}

fn release_tag(url: &str) -> Option<&str> {
    let (host, path) = download_url_parts(url)?;
    if !host.eq_ignore_ascii_case("github.com") {
        return None;
    }
    path.strip_prefix(RELEASE_TAG_PATH)
}

/// Pick the highest semantic version linked from the Arkos releases Atom feed.
pub fn parse_releases_atom(mut feed: &str) -> Result<(SemVer, String)> {
    let mut latest: Option<(SemVer, &str)> = None;
    while let Some((_, markup)) = feed.split_once('<') {
        feed = markup;
        // Text in comments and CDATA can contain markup that resembles a release link.
        if let Some(end) = [("!--", "-->"), ("![CDATA[", "]]>"), ("?", "?>")]
            .into_iter()
            .find_map(|(start, end)| markup.starts_with(start).then_some(end))
        {
            let Some((_, rest)) = markup.split_once(end) else {
                break;
            };
            feed = rest;
            continue;
        }
        let Some(attributes) = markup
            .strip_prefix("link")
            .filter(|text| text.starts_with(char::is_whitespace))
        else {
            continue;
        };
        let Some(end) = attributes.find(['<', '>']) else {
            break;
        };
        if attributes.as_bytes()[end] == b'<' {
            continue;
        }
        feed = &attributes[end + 1..];
        let Some(url) = atom_link_href(&attributes[..end]) else {
            continue;
        };
        let Some(version) = release_tag(url).and_then(|tag| SemVer::parse(tag).ok()) else {
            continue;
        };
        if latest
            .as_ref()
            .is_none_or(|(highest, _)| version > *highest)
        {
            latest = Some((version, url));
        }
    }
    latest
        .map(|(version, url)| (version, url.to_owned()))
        .ok_or_else(|| Error::Input("no semantic versions in the Arkos releases feed".into()))
}

fn atom_link_href(mut attributes: &str) -> Option<&str> {
    let mut href = None;
    attributes = attributes.trim_start();
    while !attributes.is_empty() && attributes != "/" {
        let (name, value) = attributes.split_once('=')?;
        let name = name.trim_end();
        if name.is_empty() || name.contains(char::is_whitespace) {
            return None;
        }
        let value = value.trim_start();
        let quote = value.chars().next().filter(|&c| c == '"' || c == '\'')?;
        let (value, rest) = value[1..].split_once(quote)?;
        if name == "href" && href.replace(value).is_some() {
            return None;
        }
        if !rest.is_empty() && rest != "/" && !rest.starts_with(char::is_whitespace) {
            return None;
        }
        attributes = rest.trim_start();
    }
    href
}

/// Streaming SHA-256 as specified in FIPS 180-4.
pub struct Sha256 {
    state: [u32; 8],
    block: [u8; 64],
    used: usize,
    bytes: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            block: [0; 64],
            used: 0,
            bytes: 0,
        }
    }

    pub fn update(&mut self, mut bytes: &[u8]) {
        self.bytes = self.bytes.wrapping_add(bytes.len() as u64);
        if self.used != 0 {
            let take = bytes.len().min(64 - self.used);
            self.block[self.used..self.used + take].copy_from_slice(&bytes[..take]);
            self.used += take;
            if self.used < 64 {
                return;
            }
            Self::compress(&mut self.state, &self.block);
            bytes = &bytes[take..];
        }
        let (blocks, tail) = bytes.as_chunks::<64>();
        for block in blocks {
            Self::compress(&mut self.state, block);
        }
        self.block[..tail.len()].copy_from_slice(tail);
        self.used = tail.len();
    }

    pub fn finalize_hex(mut self) -> String {
        let bit_length = self.bytes.wrapping_mul(8).to_be_bytes();
        let padding_len = if self.used < 56 {
            56 - self.used
        } else {
            120 - self.used
        };
        let mut padding = [0; 64];
        padding[0] = 0x80;
        self.update(&padding[..padding_len]);
        self.update(&bit_length);

        let mut hex = String::with_capacity(64);
        for word in self.state {
            use fmt::Write as _;
            write!(hex, "{word:08x}").expect("writing to a String succeeds");
        }
        hex
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
            0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
            0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
            0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
            0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
            0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
            0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
            0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
            0xc67178f2,
        ];

        let mut words = [0; 64];
        for (word, bytes) in words.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for i in 16..64 {
            let x = words[i - 15];
            let y = words[i - 2];
            let s0 = x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3);
            let s1 = y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10);
            words[i] = words[i - 16]
                .wrapping_add(s0)
                .wrapping_add(words[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for (word, constant) in words.into_iter().zip(K) {
            let sum1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choose = (e & f) ^ (!e & g);
            let t1 = h
                .wrapping_add(sum1)
                .wrapping_add(choose)
                .wrapping_add(constant)
                .wrapping_add(word);
            let sum0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let t2 = sum0.wrapping_add(majority);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (word, result) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *word = word.wrapping_add(result);
        }
    }
}

pub fn parse_sha256sums(input: &str) -> BTreeMap<String, String> {
    input
        .trim_start_matches('\u{feff}')
        .lines()
        .filter_map(|line| {
            let (hash, suffix) = line.split_at_checked(64)?;
            let name = suffix
                .strip_prefix("  ")
                .or_else(|| suffix.strip_prefix(" *"))?;
            (valid_sha256(hash) && !name.is_empty() && !name.contains(char::is_control))
                .then(|| (name.to_owned(), hash.to_ascii_lowercase()))
        })
        .collect()
}

fn valid_sha256(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn verify_sha256(mut reader: impl Read, expected: &str) -> Result<bool> {
    if !valid_sha256(expected) {
        return Ok(false);
    }
    let mut hash = Sha256::new();
    let mut buffer = [0; 16 * 1024];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return Ok(hash.finalize_hex().eq_ignore_ascii_case(expected)),
            Ok(length) => hash.update(&buffer[..length]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(source) => {
                return Err(Error::Io {
                    context: "read SHA-256 input",
                    source,
                })
            }
        }
    }
}

pub fn check_latest_release() -> Result<(SemVer, String)> {
    check_latest_release_with_prerelease(false)
}

#[cfg(not(windows))]
pub fn check_latest_release_with_prerelease(_allow_prerelease: bool) -> Result<(SemVer, String)> {
    Err(Error::Unsupported(
        "update check/install is only available on Windows".into(),
    ))
}

#[cfg(not(windows))]
pub fn install_update(_version: &SemVer, _on_phase: impl FnMut(UpdateInstallPhase)) -> Result<()> {
    Err(Error::Unsupported(
        "update check/install is only available on Windows".into(),
    ))
}

#[cfg(windows)]
pub use windows::{check_latest_release_with_prerelease, install_update};

#[cfg(windows)]
mod windows {
    use super::*;
    use std::ffi::{c_void, OsStr};
    use std::fs::File;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use std::ptr::{null, null_mut};
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{LocalFree, ERROR_INSUFFICIENT_BUFFER};
    use windows_sys::Win32::Networking::WinHttp::*;
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_SHARE_READ,
    };
    use windows_sys::Win32::System::Threading::DETACHED_PROCESS;

    const MAX_INSTALLER_BYTES: usize = 64 * 1024 * 1024;
    const MAX_CHECKSUMS_BYTES: usize = 1024 * 1024;
    const MAX_REDIRECTS: usize = 5;
    const RELEASES_ATOM_URL: &str = "https://github.com/mariyaholic/arkos/releases.atom";

    struct HttpHandle(*mut c_void);

    impl HttpHandle {
        fn new(handle: *mut c_void, context: &'static str) -> Result<Self> {
            if handle.is_null() {
                Err(last_error(context))
            } else {
                Ok(Self(handle))
            }
        }
    }

    impl Drop for HttpHandle {
        fn drop(&mut self) {
            // A successfully opened handle is owned by exactly one wrapper.
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }

    fn last_error(context: &'static str) -> Error {
        Error::Io {
            context,
            source: io::Error::last_os_error(),
        }
    }

    fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
        value.as_ref().encode_wide().chain(Some(0)).collect()
    }

    fn session() -> Result<HttpHandle> {
        // The UTF-16 agent lives through the call. Null arguments select automatic proxy settings.
        let session = HttpHandle::new(
            unsafe {
                WinHttpOpen(
                    wide(concat!("Arkos/", env!("CARGO_PKG_VERSION"))).as_ptr(),
                    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                    null(),
                    null(),
                    0,
                )
            },
            "open WinHTTP session",
        )?;
        if unsafe { WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 15_000) } == 0 {
            return Err(last_error("set WinHTTP timeouts"));
        }
        Ok(session)
    }

    struct Response {
        request: HttpHandle,
        _connection: HttpHandle,
    }

    impl Response {
        fn send(session: &HttpHandle, method: &str, url: &str) -> Result<Self> {
            let (host, target) = download_url_parts(url).ok_or_else(|| {
                Error::Refused("update download URL is outside the HTTPS allowlist".into())
            })?;
            let target = target.split('#').next().unwrap_or_default();
            let object = if target.starts_with('/') {
                wide(target)
            } else {
                wide(format!("/{target}"))
            };

            // The connection and request own their handles. WinHTTP copies the method and object.
            let connection = HttpHandle::new(
                unsafe { WinHttpConnect(session.0, wide(host).as_ptr(), 443, 0) },
                "open WinHTTP connection",
            )?;
            let request = HttpHandle::new(
                unsafe {
                    WinHttpOpenRequest(
                        connection.0,
                        wide(method).as_ptr(),
                        object.as_ptr(),
                        null(),
                        null(),
                        null(),
                        WINHTTP_FLAG_SECURE,
                    )
                },
                "open WinHTTP request",
            )?;
            let disable = WINHTTP_DISABLE_REDIRECTS
                | WINHTTP_DISABLE_COOKIES
                | WINHTTP_DISABLE_AUTHENTICATION;
            // The option buffer is a DWORD, and both operations use a synchronous request.
            unsafe {
                if WinHttpSetOption(
                    request.0,
                    WINHTTP_OPTION_DISABLE_FEATURE,
                    (&disable as *const u32).cast(),
                    size_of::<u32>() as u32,
                ) == 0
                {
                    return Err(last_error("disable automatic WinHTTP redirects"));
                }
                if WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) == 0 {
                    return Err(last_error("send WinHTTP request"));
                }
                if WinHttpReceiveResponse(request.0, null_mut()) == 0 {
                    return Err(last_error("receive WinHTTP response"));
                }
            }
            Ok(Self {
                request,
                _connection: connection,
            })
        }

        fn status(&self) -> Result<u32> {
            let mut status = 0u32;
            let mut bytes = size_of::<u32>() as u32;
            // The numeric flag requests a DWORD and the buffer matches its size.
            if unsafe {
                WinHttpQueryHeaders(
                    self.request.0,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    null(),
                    (&mut status as *mut u32).cast(),
                    &mut bytes,
                    null_mut(),
                )
            } == 0
            {
                return Err(last_error("read HTTP status"));
            }
            Ok(status)
        }

        fn location(&self) -> Result<String> {
            let query = |buffer: *mut c_void, bytes: &mut u32| {
                // The initial null buffer sizes the header. The second buffer holds UTF-16.
                unsafe {
                    WinHttpQueryHeaders(
                        self.request.0,
                        WINHTTP_QUERY_LOCATION,
                        null(),
                        buffer,
                        bytes,
                        null_mut(),
                    )
                }
            };
            let mut bytes = 0;
            if query(null_mut(), &mut bytes) != 0 {
                return Err(Error::Input("empty release redirect Location".into()));
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
                return Err(Error::Io {
                    context: "size HTTP Location header",
                    source: error,
                });
            }
            let mut value = vec![0u16; (bytes as usize).div_ceil(size_of::<u16>())];
            if query(value.as_mut_ptr().cast(), &mut bytes) == 0 {
                return Err(last_error("read HTTP Location header"));
            }
            String::from_utf16(&value[..bytes as usize / size_of::<u16>()])
                .map_err(|_| Error::Input("release redirect Location is not valid UTF-16".into()))
        }

        fn read(&self, buffer: &mut [u8]) -> Result<usize> {
            let mut read = 0;
            // WinHTTP writes at most the supplied buffer length and reports the number received.
            if unsafe {
                WinHttpReadData(
                    self.request.0,
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    &mut read,
                )
            } == 0
            {
                return Err(last_error("read WinHTTP download"));
            }
            Ok(read as usize)
        }
    }

    fn is_redirect(status: u32) -> bool {
        matches!(status, 301 | 302 | 303 | 307 | 308)
    }

    fn head_latest_release() -> Result<(SemVer, String)> {
        let session = session()?;
        let response = Response::send(&session, "HEAD", latest_release_url())?;
        let status = response.status()?;
        if !is_redirect(status) {
            return Err(Error::Input(format!(
                "latest release returned HTTP {status}"
            )));
        }

        let url = resolve_redirect_location(latest_release_url(), &response.location()?)?;
        let tag = release_tag(&url)
            .and_then(|tag| tag.strip_prefix('v'))
            .ok_or_else(|| Error::Input("unexpected latest Arkos release Location".into()))?;
        let version = SemVer::parse(tag)?;
        if version.to_string() != tag {
            return Err(Error::Input("noncanonical Arkos release tag".into()));
        }
        Ok((version, url))
    }

    pub fn check_latest_release_with_prerelease(
        allow_prerelease: bool,
    ) -> Result<(SemVer, String)> {
        if !allow_prerelease {
            return head_latest_release();
        }
        let mut feed = Vec::new();
        download(RELEASES_ATOM_URL, MAX_CHECKSUMS_BYTES, |chunk| {
            feed.extend_from_slice(chunk);
            Ok(())
        })?;
        let feed = std::str::from_utf8(&feed)
            .map_err(|_| Error::Input("Arkos releases feed is not valid UTF-8".into()))?;
        parse_releases_atom(feed)
    }

    fn download(
        url: &str,
        max_bytes: usize,
        mut on_chunk: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        if !is_allowed_download_host(url) {
            return Err(Error::Refused("invalid update download host".into()));
        }
        let session = session()?;
        let mut url = url.to_owned();
        for redirects in 0..=MAX_REDIRECTS {
            let response = Response::send(&session, "GET", &url)?;
            let status = response.status()?;
            if is_redirect(status) {
                let target = resolve_redirect_location(&url, &response.location()?)?;
                if redirects == MAX_REDIRECTS {
                    return Err(Error::Refused("too many update redirects".into()));
                }
                url = target;
                continue;
            }
            if status != 200 {
                return Err(Error::Input(format!(
                    "update download returned HTTP {status}"
                )));
            }
            let mut remaining = max_bytes;
            let mut buffer = [0; 16 * 1024];
            loop {
                let length = response.read(&mut buffer)?;
                if length == 0 {
                    return Ok(());
                }
                remaining = remaining.checked_sub(length).ok_or_else(|| {
                    Error::Refused(format!("update download exceeded {max_bytes} bytes"))
                })?;
                on_chunk(&buffer[..length])?;
            }
        }
        unreachable!("redirect limit returns in the final iteration")
    }

    // The SDDL conversion is in the Authorization submodule, which Arkos does not enable.
    #[link(name = "advapi32")]
    extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            descriptor: *const u16,
            revision: u32,
            result: *mut *mut c_void,
            bytes: *mut u32,
        ) -> i32;
    }

    struct SecurityDescriptor(*mut c_void);

    impl SecurityDescriptor {
        fn owner_and_system() -> io::Result<Self> {
            let mut descriptor = null_mut();
            // Use a protected DACL and inherit the owner and SYSTEM grants into files.
            if unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide("D:P(A;OICI;GA;;;OW)(A;OICI;GA;;;SY)").as_ptr(),
                    1,
                    &mut descriptor,
                    null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(descriptor))
        }
    }

    impl Drop for SecurityDescriptor {
        fn drop(&mut self) {
            // The SDDL conversion allocates with LocalAlloc.
            unsafe { LocalFree(self.0) };
        }
    }

    struct UpdateDirectory {
        path: PathBuf,
        keep: bool,
    }

    impl UpdateDirectory {
        fn new(root: &Path) -> io::Result<Self> {
            let descriptor = SecurityDescriptor::owner_and_system()?;
            let attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor.0,
                bInheritHandle: 0,
            };
            loop {
                let path = root.join(temporary_name("arkos-update"));
                // The descriptor and UTF-16 path remain live for the call.
                if unsafe { CreateDirectoryW(wide(&path).as_ptr(), &attributes) } != 0 {
                    return Ok(Self { path, keep: false });
                }
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::AlreadyExists {
                    return Err(error);
                }
            }
        }
    }

    impl Drop for UpdateDirectory {
        fn drop(&mut self) {
            if !self.keep {
                let _ = fs::remove_dir_all(&self.path);
            }
        }
    }

    fn sweep_stale_directories(root: &Path) {
        let Ok(entries) = fs::read_dir(root) else {
            return;
        };
        let now = SystemTime::now();
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with("arkos-update-") {
                continue;
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            {
                continue;
            }
            if metadata.modified().is_ok_and(|modified| {
                now.duration_since(modified)
                    .is_ok_and(|age| age > Duration::from_secs(24 * HOUR))
            }) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }

    fn install(version: &SemVer, on_phase: &mut impl FnMut(UpdateInstallPhase)) -> Result<()> {
        if version
            .prerelease
            .as_deref()
            .is_some_and(|pre| !identifiers_valid(pre, true))
        {
            return Err(Error::Input("invalid installer version".into()));
        }

        let root = fs::canonicalize(std::env::temp_dir()).map_err(|source| Error::Io {
            context: "resolve temporary directory",
            source,
        })?;
        sweep_stale_directories(&root);
        let mut temporary = UpdateDirectory::new(&root).map_err(|source| Error::Io {
            context: "create private update directory",
            source,
        })?;
        let asset = installer_asset_name(version);
        let installer = temporary.path.join(&asset);

        on_phase(UpdateInstallPhase::Downloading);
        let mut checksums = Vec::new();
        download(
            &checksums_download_url(version),
            MAX_CHECKSUMS_BYTES,
            |chunk| {
                checksums.extend_from_slice(chunk);
                Ok(())
            },
        )?;
        let checksums = std::str::from_utf8(&checksums)
            .map_err(|_| Error::Input("update checksums are not valid UTF-8".into()))?;
        let checksums = parse_sha256sums(checksums);
        let expected = checksums
            .get(&asset)
            .ok_or_else(|| Error::Input(format!("missing SHA-256 for {asset}")))?;
        let mut file = File::create_new(&installer).map_err(|source| Error::Io {
            context: "create temporary installer",
            source,
        })?;
        download(
            &installer_download_url(version),
            MAX_INSTALLER_BYTES,
            |chunk| {
                file.write_all(chunk).map_err(|source| Error::Io {
                    context: "write temporary installer",
                    source,
                })
            },
        )?;
        drop(file);

        on_phase(UpdateInstallPhase::Verifying);
        // Keep the verified file open through process creation to deny writes and deletion.
        let verified = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&installer)
            .map_err(|source| Error::Io {
                context: "open temporary installer for verification",
                source,
            })?;
        if !verify_sha256(&verified, expected)? {
            return Err(Error::Refused(format!("SHA-256 mismatch for {asset}")));
        }

        on_phase(UpdateInstallPhase::Installing);
        Command::new(installer)
            .args([
                "/VERYSILENT",
                "/SUPPRESSMSGBOXES",
                "/NORESTART",
                "/NORESTARTAPPLICATIONS",
            ])
            .current_dir(&temporary.path)
            .creation_flags(DETACHED_PROCESS)
            .spawn()
            .map_err(|source| Error::Io {
                context: "launch verified Arkos installer",
                source,
            })?;
        temporary.keep = true;
        Ok(())
    }

    pub fn install_update(
        version: &SemVer,
        mut on_phase: impl FnMut(UpdateInstallPhase),
    ) -> Result<()> {
        let result = install(version, &mut on_phase);
        if let Err(error) = &result {
            on_phase(UpdateInstallPhase::Error(error.to_string()));
        }
        result
    }
}
