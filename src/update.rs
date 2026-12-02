//! Release checks and verified Windows installer updates.

use crate::exit::{Error, Result};
use crate::fmt::unix_now;
use crate::paths::{atomic_write, ignore_missing};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::str::FromStr;

const RELEASES_URL: &str = "https://github.com/mariyaholic/arkos/releases";
const RELEASE_TAG_PATH: &str = "/mariyaholic/arkos/releases/tag/";
const CHECKSUMS_FILE: &str = "SHA256SUMS.txt";
const HOUR: u64 = 60 * 60;
const CLOCK_SKEW_TOLERANCE: u64 = 5 * 60;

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
        let mut components = value.splitn(2, '+');
        let value = components.next().unwrap_or_default();
        if components
            .next()
            .is_some_and(|metadata| !identifiers_valid(metadata, false))
        {
            return Err(invalid());
        }
        let mut components = value.splitn(2, '-');
        let core = components.next().unwrap_or_default();
        let prerelease = components.next();
        if prerelease.is_some_and(|pre| !identifiers_valid(pre, true)) {
            return Err(invalid());
        }
        let (major, rest) = core.split_once('.').ok_or_else(invalid)?;
        let (minor, patch) = rest.split_once('.').ok_or_else(invalid)?;
        let component = |part: &str| {
            if !numeric(part) || (part.len() > 1 && part.starts_with('0')) {
                return Err(invalid());
            }
            part.parse::<u64>().map_err(|_| invalid())
        };
        Ok(Self {
            major: component(major)?,
            minor: component(minor)?,
            patch: component(patch)?,
            prerelease: prerelease.map(str::to_owned),
        })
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
                (Some(left), Some(right)) => compare_prereleases(left, right),
                (left, right) => right.is_some().cmp(&left.is_some()),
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
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Manual => "manual",
            Self::Daily => "daily",
            Self::Weekly => "weekly",
        }
    }
}

impl FromStr for UpdateCheckMode {
    type Err = Error;

    fn from_str(mode: &str) -> Result<Self> {
        [Self::Off, Self::Manual, Self::Daily, Self::Weekly]
            .into_iter()
            .find(|value| value.as_str() == mode)
            .ok_or_else(|| Error::Cli(format!("invalid update check mode {mode:?}")))
    }
}

impl fmt::Display for UpdateCheckMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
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
        let Some(bytes) = ignore_missing(fs::read(path)).map_err(Error::io("read update state"))?
        else {
            return Ok(Self::default());
        };
        if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
            return Err(Error::Input("update state must be a JSON object".into()));
        }
        serde_json::from_slice(&bytes)
            .map_err(|error| Error::Input(format!("invalid update state: {error}")))
    }
    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|error| Error::Input(format!("could not encode update state: {error}")))?;
        atomic_write(
            path.as_ref(),
            &bytes,
            "arkos-update-state",
            "save update state",
        )
    }

    /// Atomically load, mutate, and save `update-state.json` under a dedicated lock file.
    pub fn update<T>(path: impl AsRef<Path>, f: impl FnOnce(&mut Self) -> T) -> Result<T> {
        let path = path.as_ref();
        fs::create_dir_all(crate::paths::parent_dir(path))
            .map_err(Error::io("create update state directory"))?;
        let _lock = crate::paths::lock_file(&path.with_extension("json.lock"))
            .map_err(Error::io("lock update state"))?;
        let mut state = Self::load(path)?;
        let out = f(&mut state);
        state.save(path)?;
        Ok(out)
    }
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
    let max_retry = now_epoch.saturating_add(mode.error_backoff());
    if let Some(retry_after) = state.retry_after_epoch.filter(|&retry| retry <= max_retry) {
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
    let effective_allow =
        allow_prerelease.unwrap_or(UpdateState::load(state_path)?.allow_prerelease);
    let current = SemVer::parse(env!("CARGO_PKG_VERSION"))?;
    let checked = check_latest_release_with_prerelease(effective_allow);
    let now = unix_now() as u64;
    // Reload under lock so concurrent preference updates are preserved.
    UpdateState::update(state_path, |state| {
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
                Ok(available_update(&current, state).map_or(
                    UpdateCheckOutcome::UpToDate,
                    UpdateCheckOutcome::UpdateAvailable,
                ))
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
                Err(error)
            }
        }
    })?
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
    is_allowed_download_host(&url)
        .then_some(url)
        .ok_or_else(invalid)
}

