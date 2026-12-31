use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::domain::{NoteId, NoteSpace, Settings, SlotIndex};
use crate::storage::{
    extract_managed_image_filenames, save_managed_image_bytes, validate_managed_image_filename,
    NoteStore, StoreError, SyncLocalRecord, SyncRecordStatus, SyncRemoteRecord, IMAGES_DIR_NAME,
    MAX_IMAGE_BYTES,
};

pub const SYNC_URL_ENV: &str = "RUSTNOTES_SYNC_URL";
pub const SYNC_TOKEN_ENV: &str = "RUSTNOTES_SYNC_TOKEN";

const HEALTH_TIMEOUT: Duration = Duration::from_secs(10);
const SYNC_TIMEOUT: Duration = Duration::from_secs(20);
const IMAGE_TIMEOUT: Duration = Duration::from_secs(45);
const DEFAULT_PULL_LIMIT: usize = 200;
const MAX_PULL_PAGES: usize = 25;

#[derive(Debug, Error)]
pub enum SyncError {
    #[error("Cloud sync is disabled in Settings > Privacy")]
    DisabledByPrivacyGate,
    #[error("Sync server URL is not configured")]
    MissingServerUrl,
    #[error("Sync server URL must start with https:// or http://")]
    InvalidServerUrl,
    #[error("Sync auth token is not configured")]
    MissingAuthToken,
    #[error("Authentication failed (401/403) — check your sync auth token")]
    Unauthorized,
    #[error("Sync server returned HTTP {status}: {body}")]
    HttpStatus { status: u16, body: String },
    #[error("Network error: {0}")]
    Transport(String),
    #[error("Invalid sync response: {0}")]
    InvalidResponse(String),
    #[error("Local storage error: {0}")]
    Store(#[from] StoreError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncConfig {
    pub server_url: String,
    pub auth_token: String,
    pub sync_images: bool,
}

impl SyncConfig {
    pub fn from_settings(settings: &Settings) -> Result<Self, SyncError> {
        if !settings.privacy_allow_sync {
            return Err(SyncError::DisabledByPrivacyGate);
        }
        Self::from_settings_ignoring_gate(settings)
    }

    pub fn from_settings_ignoring_gate(settings: &Settings) -> Result<Self, SyncError> {
        let env_url = std::env::var(SYNC_URL_ENV).ok();
        let env_tok = std::env::var(SYNC_TOKEN_ENV).ok();

        let raw_url = env_url
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(settings.sync_server_url.as_str());
        let raw_token = env_tok
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(settings.sync_auth_token.as_str());

        Self::new(raw_url, raw_token, settings.sync_images)
    }

