pub mod backup;
pub mod db;
pub mod images;

pub use backup::{
    backup_images_dir, create_backup, list_backups, restore_backup, should_auto_backup,
    validate_sqlite_backup, BackupError, BackupInfo,
};
pub use db::{
    NoteStore, StoreError, SyncApplyStats, SyncLocalRecord, SyncRecordStatus, SyncRemoteRecord,
};
pub use images::{
    cleanup_orphan_images, extract_managed_image_filenames, format_image_markdown,
    import_image_file, insert_image_markdown, is_supported_image_extension,
    is_supported_image_file, managed_image_rel_path, probe_image_dimensions,
    remove_image_markdown, resolve_image_path, sanitize_alt_text, save_image_bytes,
    save_managed_image_bytes, validate_managed_image_filename, ImageStoreError, IMAGES_DIR_NAME,
    MAX_IMAGE_BYTES, SUPPORTED_IMAGE_EXTENSIONS,
};