fn download_url_parts(url: &str) -> Option<(&str, &str)> {
    if url.contains(|c: char| c == '\\' || c.is_whitespace() || c.is_control()) {
        return None;
    }
    let rest = url.strip_prefix("https://")?;
    let (authority, resource) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let host = authority.strip_suffix(":443").unwrap_or(authority);
    const HOSTS: [&str; 3] = [
        "github.com",
        "objects.githubusercontent.com",
        "release-assets.githubusercontent.com",
    ];
    let allowed = HOSTS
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
        const NON_CONTENT: [(&str, &str); 3] = [("!--", "-->"), ("![CDATA[", "]]>"), ("?", "?>")];
        if let Some((_, end)) = NON_CONTENT
            .iter()
            .find(|(start, _)| markup.starts_with(start))
        {
            let Some((_, rest)) = markup.split_once(*end) else {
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
        let candidate = atom_link_href(&attributes[..end])
            .and_then(|url| Some((SemVer::parse(release_tag(url)?).ok()?, url)));
        let Some((version, url)) = candidate else {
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
        let end = if self.used < 56 { 56 } else { 120 };
        let padding_len = end - self.used;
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
            [a, b, c, d, e, f, g, h] = [t1.wrapping_add(t2), a, b, c, d.wrapping_add(t1), e, f, g];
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
            Ok(0) => break,
            Ok(length) => hash.update(&buffer[..length]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(source) => return Err(Error::io("read SHA-256 input")(source)),
        }
    }
    Ok(hash.finalize_hex().eq_ignore_ascii_case(expected))
}

pub fn check_latest_release() -> Result<(SemVer, String)> {
    check_latest_release_with_prerelease(false)
}

#[cfg(not(windows))]
pub fn check_latest_release_with_prerelease(_allow_prerelease: bool) -> Result<(SemVer, String)> {
    Err(unsupported())
}

#[cfg(not(windows))]
pub fn install_update(_version: &SemVer, _on_phase: impl FnMut(UpdateInstallPhase)) -> Result<()> {
    Err(unsupported())
}

#[cfg(not(windows))]
fn unsupported() -> Error {
    Error::Unsupported("update check/install is only available on Windows".into())
}

#[cfg(windows)]
pub use windows::{check_latest_release_with_prerelease, install_update};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::TempDir;
    use std::sync::Barrier;

    #[test]
    fn concurrent_updates_preserve_preferences_and_release() {
        let dir = TempDir::new("arkos-update-test");
        let path = UpdateState::path(&dir.path);
        let release = AvailableUpdate {
            version: SemVer::parse("1.2.3-beta.1").unwrap(),
            release_url: format!("{RELEASES_URL}/tag/v1.2.3-beta.1"),
        };
        let barrier = Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                barrier.wait();
                UpdateState::update(&path, |s| s.allow_prerelease = true).unwrap();
            });
            barrier.wait();
            UpdateState::update(&path, |s| s.latest_release = Some(release.clone())).unwrap();
        });
        let loaded = UpdateState::load(&path).unwrap();
        assert!(loaded.allow_prerelease);
        assert_eq!(loaded.latest_release, Some(release));
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use crate::paths::{temp_name, wide, win_ok};
    use std::ffi::c_void;
    use std::fs::{File, OpenOptions};
    use std::io::Write;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use std::ptr::{null, null_mut};
    use std::time::{Duration, SystemTime};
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
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
    fn last_error(context: &'static str) -> Error {
        Error::io(context)(io::Error::last_os_error())
    }
    fn check(ok: i32, context: &'static str) -> Result<()> {
        win_ok(ok).map_err(Error::io(context))
    }
    fn session() -> Result<HttpHandle> {
        let agent = wide(concat!("Arkos/", env!("CARGO_PKG_VERSION")));
        let proxy = WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY;
        let raw = unsafe { WinHttpOpen(agent.as_ptr(), proxy, null(), null(), 0) };
        let session = HttpHandle::new(raw, "open WinHTTP session")?;
        let ok = unsafe { WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 15_000) };
        check(ok, "set WinHTTP timeouts")?;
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

            let raw = unsafe { WinHttpConnect(session.0, wide(host).as_ptr(), 443, 0) };
            let connection = HttpHandle::new(raw, "open WinHTTP connection")?;
            let verb = wide(method);
            let raw = unsafe {
                WinHttpOpenRequest(
                    connection.0,
                    verb.as_ptr(),
                    object.as_ptr(),
                    null(),
                    null(),
                    null(),
                    WINHTTP_FLAG_SECURE,
                )
            };
            let request = HttpHandle::new(raw, "open WinHTTP request")?;
            let disable = WINHTTP_DISABLE_REDIRECTS
                | WINHTTP_DISABLE_COOKIES
                | WINHTTP_DISABLE_AUTHENTICATION;
            let disable_ptr = std::ptr::from_ref(&disable).cast();
            let size = size_of_val(&disable) as u32;
            let ok = unsafe {
                WinHttpSetOption(request.0, WINHTTP_OPTION_DISABLE_FEATURE, disable_ptr, size)
            };
            check(ok, "disable automatic WinHTTP redirects")?;
            let ok = unsafe { WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) };
            check(ok, "send WinHTTP request")?;
            let ok = unsafe { WinHttpReceiveResponse(request.0, null_mut()) };
            check(ok, "receive WinHTTP response")?;
            Ok(Self {
                request,
                _connection: connection,
            })
        }
        unsafe fn header(&self, key: u32, buffer: *mut c_void, bytes: &mut u32) -> i32 {
            // The caller supplies an output buffer of *bytes bytes, or null to size the header.
            unsafe { WinHttpQueryHeaders(self.request.0, key, null(), buffer, bytes, null_mut()) }
        }
        fn status(&self) -> Result<u32> {
            let mut status = 0u32;
            let mut bytes = size_of::<u32>() as u32;
            let flags = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
            let buffer = std::ptr::from_mut(&mut status).cast();
            check(
                unsafe { self.header(flags, buffer, &mut bytes) },
                "read HTTP status",
            )?;
            Ok(status)
        }
        fn location(&self) -> Result<String> {
            let mut bytes = 0;
            // SAFETY: null buffer with bytes == 0 queries the required byte length.
            if unsafe { self.header(WINHTTP_QUERY_LOCATION, null_mut(), &mut bytes) } != 0 {
                return Err(Error::Input("empty release redirect Location".into()));
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
                return Err(Error::io("size HTTP Location header")(error));
            }
            let mut value = vec![0u16; (bytes as usize).div_ceil(size_of::<u16>())];
            // SAFETY: value is allocated to hold at least `bytes` bytes.
            check(
                unsafe {
                    self.header(
                        WINHTTP_QUERY_LOCATION,
                        value.as_mut_ptr().cast(),
                        &mut bytes,
                    )
                },
                "read HTTP Location header",
            )?;
            String::from_utf16(&value[..bytes as usize / size_of::<u16>()])
                .map_err(|_| Error::Input("release redirect Location is not valid UTF-16".into()))
        }
        fn read(&self, buffer: &mut [u8]) -> Result<usize> {
            let mut read = 0;
            let (ptr, len) = (buffer.as_mut_ptr().cast(), buffer.len() as u32);
            let ok = unsafe { WinHttpReadData(self.request.0, ptr, len, &mut read) };
            check(ok, "read WinHTTP download")?;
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
        if allow_prerelease {
            parse_releases_atom(&download_text(RELEASES_ATOM_URL, "Arkos releases feed")?)
        } else {
            head_latest_release()
        }
    }
    fn download_text(url: &str, label: &str) -> Result<String> {
        let mut bytes = Vec::new();
        download(url, MAX_CHECKSUMS_BYTES, |chunk| {
            bytes.extend_from_slice(chunk);
            Ok(())
        })?;
        String::from_utf8(bytes).map_err(|_| Error::Input(format!("{label} is not valid UTF-8")))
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

    // The SDDL conversion is exported by advapi32.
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
            let sddl = wide("D:P(A;OICI;GA;;;OW)(A;OICI;GA;;;SY)");
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    1,
                    &mut descriptor,
                    null_mut(),
                )
            };
            win_ok(ok)?;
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
                let path = root.join(temp_name("arkos-update"));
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
            let name = name.to_string_lossy();
            let Some(suffix) = name.strip_prefix("arkos-update-") else {
                continue;
            };
            let mut parts = suffix.split('-');
            if parts.clone().count() != 3 || !parts.all(numeric) {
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

        let root = fs::canonicalize(std::env::temp_dir())
            .map_err(Error::io("resolve temporary directory"))?;
        sweep_stale_directories(&root);
        let mut temporary =
            UpdateDirectory::new(&root).map_err(Error::io("create private update directory"))?;
        let asset = installer_asset_name(version);
        let installer = temporary.path.join(&asset);

        on_phase(UpdateInstallPhase::Downloading);
        let checksums = download_text(&checksums_download_url(version), "update checksums")?;
        let checksums = parse_sha256sums(&checksums);
        let expected = checksums
            .get(&asset)
            .ok_or_else(|| Error::Input(format!("missing SHA-256 for {asset}")))?;
        let mut file =
            File::create_new(&installer).map_err(Error::io("create temporary installer"))?;
        download(
            &installer_download_url(version),
            MAX_INSTALLER_BYTES,
            |chunk| {
                file.write_all(chunk)
                    .map_err(Error::io("write temporary installer"))
            },
        )?;
        drop(file);

        on_phase(UpdateInstallPhase::Verifying);
        // Keep the verified file open through process creation to deny writes and deletion.
        let verified = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&installer)
            .map_err(Error::io("open temporary installer for verification"))?;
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
            .map_err(Error::io("launch verified Arkos installer"))?;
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
