use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::Deserialize;
use thiserror::Error;
use uuid::Uuid;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const REPO_SLUG: &str = "patrickbeam/rustnotes";
pub const DEFAULT_RELEASES_API_URL: &str =
    "https://api.github.com/repos/patrickbeam/rustnotes/releases?per_page=20";
pub const RELEASES_PAGE_URL: &str = "https://github.com/patrickbeam/rustnotes/releases";
pub const UPDATE_API_ENV: &str = "RUSTNOTES_UPDATE_API_URL";
pub const GITHUB_TOKEN_ENV: &str = "RUSTNOTES_GITHUB_TOKEN";
pub const CHECKSUMS_ASSET_NAME: &str = "SHA256SUMS.txt";

const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
const CHECKSUM_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let without_v = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        let without_build = without_v
            .split_once('+')
            .map(|(core, _)| core)
            .unwrap_or(without_v);
        let (core, pre) = match without_build.split_once('-') {
            Some((c, p)) => {
                if p.is_empty() || p.split('.').any(|seg| seg.is_empty()) {
                    return None;
                }
                (c, Some(p.to_owned()))
            }
            None => (without_build, None),
        };

        let mut parts = core.split('.');
        let major = parse_uint_segment(parts.next()?)?;
        let minor = parse_uint_segment(parts.next()?)?;
        let patch = parse_uint_segment(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }

    pub fn is_stable(&self) -> bool {
        self.pre.is_none()
    }
}

