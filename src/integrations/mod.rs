pub mod currency;
pub mod export;
pub mod ocr;
pub mod sync;
pub mod updater;
pub mod url_scheme;

pub use currency::{fetch_daily_rates, parse_rates_json, CurrencyError};
pub use export::{
    build_bear_url, build_custom_url, build_obsidian_url, export_all_to_zip,
    export_all_to_zip_full, export_all_to_zip_with_images, export_to_markdown, export_to_pdf,
    export_to_txt, prepare_export_content,
};
pub use ocr::{is_supported_image_path, ocr_image_bytes, ocr_image_file, OcrError};
pub use sync::{
    commit_sync_batch, execute_sync_batch, prepare_sync_batch, run_sync_once, test_connection,
    HealthResponse, SyncBatchRequest, SyncBatchResponse, SyncConfig, SyncCycleSummary, SyncError,
    SyncEvent, SyncState, SYNC_TOKEN_ENV, SYNC_URL_ENV,
};
pub use updater::{
    check_for_update, check_for_update_at, fetch_latest_update, install_update, parse_sha256sums,
    resolved_releases_api_url, select_latest_update, sha256_file, sha256_hex,
    spawn_relaunch_helper, validate_archive_entries, AvailableUpdate, InstallTarget,
    InstalledUpdate, PlatformTarget, ReleaseAsset, SemVer, UpdateCheckOutcome, UpdateError,
    UpdateEvent, UpdateState, CHECKSUMS_ASSET_NAME, CURRENT_VERSION, DEFAULT_RELEASES_API_URL,
    GITHUB_TOKEN_ENV, RELEASES_PAGE_URL, REPO_SLUG, UPDATE_API_ENV,
};
pub use url_scheme::{execute_url_action, parse_antinote_url, UrlAction, UrlActionOutcome};