    pub fn new(
        server_url: &str,
        auth_token: &str,
        sync_images: bool,
    ) -> Result<Self, SyncError> {
        let url = server_url.trim().trim_end_matches('/').to_owned();
        if url.is_empty() {
            return Err(SyncError::MissingServerUrl);
        }
        let lower = url.to_ascii_lowercase();
        if !lower.starts_with("https://") && !lower.starts_with("http://") {
            return Err(SyncError::InvalidServerUrl);
        }
        let token = auth_token.trim().to_owned();
        if token.is_empty() {
            return Err(SyncError::MissingAuthToken);
        }
        Ok(Self {
            server_url: url,
            auth_token: token,
            sync_images,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthResponse {
    pub ok: bool,
    #[serde(default = "default_proto_version")]
    pub version: u32,
    #[serde(default)]
    pub r2_enabled: bool,
    #[serde(default)]
    pub user_id: String,
}

fn default_proto_version() -> u32 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncPushItem {
    pub id: String,
    pub space: String,
    pub slot_index: Option<u8>,
    pub status: SyncRecordStatus,
    pub content: String,
    pub content_hash: String,
    pub stack_order: i64,
    pub created_at: String,
    pub updated_at: String,
    pub deleted_at: Option<String>,
    pub base_server_seq: i64,
    #[serde(default = "default_encryption")]
    pub encryption: String,
}

fn default_encryption() -> String {
    "none".to_owned()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncRequest {
    pub device_id: String,
    pub cursor: i64,
    pub limit: usize,
    pub changes: Vec<SyncPushItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncAcceptedItem {
    pub id: String,
    pub server_seq: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncWireRecord {
    pub id: String,
    pub space: String,
    pub slot_index: Option<u8>,
    pub status: SyncRecordStatus,
    pub content: String,
    pub content_hash: String,
    pub stack_order: i64,
    pub created_at: String,
    pub updated_at: String,
    pub deleted_at: Option<String>,
    pub server_seq: i64,
    #[serde(default = "default_encryption")]
    pub encryption: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncRejectedItem {
    pub id: String,
    pub reason: String,
    pub server_record: Option<SyncWireRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncResponse {
    #[serde(default)]
    pub server_time: String,
    pub cursor: i64,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub accepted: Vec<SyncAcceptedItem>,
    #[serde(default)]
    pub rejected: Vec<SyncRejectedItem>,
    #[serde(default)]
    pub changes: Vec<SyncWireRecord>,
}

#[derive(Clone, Debug)]
pub struct SyncBatchRequest {
    pub config: SyncConfig,
    pub device_id: String,
    pub cursor: i64,
    pub push_items: Vec<SyncPushItem>,
    pub pushed_snapshot: HashMap<String, (SyncRecordStatus, String)>,
    pub images_to_upload: Vec<(String, PathBuf)>,
}

#[derive(Clone, Debug)]
pub struct SyncBatchResponse {
    pub server_url: String,
    pub pushed_snapshot: HashMap<String, (SyncRecordStatus, String)>,
    pub accepted: Vec<(String, i64)>,
    pub remote_records: Vec<SyncRemoteRecord>,
    pub new_cursor: i64,
    pub uploaded_images: Vec<String>,
    pub downloaded_images: Vec<String>,
    pub had_conflicts: bool,
    pub rejected_non_conflict: Vec<(String, String)>,
    pub skipped_images: Vec<(String, u16)>,
    pub r2_disabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncCycleSummary {
    pub pushed: usize,
    pub pulled: usize,
    pub conflicts: usize,
    pub images_uploaded: usize,
    pub images_downloaded: usize,
    pub cursor: i64,
    pub synced_at: Option<DateTime<Utc>>,
    pub remote_changed_ids: Vec<NoteId>,
    pub r2_disabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SyncState {
    #[default]
    Idle,
    Syncing,
    Testing,
    Synced(SyncCycleSummary),
    Error(String),
}

#[derive(Clone, Debug)]
pub enum SyncEvent {
    Completed {
        manual: bool,
        result: Box<Result<SyncBatchResponse, String>>,
    },
    HealthChecked {
        result: Result<HealthResponse, String>,
    },
}

fn format_ts(ts: DateTime<Utc>) -> String {
    ts.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

fn parse_ts(raw: &str) -> Result<DateTime<Utc>, SyncError> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|_| SyncError::InvalidResponse(format!("invalid timestamp: {raw}")))
}

fn local_to_push_item(rec: &SyncLocalRecord) -> SyncPushItem {
    let (space, slot_index) = match rec.space {
        NoteSpace::Ephemeral => ("ephemeral".to_owned(), None),
        NoteSpace::Slotted(slot) => ("slotted".to_owned(), Some(slot.get())),
    };
    SyncPushItem {
        id: rec.id.as_str().to_owned(),
        space,
        slot_index,
        status: rec.status,
        content: rec.content.clone(),
        content_hash: rec.content_hash.clone(),
        stack_order: rec.stack_order,
        created_at: format_ts(rec.created_at),
        updated_at: format_ts(rec.updated_at),
        deleted_at: rec.deleted_at.map(format_ts),
        base_server_seq: rec.base_server_seq,
        encryption: "none".to_owned(),
    }
}

fn wire_to_remote_record(wire: SyncWireRecord) -> Result<SyncRemoteRecord, SyncError> {
    let space = if wire.space == "slotted" {
        let slot = wire
            .slot_index
            .and_then(SlotIndex::new)
            .or_else(|| NoteId(wire.id.clone()).slot_from_canonical())
            .ok_or_else(|| {
                SyncError::InvalidResponse(format!(
                    "slotted record '{}' missing valid slot_index",
                    wire.id
                ))
            })?;
        NoteSpace::Slotted(slot)
    } else {
        NoteSpace::Ephemeral
    };

    let created_at = parse_ts(&wire.created_at)?;
    let updated_at = parse_ts(&wire.updated_at)?;
    let deleted_at = match wire.deleted_at {
        Some(ref s) if !s.trim().is_empty() => Some(parse_ts(s)?),
        _ => None,
    };

    Ok(SyncRemoteRecord {
        id: NoteId(wire.id),
        space,
        status: wire.status,
        content: wire.content,
        content_hash: wire.content_hash,
        stack_order: wire.stack_order,
        created_at,
        updated_at,
        deleted_at,
        server_seq: wire.server_seq,
    })
}

fn build_agent(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout(timeout)
        .user_agent(concat!("rustnotes/", env!("CARGO_PKG_VERSION")))
        .build()
}

fn map_ureq_error(err: ureq::Error) -> SyncError {
    match err {
        ureq::Error::Status(401 | 403, _) => SyncError::Unauthorized,
        ureq::Error::Status(status, resp) => {
            let body = resp.into_string().unwrap_or_default();
            let snippet = body.trim().chars().take(240).collect::<String>();
            SyncError::HttpStatus {
                status,
                body: snippet,
            }
        }
        ureq::Error::Transport(t) => SyncError::Transport(t.to_string()),
    }
}

pub fn test_connection(config: &SyncConfig, device_id: &str) -> Result<HealthResponse, SyncError> {
    let agent = build_agent(HEALTH_TIMEOUT);
    let url = format!("{}/v1/health", config.server_url);
    let resp = agent
        .get(&url)
        .set("Authorization", &format!("Bearer {}", config.auth_token))
        .set("X-RustNotes-Device-Id", device_id)
        .call()
        .map_err(map_ureq_error)?;
    let parsed: HealthResponse = resp
        .into_json()
        .map_err(|e| SyncError::InvalidResponse(e.to_string()))?;
    if !parsed.ok {
        return Err(SyncError::InvalidResponse(
            "server reported ok=false".to_owned(),
        ));
    }
    Ok(parsed)
}

/// Phase 1 (main thread): snapshot dirty records & pending images from SQLite without doing network I/O.
pub fn prepare_sync_batch(
    store: &mut NoteStore,
    data_dir: &Path,
    config: &SyncConfig,
) -> Result<SyncBatchRequest, SyncError> {
    store.ensure_sync_server(&config.server_url)?;
    let device_id = store.device_id()?;
    let cursor = store.sync_cursor(&config.server_url)?;
    let dirty_records = store.collect_dirty_sync_records()?;

    let mut push_items = Vec::with_capacity(dirty_records.len());
    let mut pushed_snapshot = HashMap::with_capacity(dirty_records.len());
    let mut images_to_upload = Vec::new();
    let mut seen_images = HashSet::new();

    for rec in &dirty_records {
        push_items.push(local_to_push_item(rec));
        pushed_snapshot.insert(
            rec.id.as_str().to_owned(),
            (rec.status, rec.content_hash.clone()),
        );
        if config.sync_images && rec.status != SyncRecordStatus::Purged {
            for fname in extract_managed_image_filenames(&rec.content) {
                if !seen_images.insert(fname.clone()) {
                    continue;
                }
                if store.is_image_uploaded(&config.server_url, &fname)? {
                    continue;
                }
                let local_path = data_dir.join(IMAGES_DIR_NAME).join(&fname);
                if local_path.is_file() {
                    images_to_upload.push((fname, local_path));
                }
            }
        }
    }

    Ok(SyncBatchRequest {
        config: config.clone(),
        device_id,
        cursor,
        push_items,
        pushed_snapshot,
        images_to_upload,
    })
}

fn image_content_type(filename: &str) -> &'static str {
    match Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("bmp") => "image/bmp",
        Some("svg") => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

fn percent_encode_path_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

/// Phase 2 (background thread): execute HTTP push/pull and R2 image transfers.
pub fn execute_sync_batch(
    batch: SyncBatchRequest,
    data_dir: &Path,
) -> Result<SyncBatchResponse, SyncError> {
    let sync_agent = build_agent(SYNC_TIMEOUT);
    let img_agent = build_agent(IMAGE_TIMEOUT);
    let auth_header = format!("Bearer {}", batch.config.auth_token);

    let mut uploaded_images = Vec::new();
    let mut skipped_images = Vec::new();
    let mut r2_disabled = false;

    // 1. Upload referenced local images first so remote devices never see broken image links.
    if batch.config.sync_images {
        for (filename, path) in &batch.images_to_upload {
            if r2_disabled {
                break;
            }
            if !validate_managed_image_filename(filename) {
                continue;
            }
            let encoded = percent_encode_path_segment(filename);
            let url = format!("{}/v1/images/{encoded}", batch.config.server_url);

            // Check if server already has this immutable image
            match img_agent
                .head(&url)
                .set("Authorization", &auth_header)
                .set("X-RustNotes-Device-Id", &batch.device_id)
                .call()
            {
                Ok(_) => {
                    uploaded_images.push(filename.clone());
                    continue;
                }
                Err(ureq::Error::Status(501, _)) => {
                    r2_disabled = true;
                    break;
                }
                Err(ureq::Error::Status(status @ (400 | 413), _)) => {
                    skipped_images.push((filename.clone(), status));
                    continue;
                }
                Err(ureq::Error::Status(404, _)) => {
                    // Proceed to PUT
                }
                Err(ureq::Error::Status(401 | 403, _)) => return Err(SyncError::Unauthorized),
                Err(_) => {
                    // Fall through to PUT attempt
                }
            }

            let bytes = match fs::read(path) {
                Ok(b) if !b.is_empty() && b.len() <= MAX_IMAGE_BYTES => b,
                _ => continue,
            };

            match img_agent
                .put(&url)
                .set("Authorization", &auth_header)
                .set("X-RustNotes-Device-Id", &batch.device_id)
                .set("Content-Type", image_content_type(filename))
                .send_bytes(&bytes)
            {
                Ok(_) => uploaded_images.push(filename.clone()),
                Err(ureq::Error::Status(501, _)) => {
                    r2_disabled = true;
                    break;
                }
                Err(ureq::Error::Status(status @ (400 | 413), _)) => {
                    skipped_images.push((filename.clone(), status));
                }
                Err(ureq::Error::Status(401 | 403, _)) => return Err(SyncError::Unauthorized),
                Err(err) => return Err(map_ureq_error(err)),
            }
        }
    }

    // 2. Push dirty records and pull remote changes (paginated).
    let mut cursor = batch.cursor;
    let mut accepted = Vec::new();
    let mut remote_by_id: HashMap<String, SyncRemoteRecord> = HashMap::new();
    let mut had_conflicts = false;
    let mut rejected_non_conflict = Vec::new();
    let mut pending_push = Some(batch.push_items);

    let sync_url = format!("{}/v1/sync", batch.config.server_url);
    for _page in 0..MAX_PULL_PAGES {
        let req_body = SyncRequest {
            device_id: batch.device_id.clone(),
            cursor,
            limit: DEFAULT_PULL_LIMIT,
            changes: pending_push.take().unwrap_or_default(),
        };

        let resp = sync_agent
            .post(&sync_url)
            .set("Authorization", &auth_header)
            .set("X-RustNotes-Device-Id", &batch.device_id)
            .send_json(&req_body)
            .map_err(map_ureq_error)?;

        let parsed: SyncResponse = resp
            .into_json()
            .map_err(|e| SyncError::InvalidResponse(e.to_string()))?;

        for acc in parsed.accepted {
            accepted.push((acc.id, acc.server_seq));
        }
        for rej in parsed.rejected {
            if rej.reason == "conflict" {
                if let Some(server_rec) = rej.server_record {
                    had_conflicts = true;
                    let rec = wire_to_remote_record(server_rec)?;
                    let key = rec.id.as_str().to_owned();
                    if remote_by_id
                        .get(&key)
                        .is_none_or(|prev| rec.server_seq >= prev.server_seq)
                    {
                        remote_by_id.insert(key, rec);
                    }
                } else {
                    rejected_non_conflict.push((rej.id, rej.reason));
                }
            } else {
                rejected_non_conflict.push((rej.id, rej.reason));
            }
        }
        for wire in parsed.changes {
            let rec = wire_to_remote_record(wire)?;
            let key = rec.id.as_str().to_owned();
            if remote_by_id
                .get(&key)
                .is_none_or(|prev| rec.server_seq >= prev.server_seq)
            {
                remote_by_id.insert(key, rec);
            }
        }

        let prev_cursor = cursor;
        cursor = cursor.max(parsed.cursor);
        if !parsed.has_more || cursor == prev_cursor {
            break;
        }
    }

    let mut remote_records: Vec<SyncRemoteRecord> = remote_by_id.into_values().collect();
    remote_records.sort_by_key(|r| r.server_seq);

    // 3. Download any missing managed images referenced by pulled records.
    let mut downloaded_images = Vec::new();
    if batch.config.sync_images && !r2_disabled {
        let mut needed = HashSet::new();
        for rec in &remote_records {
            if rec.status == SyncRecordStatus::Purged {
                continue;
            }
            for fname in extract_managed_image_filenames(&rec.content) {
                let local_path = data_dir.join(IMAGES_DIR_NAME).join(&fname);
                if !local_path.exists() {
                    needed.insert(fname);
                }
            }
        }

        for filename in needed {
            if !validate_managed_image_filename(&filename) {
                continue;
            }
            let encoded = percent_encode_path_segment(&filename);
            let url = format!("{}/v1/images/{encoded}", batch.config.server_url);
            match img_agent
                .get(&url)
                .set("Authorization", &auth_header)
                .set("X-RustNotes-Device-Id", &batch.device_id)
                .call()
            {
                Ok(resp) => {
                    let mut buf = Vec::new();
                    let mut reader = resp.into_reader().take((MAX_IMAGE_BYTES + 1) as u64);
                    if reader.read_to_end(&mut buf).is_ok()
                        && !buf.is_empty()
                        && buf.len() <= MAX_IMAGE_BYTES
                        && save_managed_image_bytes(data_dir, &filename, &buf).is_ok()
                    {
                        downloaded_images.push(filename);
                    }
                }
                Err(ureq::Error::Status(501, _)) => {
                    r2_disabled = true;
                    break;
                }
                Err(ureq::Error::Status(404, _)) => {
                    // Image not on remote yet; don't abort note sync.
                }
                Err(ureq::Error::Status(status @ (400 | 413), _)) => {
                    skipped_images.push((filename, status));
                }
                Err(ureq::Error::Status(401 | 403, _)) => return Err(SyncError::Unauthorized),
                Err(err) => return Err(map_ureq_error(err)),
            }
        }
    }

    Ok(SyncBatchResponse {
        server_url: batch.config.server_url,
        pushed_snapshot: batch.pushed_snapshot,
        accepted,
        remote_records,
        new_cursor: cursor,
        uploaded_images,
        downloaded_images,
        had_conflicts,
        rejected_non_conflict,
        skipped_images,
        r2_disabled,
    })
}

/// Phase 3 (main thread): commit sync outcome atomically into SQLite.
pub fn commit_sync_batch(
    store: &mut NoteStore,
    resp: &SyncBatchResponse,
) -> Result<SyncCycleSummary, SyncError> {
    for fname in &resp.uploaded_images {
        store.mark_image_uploaded(&resp.server_url, fname)?;
    }

    let stats = store.apply_sync_outcome(
        &resp.server_url,
        &resp.pushed_snapshot,
        &resp.accepted,
        &resp.remote_records,
        resp.new_cursor,
    )?;

    let synced_at = store.last_sync_at()?;

    Ok(SyncCycleSummary {
        pushed: stats.pushed,
        pulled: stats.pulled,
        conflicts: stats.conflicts,
        images_uploaded: resp.uploaded_images.len(),
        images_downloaded: resp.downloaded_images.len(),
        cursor: resp.new_cursor,
        synced_at,
        remote_changed_ids: stats.remote_changed_ids,
        r2_disabled: resp.r2_disabled,
    })
}

/// Convenience synchronous round-trip used by CLI (`--sync`) and tests.
/// If conflicts were resolved locally (creating conflict copies or keeping a winning local edit),
/// performs one immediate follow-up push so the remote server converges cleanly.
pub fn run_sync_once(
    store: &mut NoteStore,
    data_dir: &Path,
    config: &SyncConfig,
) -> Result<SyncCycleSummary, SyncError> {
    let batch = prepare_sync_batch(store, data_dir, config)?;
    let resp = execute_sync_batch(batch, data_dir)?;
    let mut summary = commit_sync_batch(store, &resp)?;

    if resp.had_conflicts || summary.conflicts > 0 {
        let follow_batch = prepare_sync_batch(store, data_dir, config)?;
        if !follow_batch.push_items.is_empty() {
            let follow_resp = execute_sync_batch(follow_batch, data_dir)?;
            let follow_sum = commit_sync_batch(store, &follow_resp)?;
            summary.pushed += follow_sum.pushed;
            summary.pulled += follow_sum.pulled;
            summary.images_uploaded += follow_sum.images_uploaded;
            summary.images_downloaded += follow_sum.images_downloaded;
            summary.cursor = follow_sum.cursor;
            summary.synced_at = follow_sum.synced_at;
            summary
                .remote_changed_ids
                .extend(follow_sum.remote_changed_ids);
        }
    }

    Ok(summary)
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    use super::*;
    use crate::storage::save_image_bytes;

    struct MockServerState {
        token: String,
        r2_enabled: bool,
        seq: i64,
        notes: HashMap<String, (SyncWireRecord, String)>, // id -> (record, last_device_id)
        images: HashMap<String, Vec<u8>>,
        forced_reject_reason: Option<String>,
        forced_image_status: HashMap<String, u16>,
        seen_image_paths: Vec<String>,
    }

    struct MockSyncServer {
        url: String,
        state: Arc<Mutex<MockServerState>>,
        stop: Arc<std::sync::atomic::AtomicBool>,
    }

    impl MockSyncServer {
        fn start(token: &str, r2_enabled: bool) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let _ = listener.set_nonblocking(true);

            let state = Arc::new(Mutex::new(MockServerState {
                token: token.to_owned(),
                r2_enabled,
                seq: 0,
                notes: HashMap::new(),
                images: HashMap::new(),
                forced_reject_reason: None,
                forced_image_status: HashMap::new(),
                seen_image_paths: Vec::new(),
            }));
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let state_clone = state.clone();
            let stop_clone = stop.clone();

            thread::spawn(move || {
                while !stop_clone.load(std::sync::atomic::Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            handle_mock_http(&mut stream, &state_clone);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });

            Self {
                url: format!("http://{addr}"),
                state,
                stop,
            }
        }
    }

    fn percent_decode_segment(raw: &str) -> String {
        let bytes = raw.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                if let (Ok(hex_str), true) = (
                    std::str::from_utf8(&bytes[i + 1..i + 3]),
                    bytes[i + 1].is_ascii_hexdigit() && bytes[i + 2].is_ascii_hexdigit(),
                ) {
                    if let Ok(val) = u8::from_str_radix(hex_str, 16) {
                        out.push(val);
                        i += 3;
                        continue;
                    }
                }
            }
            out.push(bytes[i]);
            i += 1;
        }
        String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
    }

    impl Drop for MockSyncServer {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn write_http_response(
        stream: &mut std::net::TcpStream,
        status: u16,
        reason: &str,
        content_type: &str,
        body: &[u8],
    ) {
        let header = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.write_all(body);
        let _ = stream.flush();
    }

    fn handle_mock_http(stream: &mut std::net::TcpStream, state: &Arc<Mutex<MockServerState>>) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut req_line = String::new();
        if reader.read_line(&mut req_line).is_err() {
            return;
        }
        let parts: Vec<&str> = req_line.split_whitespace().collect();
        if parts.len() < 2 {
            return;
        }
        let method = parts[0];
        let path = parts[1];

        let mut headers = HashMap::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
            }
        }

        let content_len: usize = headers
            .get("content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let mut body = vec![0u8; content_len];
        if content_len > 0 {
            let _ = reader.read_exact(&mut body);
        }

        let mut st = state.lock().unwrap();
        let expected_auth = format!("Bearer {}", st.token);
        if headers.get("authorization").map(String::as_str) != Some(expected_auth.as_str()) {
            write_http_response(stream, 401, "Unauthorized", "application/json", br#"{"error":"unauthorized"}"#);
            return;
        }

        if method == "GET" && path == "/v1/health" {
            let resp = serde_json::to_vec(&HealthResponse {
                ok: true,
                version: 1,
                r2_enabled: st.r2_enabled,
                user_id: "default".to_owned(),
            })
            .unwrap();
            write_http_response(stream, 200, "OK", "application/json", &resp);
            return;
        }

        if method == "POST" && path == "/v1/sync" {
            let req: SyncRequest = serde_json::from_slice(&body).unwrap();
            let mut accepted = Vec::new();
            let mut rejected = Vec::new();
            let mut pushed_ids = HashSet::new();

            for item in req.changes {
                if let Some(reason) = st.forced_reject_reason.clone() {
                    rejected.push(SyncRejectedItem {
                        id: item.id.clone(),
                        reason,
                        server_record: None,
                    });
                    continue;
                }
                if let Some((existing, last_dev)) = st.notes.get(&item.id) {
                    if existing.server_seq > item.base_server_seq
                        && existing.content_hash != item.content_hash
                        && last_dev != &req.device_id
                    {
                        rejected.push(SyncRejectedItem {
                            id: item.id.clone(),
                            reason: "conflict".to_owned(),
                            server_record: Some(existing.clone()),
                        });
                        continue;
                    }
                }
                st.seq += 1;
                let seq = st.seq;
                let rec = SyncWireRecord {
                    id: item.id.clone(),
                    space: item.space,
                    slot_index: item.slot_index,
                    status: item.status,
                    content: item.content,
                    content_hash: item.content_hash,
                    stack_order: item.stack_order,
                    created_at: item.created_at,
                    updated_at: item.updated_at,
                    deleted_at: item.deleted_at,
                    server_seq: seq,
                    encryption: item.encryption,
                };
                st.notes.insert(item.id.clone(), (rec, req.device_id.clone()));
                accepted.push(SyncAcceptedItem {
                    id: item.id.clone(),
                    server_seq: seq,
                });
                pushed_ids.insert(item.id);
            }

            let mut pulled: Vec<SyncWireRecord> = st
                .notes
                .values()
                .filter(|(rec, _)| rec.server_seq > req.cursor && !pushed_ids.contains(&rec.id))
                .map(|(rec, _)| rec.clone())
                .collect();
            pulled.sort_by_key(|r| r.server_seq);

            let resp = serde_json::to_vec(&SyncResponse {
                server_time: format_ts(Utc::now()),
                cursor: st.seq,
                has_more: false,
                accepted,
                rejected,
                changes: pulled,
            })
            .unwrap();
            write_http_response(stream, 200, "OK", "application/json", &resp);
            return;
        }

        if let Some(raw_fname) = path.strip_prefix("/v1/images/") {
            st.seen_image_paths.push(path.to_owned());
            let fname = percent_decode_segment(raw_fname);
            if !st.r2_enabled {
                write_http_response(stream, 501, "Not Implemented", "application/json", br#"{"error":"r2_disabled"}"#);
                return;
            }
            if let Some(&forced_status) = st.forced_image_status.get(&fname) {
                let reason = match forced_status {
                    400 => "Bad Request",
                    413 => "Payload Too Large",
                    _ => "Error",
                };
                write_http_response(stream, forced_status, reason, "application/json", br#"{"error":"forced"}"#);
                return;
            }
            match method {
                "HEAD" => {
                    if st.images.contains_key(&fname) {
                        write_http_response(stream, 200, "OK", "application/octet-stream", b"");
                    } else {
                        write_http_response(stream, 404, "Not Found", "application/json", b"");
                    }
                }
                "PUT" => {
                    st.images.insert(fname, body);
                    write_http_response(stream, 201, "Created", "application/json", br#"{"ok":true}"#);
                }
                "GET" => {
                    if let Some(data) = st.images.get(&fname) {
                        write_http_response(stream, 200, "OK", "application/octet-stream", data);
                    } else {
                        write_http_response(stream, 404, "Not Found", "application/json", b"");
                    }
                }
                _ => write_http_response(stream, 405, "Method Not Allowed", "text/plain", b""),
            }
            return;
        }

        write_http_response(stream, 404, "Not Found", "text/plain", b"not found");
    }

    #[test]
    fn privacy_gate_blocks_sync_when_off() {
        let mut s = Settings {
            sync_server_url: "https://example.workers.dev".into(),
            sync_auth_token: "secret".into(),
            ..Default::default()
        };
        assert!(matches!(
            SyncConfig::from_settings(&s),
            Err(SyncError::DisabledByPrivacyGate)
        ));
        s.privacy_allow_sync = true;
        let cfg = SyncConfig::from_settings(&s).unwrap();
        assert_eq!(cfg.server_url, "https://example.workers.dev");
    }

    #[test]
    fn two_devices_sync_notes_slots_void_purges_and_images_end_to_end() {
        let server = MockSyncServer::start("tok-123", true);
        let cfg = SyncConfig::new(&server.url, "tok-123", true).unwrap();

        let dir_mac = std::env::temp_dir().join(format!("rustnotes-mac-{}", uuid::Uuid::new_v4()));
        let dir_lin = std::env::temp_dir().join(format!("rustnotes-lin-{}", uuid::Uuid::new_v4()));
        let mut mac = NoteStore::open(&dir_mac.join("notes.db")).unwrap();
        let mut linux = NoteStore::open(&dir_lin.join("notes.db")).unwrap();

        // Health check works & bad token fails with Unauthorized
        let health = test_connection(&cfg, &mac.device_id().unwrap()).unwrap();
        assert!(health.ok && health.r2_enabled);
        let bad_cfg = SyncConfig::new(&server.url, "wrong", true).unwrap();
        assert!(matches!(
            test_connection(&bad_cfg, "dev"),
            Err(SyncError::Unauthorized)
        ));

        // Mac creates an ephemeral note with an inline image, and edits Slot 0 (Mercury/Zeus)
        let img_bytes = b"\x89PNG\r\n\x1a\nfake-screenshot-bytes";
        let rel_img = save_image_bytes(&dir_mac, img_bytes, "png").unwrap();
        let mac_note = mac
            .create_ephemeral(&format!("Hello from macOS\n![shot]({rel_img})"))
            .unwrap();
        let slot0_id = NoteId::for_slot(SlotIndex::ALL[0]);
        mac.update_note_content(&slot0_id, "Shared Slot Zero").unwrap();

        let mac_sum = run_sync_once(&mut mac, &dir_mac, &cfg).unwrap();
        assert_eq!(mac_sum.pushed, 2);
        assert_eq!(mac_sum.images_uploaded, 1);

        // Linux syncs -> receives the ephemeral note, slot 0 update, and the image bytes!
        let lin_sum = run_sync_once(&mut linux, &dir_lin, &cfg).unwrap();
        assert_eq!(lin_sum.pulled, 2);
        assert_eq!(lin_sum.images_downloaded, 1);
        assert_eq!(
            linux.get_note(&mac_note.id).unwrap().unwrap().content,
            mac_note.content
        );
        assert_eq!(
            linux.get_note(&slot0_id).unwrap().unwrap().content,
            "Shared Slot Zero"
        );
        let lin_img_path = dir_lin.join(&rel_img);
        assert_eq!(fs::read(&lin_img_path).unwrap(), img_bytes);

        // Linux deletes note to The Void -> Mac receives it in The Void
        linux.delete_to_void(&mac_note.id).unwrap();
        run_sync_once(&mut linux, &dir_lin, &cfg).unwrap();
        run_sync_once(&mut mac, &dir_mac, &cfg).unwrap();
        assert!(mac.get_note(&mac_note.id).unwrap().is_none());
        assert_eq!(mac.list_void().unwrap().len(), 1);
        assert_eq!(mac.list_void().unwrap()[0].id, mac_note.id);

        // Mac permanently destroys it from The Void -> Linux purges it too
        mac.destroy_from_void(&mac_note.id).unwrap();
        run_sync_once(&mut mac, &dir_mac, &cfg).unwrap();
        run_sync_once(&mut linux, &dir_lin, &cfg).unwrap();
        assert!(linux.list_void().unwrap().is_empty());
        assert!(linux.get_note(&mac_note.id).unwrap().is_none());

        let _ = fs::remove_dir_all(&dir_mac);
        let _ = fs::remove_dir_all(&dir_lin);
    }

    #[test]
    fn concurrent_edits_create_conflict_copy_with_zero_data_loss() {
        let server = MockSyncServer::start("tok-conflict", false);
        let cfg = SyncConfig::new(&server.url, "tok-conflict", true).unwrap();

        let dir_a = std::env::temp_dir().join(format!("rustnotes-ca-{}", uuid::Uuid::new_v4()));
        let dir_b = std::env::temp_dir().join(format!("rustnotes-cb-{}", uuid::Uuid::new_v4()));
        let mut dev_a = NoteStore::open(&dir_a.join("notes.db")).unwrap();
        let mut dev_b = NoteStore::open(&dir_b.join("notes.db")).unwrap();

        // Seed shared note and sync to both
        let shared = dev_a.create_ephemeral("Base version").unwrap();
        run_sync_once(&mut dev_a, &dir_a, &cfg).unwrap();
        run_sync_once(&mut dev_b, &dir_b, &cfg).unwrap();

        // Both edit offline!
        dev_a
            .update_note_content(&shared.id, "Edit from MacBook")
            .unwrap();
        std::thread::sleep(Duration::from_millis(15));
        dev_b
            .update_note_content(&shared.id, "Newer edit from Linux")
            .unwrap();

        // Device A pushes first
        let sum_a = run_sync_once(&mut dev_a, &dir_a, &cfg).unwrap();
        assert_eq!(sum_a.pushed, 1);

        // Device B pushes second -> server rejects with conflict -> B resolves LWW + conflict copy -> pushes converged result
        let sum_b = run_sync_once(&mut dev_b, &dir_b, &cfg).unwrap();
        assert_eq!(sum_b.conflicts, 1);
        assert_eq!(
            dev_b.get_note(&shared.id).unwrap().unwrap().content,
            "Newer edit from Linux"
        );
        let b_contents: Vec<String> = dev_b
            .list_ephemeral()
            .unwrap()
            .into_iter()
            .map(|n| n.content)
            .collect();
        assert!(b_contents
            .iter()
            .any(|c| c.contains("Conflict copy") && c.contains("Edit from MacBook")));

        // Device A pulls -> now both devices have BOTH edits preserved!
        run_sync_once(&mut dev_a, &dir_a, &cfg).unwrap();
        assert_eq!(
            dev_a.get_note(&shared.id).unwrap().unwrap().content,
            "Newer edit from Linux"
        );
        let a_contents: Vec<String> = dev_a
            .list_ephemeral()
            .unwrap()
            .into_iter()
            .map(|n| n.content)
            .collect();
        assert!(a_contents
            .iter()
            .any(|c| c.contains("Conflict copy") && c.contains("Edit from MacBook")));

        let _ = fs::remove_dir_all(&dir_a);
        let _ = fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn non_conflict_rejection_does_not_set_had_conflicts() {
        let server = MockSyncServer::start("tok-rej", false);
        server.state.lock().unwrap().forced_reject_reason =
            Some("content_too_large".to_owned());
        let cfg = SyncConfig::new(&server.url, "tok-rej", false).unwrap();

        let dir = std::env::temp_dir().join(format!("rustnotes-rej-{}", uuid::Uuid::new_v4()));
        let mut store = NoteStore::open(&dir.join("notes.db")).unwrap();
        let note = store.create_ephemeral("Oversized note").unwrap();

        let batch = prepare_sync_batch(&mut store, &dir, &cfg).unwrap();
        let resp = execute_sync_batch(batch, &dir).unwrap();
        assert!(!resp.had_conflicts);
        assert_eq!(
            resp.rejected_non_conflict,
            vec![(note.id.as_str().to_owned(), "content_too_large".to_owned())]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn image_sync_percent_encodes_spaces_and_skips_400_413_without_aborting_notes() {
        assert_eq!(
            percent_encode_path_segment("my diagram (1).png"),
            "my%20diagram%20%281%29.png"
        );
        assert_eq!(
            percent_encode_path_segment("img-20260101-abcd.png"),
            "img-20260101-abcd.png"
        );

        let server = MockSyncServer::start("tok-img", true);
        server
            .state
            .lock()
            .unwrap()
            .forced_image_status
            .insert("too-big.png".to_owned(), 413);
        server
            .state
            .lock()
            .unwrap()
            .forced_image_status
            .insert("bad-img.png".to_owned(), 400);

        let cfg = SyncConfig::new(&server.url, "tok-img", true).unwrap();
        let dir_a = std::env::temp_dir().join(format!("rustnotes-imga-{}", uuid::Uuid::new_v4()));
        let dir_b = std::env::temp_dir().join(format!("rustnotes-imgb-{}", uuid::Uuid::new_v4()));
        let mut dev_a = NoteStore::open(&dir_a.join("notes.db")).unwrap();
        let mut dev_b = NoteStore::open(&dir_b.join("notes.db")).unwrap();

        let ok_bytes = b"\x89PNG\r\n\x1a\nspaced-image-bytes";
        save_managed_image_bytes(&dir_a, "my diagram (1).png", ok_bytes).unwrap();
        save_managed_image_bytes(&dir_a, "too-big.png", b"\x89PNG\r\n\x1a\nbig").unwrap();
        save_managed_image_bytes(&dir_a, "bad-img.png", b"\x89PNG\r\n\x1a\nbad").unwrap();

        let note = dev_a
            .create_ephemeral(
                "Note with images\n![ok](<images/my diagram (1).png>)\n![big](images/too-big.png)\n![bad](images/bad-img.png)",
            )
            .unwrap();

        // Push from A: 413 and 400 images are skipped non-fatally while note and spaced image succeed
        let batch_a = prepare_sync_batch(&mut dev_a, &dir_a, &cfg).unwrap();
        let resp_a = execute_sync_batch(batch_a, &dir_a).unwrap();
        assert_eq!(resp_a.accepted.len(), 1);
        assert_eq!(resp_a.uploaded_images, vec!["my diagram (1).png".to_owned()]);
        assert_eq!(resp_a.skipped_images.len(), 2);
        assert!(resp_a.skipped_images.contains(&("too-big.png".to_owned(), 413)));
        assert!(resp_a.skipped_images.contains(&("bad-img.png".to_owned(), 400)));
        commit_sync_batch(&mut dev_a, &resp_a).unwrap();

        // Verify the wire path was percent-encoded
        assert!(server
            .state
            .lock()
            .unwrap()
            .seen_image_paths
            .iter()
            .any(|p| p == "/v1/images/my%20diagram%20%281%29.png"));

        // Pull on B: note pulls cleanly, spaced image downloads, 413 & 400 downloads skip non-fatally
        let batch_b = prepare_sync_batch(&mut dev_b, &dir_b, &cfg).unwrap();
        let resp_b = execute_sync_batch(batch_b, &dir_b).unwrap();
        assert_eq!(resp_b.downloaded_images, vec!["my diagram (1).png".to_owned()]);
        assert_eq!(resp_b.skipped_images.len(), 2);
        commit_sync_batch(&mut dev_b, &resp_b).unwrap();

        assert_eq!(
            dev_b.get_note(&note.id).unwrap().unwrap().content,
            note.content
        );
        assert_eq!(
            fs::read(dir_b.join(IMAGES_DIR_NAME).join("my diagram (1).png")).unwrap(),
            ok_bytes
        );

        let _ = fs::remove_dir_all(&dir_a);
        let _ = fs::remove_dir_all(&dir_b);
    }
}