fn parse_uint_segment(segment: &str) -> Option<u64> {
    if segment.is_empty() || !segment.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    segment.parse::<u64>().ok()
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.pre {
            Some(pre) => write!(f, "{}.{}.{}-{pre}", self.major, self.minor, self.patch),
            None => write!(f, "{}.{}.{}", self.major, self.minor, self.patch),
        }
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => compare_prerelease(a, b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let mut a_parts = a.split('.');
    let mut b_parts = b.split('.');
    loop {
        match (a_parts.next(), b_parts.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(sa), Some(sb)) => {
                let ord = match (parse_uint_segment(sa), parse_uint_segment(sb)) {
                    (Some(na), Some(nb)) => na.cmp(&nb),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => sa.cmp(sb),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlatformTarget {
    LinuxX86_64,
    MacOsArm64,
}

impl PlatformTarget {
    pub fn current() -> Option<Self> {
        if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            Some(Self::LinuxX86_64)
        } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            Some(Self::MacOsArm64)
        } else {
            None
        }
    }

    pub fn archive_asset_name(self) -> &'static str {
        match self {
            Self::LinuxX86_64 => "rustnotes-linux-x86_64.tar.gz",
            Self::MacOsArm64 => "rustnotes-macos-arm64.tar.gz",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallTarget {
    MacAppBundle {
        app_bundle: PathBuf,
        executable: PathBuf,
    },
    StandaloneBinary {
        executable: PathBuf,
    },
}

impl InstallTarget {
    pub fn detect(exe_path: &Path) -> Self {
        if let Some(parent) = exe_path.parent() {
            if parent.file_name().and_then(|n| n.to_str()) == Some("MacOS") {
                if let Some(grandparent) = parent.parent() {
                    if grandparent.file_name().and_then(|n| n.to_str()) == Some("Contents") {
                        if let Some(great_grandparent) = grandparent.parent() {
                            if great_grandparent
                                .file_name()
                                .and_then(|n| n.to_str())
                                .is_some_and(|n| n.ends_with(".app"))
                            {
                                return Self::MacAppBundle {
                                    app_bundle: great_grandparent.to_path_buf(),
                                    executable: exe_path.to_path_buf(),
                                };
                            }
                        }
                    }
                }
            }
        }
        Self::StandaloneBinary {
            executable: exe_path.to_path_buf(),
        }
    }

    pub fn detect_current_exe() -> Result<Self, UpdateError> {
        let exe = std::env::current_exe().map_err(|e| {
            UpdateError::InstallFailed(format!("Failed to locate running executable: {e}"))
        })?;
        let canonical = fs::canonicalize(&exe).unwrap_or(exe);
        Ok(Self::detect(&canonical))
    }

    pub fn writable_parent(&self) -> Option<&Path> {
        match self {
            Self::MacAppBundle { app_bundle, .. } => app_bundle.parent(),
            Self::StandaloneBinary { executable } => executable.parent(),
        }
    }

    fn target_file_name(&self) -> String {
        let path = match self {
            Self::MacAppBundle { app_bundle, .. } => app_bundle.as_path(),
            Self::StandaloneBinary { executable } => executable.as_path(),
        };
        path.file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
            .unwrap_or("rustnotes")
            .to_owned()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub api_url: Option<String>,
    pub size_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvailableUpdate {
    pub version: SemVer,
    pub tag_name: String,
    pub release_name: String,
    pub html_url: String,
    pub notes_summary: String,
    pub asset: ReleaseAsset,
    pub checksums_url: Option<String>,
    pub checksums_api_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledUpdate {
    pub version: SemVer,
    pub target: InstallTarget,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    UpToDate { current: SemVer },
    Available(AvailableUpdate),
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate {
        checked_version: SemVer,
    },
    Available(AvailableUpdate),
    Installing(AvailableUpdate),
    ReadyToRestart(InstalledUpdate),
    Failed {
        message: String,
        release_url: String,
    },
}

#[derive(Clone, Debug)]
pub enum UpdateEvent {
    CheckCompleted {
        manual: bool,
        result: Result<UpdateCheckOutcome, String>,
    },
    InstallCompleted {
        release_url: String,
        result: Result<InstalledUpdate, String>,
    },
}

#[derive(Debug, Error)]
pub enum UpdateError {
    #[error("Automatic updates are not supported on this OS/architecture")]
    UnsupportedPlatform,
    #[error("HTTP error: {0}")]
    Http(String),
    #[error("Failed to parse release metadata: {0}")]
    Parse(String),
    #[error("Refusing to extract unsafe archive entry: {0}")]
    ArchiveUnsafe(String),
    #[error("SHA-256 checksum mismatch for {asset} (expected {expected}, got {actual})")]
    ChecksumMismatch {
        asset: String,
        expected: String,
        actual: String,
    },
    #[error("Update archive is missing expected payload: {0}")]
    MissingPayload(String),
    #[error("Install location is not writable: {0} (move RustNotes to a writable folder or update manually)")]
    NotWritable(PathBuf),
    #[error("Update installation failed: {0}")]
    InstallFailed(String),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

const SHA256_K: [u32; 64] = [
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

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bytes: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c,
                0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_bytes: 0,
        }
    }

    fn update(&mut self, mut input: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(input.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(input.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&input[..take]);
            self.buf_len += take;
            input = &input[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while input.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&input[..64]);
            self.compress(&block);
            input = &input[64..];
        }
        if !input.is_empty() {
            self.buf[..input.len()].copy_from_slice(input);
            self.buf_len = input.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let total_bits = self.total_bytes.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&total_bits.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

fn digest_to_hex(digest: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(64);
    for &b in digest {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    digest_to_hex(&hasher.finalize())
}

pub fn sha256_file(path: &Path) -> Result<String, UpdateError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(digest_to_hex(&hasher.finalize()))
}

pub fn parse_sha256sums(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some(ws_idx) = trimmed.find(|c: char| c.is_ascii_whitespace()) else {
            continue;
        };
        let hash_part = &trimmed[..ws_idx];
        if hash_part.len() != 64 || !hash_part.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let rest = trimmed[ws_idx..].trim_start();
        let file_part = rest.strip_prefix('*').unwrap_or(rest).trim();
        if file_part.is_empty() {
            continue;
        }
        let basename = file_part
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(file_part);
        if !basename.is_empty() {
            map.insert(basename.to_owned(), hash_part.to_ascii_lowercase());
        }
    }
    map
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum GithubReleasePayload {
    List(Vec<GithubRelease>),
    Single(GithubRelease),
}

fn summarize_release_notes(body: Option<&str>) -> String {
    let Some(raw) = body else {
        return String::new();
    };
    let mut lines = Vec::new();
    for line in raw.lines() {
        let cleaned = line.trim();
        if cleaned.is_empty() {
            continue;
        }
        lines.push(cleaned);
        if lines.len() >= 4 {
            break;
        }
    }
    let joined = lines.join("\n");
    const MAX_CHARS: usize = 280;
    if joined.chars().count() <= MAX_CHARS {
        joined
    } else {
        let truncated: String = joined.chars().take(MAX_CHARS - 1).collect();
        format!("{}…", truncated.trim_end())
    }
}

pub fn select_latest_update(
    raw_json: &str,
    current: &SemVer,
    platform: PlatformTarget,
) -> Result<UpdateCheckOutcome, UpdateError> {
    let payload: GithubReleasePayload =
        serde_json::from_str(raw_json).map_err(|e| UpdateError::Parse(e.to_string()))?;
    let releases = match payload {
        GithubReleasePayload::List(list) => list,
        GithubReleasePayload::Single(one) => vec![one],
    };

    let expected_asset = platform.archive_asset_name();
    let mut best: Option<AvailableUpdate> = None;

    for rel in releases {
        if rel.draft || rel.prerelease {
            continue;
        }
        let Some(version) = SemVer::parse(&rel.tag_name) else {
            continue;
        };
        if !version.is_stable() || version <= *current {
            continue;
        }
        let Some(asset) = rel
            .assets
            .iter()
            .find(|a| a.name == expected_asset && !a.browser_download_url.trim().is_empty())
        else {
            continue;
        };

        let checksums_asset = rel
            .assets
            .iter()
            .find(|a| a.name == CHECKSUMS_ASSET_NAME && !a.browser_download_url.trim().is_empty());
        let checksums_url = checksums_asset.map(|a| a.browser_download_url.clone());
        let checksums_api_url = checksums_asset
            .map(|a| a.url.trim())
            .filter(|u| !u.is_empty())
            .map(str::to_owned);

        let release_name = rel
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&rel.tag_name)
            .to_owned();
        let html_url = if rel.html_url.trim().is_empty() {
            RELEASES_PAGE_URL.to_owned()
        } else {
            rel.html_url.clone()
        };
        let notes_summary = summarize_release_notes(rel.body.as_deref());
        let api_url = {
            let trimmed = asset.url.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        };

        let candidate = AvailableUpdate {
            version,
            tag_name: rel.tag_name,
            release_name,
            html_url,
            notes_summary,
            asset: ReleaseAsset {
                name: asset.name.clone(),
                download_url: asset.browser_download_url.clone(),
                api_url,
                size_bytes: asset.size,
            },
            checksums_url,
            checksums_api_url,
        };

        let is_newer = best
            .as_ref()
            .is_none_or(|prev| candidate.version > prev.version);
        if is_newer {
            best = Some(candidate);
        }
    }

    match best {
        Some(update) => Ok(UpdateCheckOutcome::Available(update)),
        None => Ok(UpdateCheckOutcome::UpToDate {
            current: current.clone(),
        }),
    }
}

pub fn validate_archive_entries(entries: &[String]) -> Result<(), UpdateError> {
    let mut saw_entry = false;
    for raw in entries {
        let entry = raw.trim_end_matches(['\r', '\n']);
        if entry.is_empty() {
            continue;
        }
        saw_entry = true;
        if entry.starts_with('/') || entry.starts_with('\\') {
            return Err(UpdateError::ArchiveUnsafe(entry.to_owned()));
        }
        let bytes = entry.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return Err(UpdateError::ArchiveUnsafe(entry.to_owned()));
        }
        if entry.split(['/', '\\']).any(|seg| seg == "..") {
            return Err(UpdateError::ArchiveUnsafe(entry.to_owned()));
        }
        for comp in Path::new(entry).components() {
            match comp {
                Component::Prefix(_) | Component::RootDir | Component::ParentDir => {
                    return Err(UpdateError::ArchiveUnsafe(entry.to_owned()));
                }
                Component::CurDir | Component::Normal(_) => {}
            }
        }
    }
    if !saw_entry {
        return Err(UpdateError::ArchiveUnsafe("Archive is empty".into()));
    }
    Ok(())
}

fn user_agent() -> String {
    format!("rustnotes/{CURRENT_VERSION}")
}

pub fn resolved_releases_api_url() -> String {
    match std::env::var(UPDATE_API_ENV) {
        Ok(val) if !val.trim().is_empty() => val.trim().to_owned(),
        _ => DEFAULT_RELEASES_API_URL.to_owned(),
    }
}

fn is_github_api_url(raw_url: &str) -> bool {
    url::Url::parse(raw_url)
        .ok()
        .is_some_and(|u| u.scheme() == "https" && u.host_str() == Some("api.github.com"))
}

fn parse_gh_auth_token_output(stdout: &str) -> Option<String> {
    stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.chars().any(char::is_whitespace))
        .map(str::to_owned)
}

fn resolve_github_token() -> Option<String> {
    for var in [GITHUB_TOKEN_ENV, "GITHUB_TOKEN", "GH_TOKEN"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    let output = Command::new("gh")
        .args(["auth", "token"])
        .env("MISE_QUIET", "1")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_gh_auth_token_output(&String::from_utf8_lossy(&output.stdout))
}

fn map_github_http_error(err: ureq::Error, url: &str, had_token: bool) -> UpdateError {
    if matches!(err, ureq::Error::Status(404, _)) && is_github_api_url(url) && !had_token {
        return UpdateError::Http(
            "Repository is private or not found (HTTP 404). Set GITHUB_TOKEN or sign in with 'gh auth login'."
                .to_owned(),
        );
    }
    UpdateError::Http(err.to_string())
}

pub fn fetch_latest_update(
    api_url: &str,
    current: &SemVer,
    platform: PlatformTarget,
) -> Result<UpdateCheckOutcome, UpdateError> {
    let token = if is_github_api_url(api_url) {
        resolve_github_token()
    } else {
        None
    };
    let had_token = token.is_some();
    let mut req = ureq::get(api_url)
        .set("User-Agent", &user_agent())
        .set("Accept", "application/vnd.github+json")
        .timeout(CHECK_TIMEOUT);
    if let Some(tok) = &token {
        req = req.set("Authorization", &format!("Bearer {tok}"));
    }
    let response = req
        .call()
        .map_err(|e| map_github_http_error(e, api_url, had_token))?;

    let body = response
        .into_string()
        .map_err(|e| UpdateError::Http(e.to_string()))?;

    select_latest_update(&body, current, platform)
}

pub fn check_for_update_at(api_url: &str) -> Result<UpdateCheckOutcome, UpdateError> {
    let current = SemVer::parse(CURRENT_VERSION)
        .ok_or_else(|| UpdateError::Parse(format!("Invalid current version '{CURRENT_VERSION}'")))?;
    let platform = PlatformTarget::current().ok_or(UpdateError::UnsupportedPlatform)?;
    fetch_latest_update(api_url, &current, platform)
}

pub fn check_for_update() -> Result<UpdateCheckOutcome, UpdateError> {
    let api_url = resolved_releases_api_url();
    check_for_update_at(&api_url)
}

struct StageGuard {
    path: PathBuf,
}

impl Drop for StageGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn verify_writable_dir(dir: &Path) -> Result<(), UpdateError> {
    let probe = dir.join(format!(".rustnotes-write-probe-{}", Uuid::new_v4()));
    match OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(_) => Err(UpdateError::NotWritable(dir.to_path_buf())),
    }
}

fn clean_stale_artifacts(updates_dir: &Path, target_parent: &Path, target_name: &str) {
    if let Ok(entries) = fs::read_dir(updates_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_str().is_some_and(|n| n.starts_with("stage-")) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
    let update_prefix = format!(".{target_name}.update-");
    let bak_prefix = format!(".{target_name}.bak-");
    if let Ok(entries) = fs::read_dir(target_parent) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if name_str.starts_with(&update_prefix)
                || name_str.starts_with(&bak_prefix)
                || name_str.starts_with(".rustnotes-update-")
                || name_str.starts_with(".rustnotes-bak-")
            {
                let path = entry.path();
                if path.is_dir() {
                    let _ = fs::remove_dir_all(&path);
                } else {
                    let _ = fs::remove_file(&path);
                }
            }
        }
    }
}

fn fetch_asset_response(
    download_url: &str,
    api_url: Option<&str>,
    timeout: Duration,
) -> Result<ureq::Response, UpdateError> {
    if let Some(gh_api_url) = api_url.filter(|u| is_github_api_url(u)) {
        if let Some(tok) = resolve_github_token() {
            let no_redirect_agent = ureq::AgentBuilder::new()
                .redirects(0)
                .timeout(timeout)
                .build();
            let resp = no_redirect_agent
                .get(gh_api_url)
                .set("User-Agent", &user_agent())
                .set("Accept", "application/octet-stream")
                .set("Authorization", &format!("Bearer {tok}"))
                .call()
                .map_err(|e| UpdateError::Http(e.to_string()))?;
            if matches!(resp.status(), 301 | 302 | 303 | 307 | 308) {
                let location = resp.header("Location").ok_or_else(|| {
                    UpdateError::Http("GitHub asset redirect missing Location header".to_owned())
                })?;
                return ureq::get(location)
                    .set("User-Agent", &user_agent())
                    .timeout(timeout)
                    .call()
                    .map_err(|e| UpdateError::Http(e.to_string()));
            }
            return Ok(resp);
        }
    }

    ureq::get(download_url)
        .set("User-Agent", &user_agent())
        .timeout(timeout)
        .call()
        .map_err(|e| UpdateError::Http(e.to_string()))
}

fn download_to_file(
    download_url: &str,
    api_url: Option<&str>,
    dest: &Path,
) -> Result<(), UpdateError> {
    let response = fetch_asset_response(download_url, api_url, DOWNLOAD_TIMEOUT)?;
    let mut reader = response.into_reader();
    let mut file = File::create(dest)?;
    io::copy(&mut reader, &mut file)?;
    file.sync_all()?;
    Ok(())
}

fn fetch_text(
    download_url: &str,
    api_url: Option<&str>,
    timeout: Duration,
) -> Result<String, UpdateError> {
    let response = fetch_asset_response(download_url, api_url, timeout)?;
    response
        .into_string()
        .map_err(|e| UpdateError::Http(e.to_string()))
}

fn list_tar_entries(archive: &Path) -> Result<Vec<String>, UpdateError> {
    let output = Command::new("tar")
        .arg("-tzf")
        .arg(archive)
        .output()
        .map_err(|e| UpdateError::InstallFailed(format!("Failed to invoke tar: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(UpdateError::InstallFailed(format!(
            "Failed to inspect archive: {}",
            stderr.trim()
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout.lines().map(str::to_owned).collect())
}

fn extract_tar_gz(archive: &Path, dest: &Path) -> Result<(), UpdateError> {
    fs::create_dir_all(dest)?;
    let output = Command::new("tar")
        .arg("-xzf")
        .arg(archive)
        .arg("-C")
        .arg(dest)
        .output()
        .map_err(|e| UpdateError::InstallFailed(format!("Failed to invoke tar: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(UpdateError::InstallFailed(format!(
            "Failed to extract archive: {}",
            stderr.trim()
        )));
    }
    Ok(())
}

fn is_non_empty_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false)
}

fn find_extracted_binary(extracted_dir: &Path) -> Option<PathBuf> {
    let direct = extracted_dir.join("rustnotes");
    if is_non_empty_regular_file(&direct) {
        return Some(direct);
    }
    if let Ok(entries) = fs::read_dir(extracted_dir) {
        for entry in entries.flatten() {
            let candidate = entry.path().join("rustnotes");
            if is_non_empty_regular_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn find_extracted_app_bundle(extracted_dir: &Path) -> Option<PathBuf> {
    let is_valid_bundle = |p: &Path| {
        fs::symlink_metadata(p).map(|m| m.is_dir()).unwrap_or(false)
            && is_non_empty_regular_file(&p.join("Contents/MacOS/rustnotes"))
    };
    let direct = extracted_dir.join("RustNotes.app");
    if is_valid_bundle(&direct) {
        return Some(direct);
    }
    if let Ok(entries) = fs::read_dir(extracted_dir) {
        for entry in entries.flatten() {
            let candidate = entry.path().join("RustNotes.app");
            if is_valid_bundle(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(unix)]
fn set_executable_permissions(path: &Path) -> Result<(), UpdateError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_executable_permissions(_path: &Path) -> Result<(), UpdateError> {
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), UpdateError> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&src_path)?;
        if meta.file_type().is_symlink() {
            #[cfg(unix)]
            {
                let link_target = fs::read_link(&src_path)?;
                std::os::unix::fs::symlink(link_target, &dst_path)?;
            }
        } else if meta.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if meta.is_file() {
            fs::copy(&src_path, &dst_path)?;
            let _ = fs::set_permissions(&dst_path, meta.permissions());
        }
    }
    Ok(())
}

fn stage_app_bundle(src_app: &Path, staged_app: &Path) -> Result<(), UpdateError> {
    #[cfg(target_os = "macos")]
    {
        let status = Command::new("ditto")
            .arg(src_app)
            .arg(staged_app)
            .status()
            .map_err(|e| UpdateError::InstallFailed(format!("Failed to invoke ditto: {e}")))?;
        if !status.success() {
            return Err(UpdateError::InstallFailed(
                "ditto failed while staging RustNotes.app".into(),
            ));
        }
        return Ok(());
    }
    #[cfg(not(target_os = "macos"))]
    {
        copy_dir_recursive(src_app, staged_app)?;
        set_executable_permissions(&staged_app.join("Contents/MacOS/rustnotes"))?;
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn verify_macos_bundle_signature(current_app: &Path, new_app: &Path) -> Result<(), UpdateError> {
    let _ = Command::new("xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(new_app)
        .status();

    let current_signed = current_app.exists()
        && Command::new("codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(current_app)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);

    if current_signed {
        let output = Command::new("codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(new_app)
            .output()
            .map_err(|e| UpdateError::InstallFailed(format!("Failed to invoke codesign: {e}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(UpdateError::InstallFailed(format!(
                "Code signature verification failed for downloaded app bundle: {}",
                stderr.trim()
            )));
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn register_macos_app_bundle(app_bundle: &Path) {
    let _ = Command::new(
        "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister",
    )
    .arg("-f")
    .arg(app_bundle)
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .status();
}

pub fn install_update(
    update: &AvailableUpdate,
    data_dir: &Path,
    target: &InstallTarget,
) -> Result<InstalledUpdate, UpdateError> {
    let parent = target
        .writable_parent()
        .ok_or_else(|| UpdateError::NotWritable(PathBuf::from("<unknown>")))?;
    verify_writable_dir(parent)?;

    let target_name = target.target_file_name();
    let updates_dir = data_dir.join("updates");
    fs::create_dir_all(&updates_dir)?;
    clean_stale_artifacts(&updates_dir, parent, &target_name);

    let stage_dir = updates_dir.join(format!("stage-{}", Uuid::new_v4()));
    fs::create_dir_all(&stage_dir)?;
    let _stage_guard = StageGuard {
        path: stage_dir.clone(),
    };

    let archive_path = stage_dir.join("archive.tar.gz");
    download_to_file(
        &update.asset.download_url,
        update.asset.api_url.as_deref(),
        &archive_path,
    )?;

    if let Some(sums_url) = &update.checksums_url {
        let sums_raw = fetch_text(
            sums_url,
            update.checksums_api_url.as_deref(),
            CHECKSUM_TIMEOUT,
        )?;
        let sums = parse_sha256sums(&sums_raw);
        let actual = sha256_file(&archive_path)?;
        let Some(expected) = sums.get(&update.asset.name) else {
            return Err(UpdateError::ChecksumMismatch {
                asset: update.asset.name.clone(),
                expected: "<missing from SHA256SUMS.txt>".to_owned(),
                actual,
            });
        };
        if &actual != expected {
            return Err(UpdateError::ChecksumMismatch {
                asset: update.asset.name.clone(),
                expected: expected.clone(),
                actual,
            });
        }
    }

    let entries = list_tar_entries(&archive_path)?;
    validate_archive_entries(&entries)?;

    let extracted_dir = stage_dir.join("extracted");
    extract_tar_gz(&archive_path, &extracted_dir)?;

    let swap_id = Uuid::new_v4();
    match target {
        InstallTarget::StandaloneBinary { executable } => {
            let extracted_bin = find_extracted_binary(&extracted_dir).ok_or_else(|| {
                UpdateError::MissingPayload("rustnotes binary not found in archive".into())
            })?;
            let staged_bin = parent.join(format!(".{target_name}.update-{swap_id}"));
            fs::copy(&extracted_bin, &staged_bin)?;
            set_executable_permissions(&staged_bin)?;

            let backup_bin = parent.join(format!(".{target_name}.bak-{swap_id}"));
            let had_existing = fs::symlink_metadata(executable).is_ok();
            if had_existing {
                if let Err(err) = fs::rename(executable, &backup_bin) {
                    let _ = fs::remove_file(&staged_bin);
                    return Err(UpdateError::InstallFailed(format!(
                        "Failed to move existing binary aside: {err}"
                    )));
                }
            }
            if let Err(err) = fs::rename(&staged_bin, executable) {
                if had_existing {
                    let _ = fs::rename(&backup_bin, executable);
                }
                let _ = fs::remove_file(&staged_bin);
                return Err(UpdateError::InstallFailed(format!(
                    "Failed to replace binary: {err}"
                )));
            }
            let _ = fs::remove_file(&backup_bin);
        }
        InstallTarget::MacAppBundle { app_bundle, .. } => {
            let extracted_app = find_extracted_app_bundle(&extracted_dir).ok_or_else(|| {
                UpdateError::MissingPayload("RustNotes.app bundle not found in archive".into())
            })?;

            #[cfg(target_os = "macos")]
            verify_macos_bundle_signature(app_bundle, &extracted_app)?;

            let staged_app = parent.join(format!(".{target_name}.update-{swap_id}"));
            if let Err(err) = stage_app_bundle(&extracted_app, &staged_app) {
                let _ = fs::remove_dir_all(&staged_app);
                return Err(err);
            }

            let backup_app = parent.join(format!(".{target_name}.bak-{swap_id}"));
            let had_existing = fs::symlink_metadata(app_bundle).is_ok();
            if had_existing {
                if let Err(err) = fs::rename(app_bundle, &backup_app) {
                    let _ = fs::remove_dir_all(&staged_app);
                    return Err(UpdateError::InstallFailed(format!(
                        "Failed to move existing app bundle aside: {err}"
                    )));
                }
            }
            if let Err(err) = fs::rename(&staged_app, app_bundle) {
                if had_existing {
                    let _ = fs::rename(&backup_app, app_bundle);
                }
                let _ = fs::remove_dir_all(&staged_app);
                return Err(UpdateError::InstallFailed(format!(
                    "Failed to replace app bundle: {err}"
                )));
            }
            let _ = fs::remove_dir_all(&backup_app);

            #[cfg(target_os = "macos")]
            register_macos_app_bundle(app_bundle);
        }
    }

    Ok(InstalledUpdate {
        version: update.version.clone(),
        target: target.clone(),
    })
}

pub fn spawn_relaunch_helper(
    installed: &InstalledUpdate,
    current_pid: u32,
    ipc_sock: Option<&Path>,
    data_dir_arg: Option<&Path>,
) -> Result<(), UpdateError> {
    let (mode, target_path) = match &installed.target {
        InstallTarget::MacAppBundle { app_bundle, .. } => ("app", app_bundle.as_os_str()),
        InstallTarget::StandaloneBinary { executable } => ("bin", executable.as_os_str()),
    };

    let script = r#"
trap '' HUP
pid="$1"
sock="$2"
target="$3"
mode="$4"
data_dir="$5"
i=0
while [ "$i" -lt 100 ] && kill -0 "$pid" 2>/dev/null; do
  sleep 0.1
  i=$((i + 1))
done
if [ -n "$sock" ] && [ -e "$sock" ]; then
  sleep 0.1
  if ! kill -0 "$pid" 2>/dev/null; then
    rm -f "$sock" 2>/dev/null || true
  fi
fi
if [ "$mode" = "app" ]; then
  if [ -n "$data_dir" ]; then
    exec open -n "$target" --args --data-dir "$data_dir"
  else
    exec open -n "$target"
  fi
else
  if [ -n "$data_dir" ]; then
    exec "$target" --data-dir "$data_dir"
  else
    exec "$target"
  fi
fi
"#;

    let sock_arg = ipc_sock
        .map(|p| p.as_os_str().to_os_string())
        .unwrap_or_default();
    let data_arg = data_dir_arg
        .map(|p| p.as_os_str().to_os_string())
        .unwrap_or_default();

    Command::new("sh")
        .arg("-c")
        .arg(script)
        .arg("rustnotes-relaunch")
        .arg(current_pid.to_string())
        .arg(sock_arg)
        .arg(target_path)
        .arg(mode)
        .arg(data_arg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| UpdateError::InstallFailed(format!("Failed to spawn relaunch helper: {e}")))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn semver_parsing_and_ordering() {
        assert_eq!(
            SemVer::parse("v1.2.3"),
            Some(SemVer {
                major: 1,
                minor: 2,
                patch: 3,
                pre: None,
            })
        );
        assert_eq!(
            SemVer::parse("V0.10.2-rc.1+build.42"),
            Some(SemVer {
                major: 0,
                minor: 10,
                patch: 2,
                pre: Some("rc.1".into()),
            })
        );
        assert_eq!(SemVer::parse("latest"), None);
        assert_eq!(SemVer::parse("v1.2"), None);
        assert_eq!(SemVer::parse("1.2.3-"), None);
        assert_eq!(SemVer::parse("v1.-2.3"), None);

        let pre_alpha = SemVer::parse("1.0.0-alpha.1").unwrap();
        let pre_beta = SemVer::parse("1.0.0-beta.2").unwrap();
        let pre_beta_10 = SemVer::parse("1.0.0-beta.10").unwrap();
        let stable = SemVer::parse("1.0.0").unwrap();
        let newer = SemVer::parse("1.0.1").unwrap();

        assert!(pre_alpha < pre_beta);
        assert!(pre_beta < pre_beta_10);
        assert!(pre_beta_10 < stable);
        assert!(stable < newer);
        assert_eq!(stable.to_string(), "1.0.0");
        assert_eq!(pre_alpha.to_string(), "1.0.0-alpha.1");
    }

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn parse_sha256sums_handles_gnu_and_bsd_formats() {
        let h1 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let h2 = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
        let raw = format!(
            "# comment\n{h1}  artifacts/rustnotes-linux-x86_64.tar.gz\n{h2} *./rustnotes-macos-arm64.tar.gz\ninvalid line\n"
        );
        let parsed = parse_sha256sums(&raw);
        assert_eq!(
            parsed.get("rustnotes-linux-x86_64.tar.gz").map(String::as_str),
            Some(h1)
        );
        assert_eq!(
            parsed.get("rustnotes-macos-arm64.tar.gz").map(String::as_str),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
        assert_eq!(parsed.len(), 2);
    }

    #[test]
    fn validate_archive_entries_blocks_unsafe_paths() {
        assert!(validate_archive_entries(&[]).is_err());
        assert!(validate_archive_entries(&["../evil".into()]).is_err());
        assert!(validate_archive_entries(&["rustnotes/../../etc/passwd".into()]).is_err());
        assert!(validate_archive_entries(&["/etc/passwd".into()]).is_err());
        assert!(validate_archive_entries(&["C:\\Windows\\system32".into()]).is_err());
        assert!(validate_archive_entries(&[
            "rustnotes-linux-x86_64/".into(),
            "rustnotes-linux-x86_64/rustnotes".into(),
            "./README.md".into(),
        ])
        .is_ok());
    }

    #[test]
    fn install_target_detect_distinguishes_mac_bundle_and_standalone() {
        let mac_exe = Path::new("/Applications/RustNotes.app/Contents/MacOS/rustnotes");
        assert_eq!(
            InstallTarget::detect(mac_exe),
            InstallTarget::MacAppBundle {
                app_bundle: PathBuf::from("/Applications/RustNotes.app"),
                executable: mac_exe.to_path_buf(),
            }
        );

        let bin_exe = Path::new("/usr/local/bin/rustnotes");
        assert_eq!(
            InstallTarget::detect(bin_exe),
            InstallTarget::StandaloneBinary {
                executable: bin_exe.to_path_buf(),
            }
        );
    }

    #[test]
    fn select_latest_update_filters_and_picks_highest_stable() {
        let json = r#"[
            {
                "tag_name": "latest",
                "name": "RustNotes (latest)",
                "draft": false,
                "prerelease": false,
                "html_url": "https://github.com/patrickbeam/rustnotes/releases/tag/latest",
                "assets": [
                    { "name": "rustnotes-linux-x86_64.tar.gz", "browser_download_url": "https://example/latest.tar.gz", "size": 100 }
                ]
            },
            {
                "tag_name": "v0.3.0-rc.1",
                "name": "v0.3.0-rc.1",
                "draft": false,
                "prerelease": true,
                "html_url": "https://github.com/patrickbeam/rustnotes/releases/tag/v0.3.0-rc.1",
                "assets": [
                    { "name": "rustnotes-linux-x86_64.tar.gz", "browser_download_url": "https://example/rc.tar.gz", "size": 100 }
                ]
            },
            {
                "tag_name": "v0.4.0",
                "name": "Draft",
                "draft": true,
                "prerelease": false,
                "html_url": "https://github.com/patrickbeam/rustnotes/releases/tag/v0.4.0",
                "assets": [
                    { "name": "rustnotes-linux-x86_64.tar.gz", "browser_download_url": "https://example/draft.tar.gz", "size": 100 }
                ]
            },
            {
                "tag_name": "v0.5.0",
                "name": "Missing linux asset",
                "draft": false,
                "prerelease": false,
                "html_url": "https://github.com/patrickbeam/rustnotes/releases/tag/v0.5.0",
                "assets": [
                    { "name": "rustnotes-macos-arm64.tar.gz", "browser_download_url": "https://example/mac-only.tar.gz", "size": 100 }
                ]
            },
            {
                "tag_name": "v0.2.0",
                "name": "RustNotes v0.2.0",
                "body": "\n- Added updater\n- Fixed bug\n\n- Improved speed\n- Fourth line\n- Fifth line omitted\n",
                "draft": false,
                "prerelease": false,
                "html_url": "https://github.com/patrickbeam/rustnotes/releases/tag/v0.2.0",
                "assets": [
                    { "name": "rustnotes-linux-x86_64.tar.gz", "browser_download_url": "https://example/v0.2.0.tar.gz", "size": 4096 },
                    { "name": "SHA256SUMS.txt", "browser_download_url": "https://example/SHA256SUMS.txt", "size": 128 }
                ]
            }
        ]"#;

        let current = SemVer::parse("0.1.0").unwrap();
        let outcome = select_latest_update(json, &current, PlatformTarget::LinuxX86_64).unwrap();
        let UpdateCheckOutcome::Available(upd) = outcome else {
            panic!("expected Available update");
        };
        assert_eq!(upd.version, SemVer::parse("0.2.0").unwrap());
        assert_eq!(upd.tag_name, "v0.2.0");
        assert_eq!(upd.asset.name, "rustnotes-linux-x86_64.tar.gz");
        assert_eq!(upd.asset.download_url, "https://example/v0.2.0.tar.gz");
        assert_eq!(
            upd.checksums_url.as_deref(),
            Some("https://example/SHA256SUMS.txt")
        );
        assert_eq!(
            upd.notes_summary,
            "- Added updater\n- Fixed bug\n- Improved speed\n- Fourth line"
        );

        let up_to_date =
            select_latest_update(json, &SemVer::parse("0.2.0").unwrap(), PlatformTarget::LinuxX86_64)
                .unwrap();
        assert_eq!(
            up_to_date,
            UpdateCheckOutcome::UpToDate {
                current: SemVer::parse("0.2.0").unwrap()
            }
        );
    }

    fn start_mock_server(
        routes: BTreeMap<String, Vec<u8>>,
        max_requests: usize,
    ) -> (String, Arc<AtomicUsize>, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = hits.clone();
        let handle = thread::spawn(move || {
            for _ in 0..max_requests {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                hits_bg.fetch_add(1, AtomicOrdering::SeqCst);
                let mut req_buf = [0u8; 4096];
                let n = stream.read(&mut req_buf).unwrap_or(0);
                let req_str = String::from_utf8_lossy(&req_buf[..n]);
                let path = req_str
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                if let Some(body) = routes.get(path) {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(body);
                } else {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
                let _ = stream.flush();
            }
        });
        (format!("http://{addr}"), hits, handle)
    }

    fn build_tar_gz_from_dir(parent_dir: &Path, entry_name: &str) -> Vec<u8> {
        let archive = parent_dir.join(format!("pkg-{}.tar.gz", Uuid::new_v4()));
        let status = Command::new("tar")
            .arg("-C")
            .arg(parent_dir)
            .arg("-czf")
            .arg(&archive)
            .arg(entry_name)
            .status()
            .unwrap();
        assert!(status.success());
        let bytes = fs::read(&archive).unwrap();
        let _ = fs::remove_file(&archive);
        bytes
    }

    /// Minimal pure-Rust gzip wrapper (stored DEFLATE blocks) to craft a tar.gz with arbitrary
    /// entry names (such as `../evil`) without GNU/BSD tar stripping traversal prefixes.
    fn build_malicious_tar_gz(entry_name: &str, payload: &[u8]) -> Vec<u8> {
        let mut tar = vec![0u8; 512];
        let name_bytes = entry_name.as_bytes();
        tar[..name_bytes.len()].copy_from_slice(name_bytes);
        tar[100..108].copy_from_slice(b"0000755\0");
        tar[108..116].copy_from_slice(b"0000000\0");
        tar[116..124].copy_from_slice(b"0000000\0");
        let size_oct = format!("{:011o}\0", payload.len());
        tar[124..136].copy_from_slice(size_oct.as_bytes());
        tar[136..148].copy_from_slice(b"00000000000\0");
        tar[148..156].copy_from_slice(b"        ");
        tar[156] = b'0';
        tar[257..263].copy_from_slice(b"ustar\0");
        tar[263..265].copy_from_slice(b"00");
        let csum: u32 = tar.iter().map(|&b| b as u32).sum();
        let csum_oct = format!("{csum:06o}\0 ");
        tar[148..156].copy_from_slice(csum_oct.as_bytes());

        tar.extend_from_slice(payload);
        let rem = payload.len() % 512;
        if rem != 0 {
            tar.resize(tar.len() + (512 - rem), 0);
        }
        tar.resize(tar.len() + 1024, 0);

        let mut gz = Vec::new();
        gz.extend_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0x03]);
        let mut pos = 0;
        while pos < tar.len() {
            let chunk_len = (tar.len() - pos).min(65535);
            let is_final = if pos + chunk_len == tar.len() { 1u8 } else { 0u8 };
            gz.push(is_final);
            let len16 = chunk_len as u16;
            gz.extend_from_slice(&len16.to_le_bytes());
            gz.extend_from_slice(&(!len16).to_le_bytes());
            gz.extend_from_slice(&tar[pos..pos + chunk_len]);
            pos += chunk_len;
        }
        let crc = crc32_ieee(&tar);
        gz.extend_from_slice(&crc.to_le_bytes());
        gz.extend_from_slice(&(tar.len() as u32).to_le_bytes());
        gz
    }

    fn crc32_ieee(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &byte in data {
            crc ^= byte as u32;
            for _ in 0..8 {
                if crc & 1 != 0 {
                    crc = (crc >> 1) ^ 0xedb8_8320;
                } else {
                    crc >>= 1;
                }
            }
        }
        !crc
    }

    #[test]
    fn e2e_fetch_and_install_standalone_binary_replaces_atomically() {
        let tmp = std::env::temp_dir().join(format!("rustnotes-upd-bin-{}", Uuid::new_v4()));
        let pkg_root = tmp.join("pkg");
        let pkg_dir = pkg_root.join("rustnotes-linux-x86_64");
        fs::create_dir_all(&pkg_dir).unwrap();
        fs::write(pkg_dir.join("rustnotes"), b"#!/bin/sh\necho new-version-0.2.0\n").unwrap();
        let archive_bytes = build_tar_gz_from_dir(&pkg_root, "rustnotes-linux-x86_64");
        let archive_hash = sha256_hex(&archive_bytes);
        let sums_body = format!("{archive_hash}  rustnotes-linux-x86_64.tar.gz\n");

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let releases_json = format!(
            r#"[{{
                "tag_name": "v0.2.0",
                "name": "RustNotes v0.2.0",
                "body": "Release notes line 1",
                "html_url": "{base}/releases/v0.2.0",
                "draft": false,
                "prerelease": false,
                "assets": [
                    {{ "name": "rustnotes-linux-x86_64.tar.gz", "browser_download_url": "{base}/asset.tar.gz", "size": {} }},
                    {{ "name": "SHA256SUMS.txt", "browser_download_url": "{base}/SHA256SUMS.txt", "size": {} }}
                ]
            }}]"#,
            archive_bytes.len(),
            sums_body.len()
        );
        let mut routes = BTreeMap::new();
        routes.insert("/releases".to_owned(), releases_json.into_bytes());
        routes.insert("/asset.tar.gz".to_owned(), archive_bytes);
        routes.insert("/SHA256SUMS.txt".to_owned(), sums_body.into_bytes());

        let srv = thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let body = routes.get(path).unwrap();
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(body);
            }
        });

        let install_dir = tmp.join("bin");
        let data_dir = tmp.join("data");
        fs::create_dir_all(&install_dir).unwrap();
        let exe_path = install_dir.join("rustnotes");
        fs::write(&exe_path, b"old-binary-0.1.0").unwrap();
        let stale_bak = install_dir.join(".rustnotes.bak-stale");
        fs::write(&stale_bak, b"stale").unwrap();

        let outcome = fetch_latest_update(
            &format!("{base}/releases"),
            &SemVer::parse("0.1.0").unwrap(),
            PlatformTarget::LinuxX86_64,
        )
        .unwrap();
        let UpdateCheckOutcome::Available(update) = outcome else {
            panic!("expected Available");
        };

        let target = InstallTarget::detect(&exe_path);
        assert!(matches!(target, InstallTarget::StandaloneBinary { .. }));

        let installed = install_update(&update, &data_dir, &target).unwrap();
        assert_eq!(installed.version, SemVer::parse("0.2.0").unwrap());
        assert_eq!(
            fs::read(&exe_path).unwrap(),
            b"#!/bin/sh\necho new-version-0.2.0\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&exe_path).unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0o111);
        }
        assert!(!stale_bak.exists());
        let leftover_stages: Vec<_> = fs::read_dir(data_dir.join("updates"))
            .unwrap()
            .flatten()
            .collect();
        assert!(leftover_stages.is_empty());

        srv.join().unwrap();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn e2e_install_mock_mac_app_bundle_replaces_bundle_cleanly() {
        let tmp = std::env::temp_dir().join(format!("rustnotes-upd-app-{}", Uuid::new_v4()));
        let pkg_root = tmp.join("pkg");
        let pkg_app = pkg_root.join("rustnotes-macos-arm64/RustNotes.app");
        fs::create_dir_all(pkg_app.join("Contents/MacOS")).unwrap();
        fs::write(pkg_app.join("Contents/MacOS/rustnotes"), b"new-mac-binary").unwrap();
        fs::write(pkg_app.join("Contents/Info.plist"), b"<plist>0.2.0</plist>").unwrap();
        let archive_bytes = build_tar_gz_from_dir(&pkg_root, "rustnotes-macos-arm64");
        let archive_hash = sha256_hex(&archive_bytes);
        let sums_body = format!("{archive_hash}  rustnotes-macos-arm64.tar.gz\n");

        let mut routes = BTreeMap::new();
        routes.insert("/mac.tar.gz".to_owned(), archive_bytes.clone());
        routes.insert("/SHA256SUMS.txt".to_owned(), sums_body.into_bytes());
        let (base, _hits, srv) = start_mock_server(routes, 2);

        let apps_dir = tmp.join("Applications");
        let existing_app = apps_dir.join("RustNotes.app");
        fs::create_dir_all(existing_app.join("Contents/MacOS")).unwrap();
        let existing_exe = existing_app.join("Contents/MacOS/rustnotes");
        fs::write(&existing_exe, b"old-mac-binary").unwrap();
        fs::write(existing_app.join("Contents/Info.plist"), b"<plist>0.1.0</plist>").unwrap();

        let target = InstallTarget::detect(&existing_exe);
        assert!(matches!(target, InstallTarget::MacAppBundle { .. }));

        let update = AvailableUpdate {
            version: SemVer::parse("0.2.0").unwrap(),
            tag_name: "v0.2.0".into(),
            release_name: "RustNotes v0.2.0".into(),
            html_url: format!("{base}/releases"),
            notes_summary: String::new(),
            asset: ReleaseAsset {
                name: "rustnotes-macos-arm64.tar.gz".into(),
                download_url: format!("{base}/mac.tar.gz"),
                api_url: None,
                size_bytes: archive_bytes.len() as u64,
            },
            checksums_url: Some(format!("{base}/SHA256SUMS.txt")),
            checksums_api_url: None,
        };

        let data_dir = tmp.join("data");
        let installed = install_update(&update, &data_dir, &target).unwrap();
        assert_eq!(installed.version, SemVer::parse("0.2.0").unwrap());
        assert_eq!(fs::read(&existing_exe).unwrap(), b"new-mac-binary");
        assert_eq!(
            fs::read(existing_app.join("Contents/Info.plist")).unwrap(),
            b"<plist>0.2.0</plist>"
        );
        let leftover_stages: Vec<_> = fs::read_dir(data_dir.join("updates"))
            .unwrap()
            .flatten()
            .collect();
        assert!(leftover_stages.is_empty());

        srv.join().unwrap();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn checksum_mismatch_aborts_before_modifying_target() {
        let tmp = std::env::temp_dir().join(format!("rustnotes-upd-badsum-{}", Uuid::new_v4()));
        let pkg_root = tmp.join("pkg");
        let pkg_dir = pkg_root.join("rustnotes-linux-x86_64");
        fs::create_dir_all(&pkg_dir).unwrap();
        fs::write(pkg_dir.join("rustnotes"), b"tampered-binary").unwrap();
        let archive_bytes = build_tar_gz_from_dir(&pkg_root, "rustnotes-linux-x86_64");
        let wrong_sums = "0000000000000000000000000000000000000000000000000000000000000000  rustnotes-linux-x86_64.tar.gz\n";

        let mut routes = BTreeMap::new();
        routes.insert("/asset.tar.gz".to_owned(), archive_bytes.clone());
        routes.insert("/SHA256SUMS.txt".to_owned(), wrong_sums.as_bytes().to_vec());
        let (base, _hits, srv) = start_mock_server(routes, 2);

        let install_dir = tmp.join("bin");
        fs::create_dir_all(&install_dir).unwrap();
        let exe_path = install_dir.join("rustnotes");
        fs::write(&exe_path, b"original-binary").unwrap();

        let update = AvailableUpdate {
            version: SemVer::parse("0.2.0").unwrap(),
            tag_name: "v0.2.0".into(),
            release_name: "v0.2.0".into(),
            html_url: format!("{base}/releases"),
            notes_summary: String::new(),
            asset: ReleaseAsset {
                name: "rustnotes-linux-x86_64.tar.gz".into(),
                download_url: format!("{base}/asset.tar.gz"),
                api_url: None,
                size_bytes: archive_bytes.len() as u64,
            },
            checksums_url: Some(format!("{base}/SHA256SUMS.txt")),
            checksums_api_url: None,
        };

        let err = install_update(
            &update,
            &tmp.join("data"),
            &InstallTarget::detect(&exe_path),
        )
        .unwrap_err();
        assert!(matches!(err, UpdateError::ChecksumMismatch { .. }));
        assert_eq!(fs::read(&exe_path).unwrap(), b"original-binary");

        srv.join().unwrap();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn path_traversal_archive_aborts_before_extraction_or_modification() {
        let tmp = std::env::temp_dir().join(format!("rustnotes-upd-trav-{}", Uuid::new_v4()));
        let bad_archive = build_malicious_tar_gz("../escaped-evil", b"pwned");
        let hash = sha256_hex(&bad_archive);
        let sums = format!("{hash}  rustnotes-linux-x86_64.tar.gz\n");

        let mut routes = BTreeMap::new();
        routes.insert("/bad.tar.gz".to_owned(), bad_archive.clone());
        routes.insert("/SHA256SUMS.txt".to_owned(), sums.into_bytes());
        let (base, _hits, srv) = start_mock_server(routes, 2);

        let install_dir = tmp.join("bin");
        fs::create_dir_all(&install_dir).unwrap();
        let exe_path = install_dir.join("rustnotes");
        fs::write(&exe_path, b"original-binary").unwrap();

        let update = AvailableUpdate {
            version: SemVer::parse("0.2.0").unwrap(),
            tag_name: "v0.2.0".into(),
            release_name: "v0.2.0".into(),
            html_url: format!("{base}/releases"),
            notes_summary: String::new(),
            asset: ReleaseAsset {
                name: "rustnotes-linux-x86_64.tar.gz".into(),
                download_url: format!("{base}/bad.tar.gz"),
                api_url: None,
                size_bytes: bad_archive.len() as u64,
            },
            checksums_url: Some(format!("{base}/SHA256SUMS.txt")),
            checksums_api_url: None,
        };

        let data_dir = tmp.join("data");
        let err = install_update(&update, &data_dir, &InstallTarget::detect(&exe_path)).unwrap_err();
        assert!(matches!(err, UpdateError::ArchiveUnsafe(_)));
        assert_eq!(fs::read(&exe_path).unwrap(), b"original-binary");
        assert!(!data_dir.join("updates/escaped-evil").exists());

        srv.join().unwrap();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn read_only_target_dir_fails_fast_before_downloading() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = std::env::temp_dir().join(format!("rustnotes-upd-ro-{}", Uuid::new_v4()));
        let ro_dir = tmp.join("readonly");
        fs::create_dir_all(&ro_dir).unwrap();
        let exe_path = ro_dir.join("rustnotes");
        fs::write(&exe_path, b"original").unwrap();
        fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555)).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = hits.clone();
        let _ = listener.set_nonblocking(true);
        let srv = thread::spawn(move || {
            for _ in 0..10 {
                if listener.accept().is_ok() {
                    hits_bg.fetch_add(1, AtomicOrdering::SeqCst);
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
        });

        let update = AvailableUpdate {
            version: SemVer::parse("0.2.0").unwrap(),
            tag_name: "v0.2.0".into(),
            release_name: "v0.2.0".into(),
            html_url: format!("http://{addr}/releases"),
            notes_summary: String::new(),
            asset: ReleaseAsset {
                name: "rustnotes-linux-x86_64.tar.gz".into(),
                download_url: format!("http://{addr}/asset.tar.gz"),
                api_url: None,
                size_bytes: 10,
            },
            checksums_url: None,
            checksums_api_url: None,
        };

        let err = install_update(
            &update,
            &tmp.join("data"),
            &InstallTarget::detect(&exe_path),
        )
        .unwrap_err();
        assert!(matches!(err, UpdateError::NotWritable(_)));
        assert_eq!(hits.load(AtomicOrdering::SeqCst), 0);

        srv.join().unwrap();
        let _ = fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o755));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn parses_gh_token_output_and_restricts_token_host_to_github_api() {
        assert_eq!(
            parse_gh_auth_token_output("mise ~/.config/mise/config.toml tools: gh@2.108.0\ngho_abc123XYZ\n"),
            Some("gho_abc123XYZ".to_owned())
        );
        assert_eq!(parse_gh_auth_token_output("ghp_plain_token\n"), Some("ghp_plain_token".to_owned()));
        assert_eq!(parse_gh_auth_token_output("not a token line\n"), None);

        assert!(is_github_api_url("https://api.github.com/repos/patrickbeam/rustnotes/releases"));
        assert!(!is_github_api_url("http://api.github.com/repos/patrickbeam/rustnotes/releases"));
        assert!(!is_github_api_url("https://example.com/repos/patrickbeam/rustnotes/releases"));
        assert!(!is_github_api_url("http://127.0.0.1:8080/releases"));
    }
}
