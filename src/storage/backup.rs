use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration as StdDuration;

use chrono::{DateTime, Utc};
use rusqlite::{backup::Backup, Connection, OpenFlags, OptionalExtension};
use thiserror::Error;

use crate::domain::BackupInterval;
use crate::storage::images::{validate_managed_image_filename, IMAGES_DIR_NAME};

const BACKUP_PREFIX: &str = "rustnotes-backup-";
const BACKUP_EXT: &str = "db";
const SQLITE_HEADER_MAGIC: &[u8; 16] = b"SQLite format 3\0";
const SQLITE_MIN_HEADER_LEN: usize = 100;

#[derive(Debug, Error)]
pub enum BackupError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("sqlite backup error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("source file does not exist: {0}")]
    SourceMissing(PathBuf),
    #[error("invalid backup file: {0}")]
    InvalidBackup(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupInfo {
    pub path: PathBuf,
    pub filename: String,
    pub modified: DateTime<Utc>,
    pub size_bytes: u64,
}

pub fn backup_images_dir(backup_file: &Path) -> Option<PathBuf> {
    let stem = backup_file.file_stem()?.to_str()?;
    let parent = backup_file.parent().unwrap_or_else(|| Path::new("."));
    Some(parent.join(format!("{stem}.images")))
}

pub fn validate_sqlite_backup(backup_file: &Path) -> Result<(), BackupError> {
    if !backup_file.exists() {
        return Err(BackupError::SourceMissing(backup_file.to_path_buf()));
    }
    let meta = fs::metadata(backup_file)?;
    if !meta.is_file() {
        return Err(BackupError::InvalidBackup(
            "backup path is not a regular file".to_owned(),
        ));
    }
    if meta.len() < SQLITE_MIN_HEADER_LEN as u64 {
        return Err(BackupError::InvalidBackup(format!(
            "file is smaller than {SQLITE_MIN_HEADER_LEN} bytes"
        )));
    }

    let mut header = [0u8; SQLITE_MIN_HEADER_LEN];
    let mut file = File::open(backup_file)?;
    file.read_exact(&mut header).map_err(|err| {
        BackupError::InvalidBackup(format!("failed to read SQLite header: {err}"))
    })?;
    if &header[..SQLITE_HEADER_MAGIC.len()] != SQLITE_HEADER_MAGIC {
        return Err(BackupError::InvalidBackup(
            "missing SQLite format 3 header".to_owned(),
        ));
    }
    drop(file);

    let conn = Connection::open_with_flags(
        backup_file,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|err| BackupError::InvalidBackup(format!("cannot open SQLite database: {err}")))?;

    let mut stmt = conn
        .prepare("PRAGMA integrity_check")
        .map_err(|err| BackupError::InvalidBackup(format!("integrity check failed: {err}")))?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|err| BackupError::InvalidBackup(format!("integrity check query failed: {err}")))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| BackupError::InvalidBackup(format!("integrity check read failed: {err}")))?;
    if rows.len() != 1 || !rows[0].eq_ignore_ascii_case("ok") {
        let detail = if rows.is_empty() {
            "empty result".to_owned()
        } else {
            rows.join("; ")
        };
        return Err(BackupError::InvalidBackup(format!(
            "PRAGMA integrity_check failed: {detail}"
        )));
    }

    let has_notes: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='notes'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|err| BackupError::InvalidBackup(format!("schema check failed: {err}")))?;
    if has_notes.is_none() {
        return Err(BackupError::InvalidBackup(
            "backup database is missing required 'notes' table".to_owned(),
        ));
    }

    Ok(())
}

pub fn create_backup(
    db_path: &Path,
    backup_dir: &Path,
    keep_limit: usize,
) -> Result<PathBuf, BackupError> {
    if !db_path.exists() {
        return Err(BackupError::SourceMissing(db_path.to_path_buf()));
    }

    fs::create_dir_all(backup_dir)?;

    let target = unique_backup_path(backup_dir);
    let tmp_path = backup_dir.join(format!(".{}.tmp", uuid::Uuid::new_v4()));

    let copy_result = sqlite_online_backup(db_path, &tmp_path);
    if let Err(err) = copy_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    fs::rename(&tmp_path, &target)?;

    if let Err(err) = snapshot_images_for_backup(db_path, &target) {
        let _ = fs::remove_file(&target);
        return Err(err);
    }

    let clamped_limit = keep_limit.clamp(1, 100);
    let backups = list_backups(backup_dir)?;
    for stale in backups.into_iter().skip(clamped_limit) {
        if let Some(stale_images) = backup_images_dir(&stale.path) {
            let _ = fs::remove_dir_all(stale_images);
        }
        let _ = fs::remove_file(stale.path);
    }

    Ok(target)
}

pub fn list_backups(backup_dir: &Path) -> Result<Vec<BackupInfo>, BackupError> {
    if !backup_dir.exists() {
        return Ok(Vec::new());
    }

    let mut entries = Vec::new();
    for entry in fs::read_dir(backup_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(filename) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        if !filename.starts_with(BACKUP_PREFIX) || path.extension().and_then(|e| e.to_str()) != Some(BACKUP_EXT) {
            continue;
        }

        let meta = entry.metadata()?;
        let modified: DateTime<Utc> = meta
            .modified()
            .map(DateTime::<Utc>::from)
            .unwrap_or_else(|_| Utc::now());

        entries.push(BackupInfo {
            path,
            filename,
            modified,
            size_bytes: meta.len(),
        });
    }

    entries.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| b.filename.cmp(&a.filename))
    });

    Ok(entries)
}

pub fn restore_backup(
    backup_file: &Path,
    db_path: &Path,
    backup_dir: &Path,
    keep_limit: usize,
) -> Result<PathBuf, BackupError> {
    validate_sqlite_backup(backup_file)?;

    let db_parent = db_path.parent().unwrap_or_else(|| Path::new("."));
    if !db_parent.as_os_str().is_empty() {
        fs::create_dir_all(db_parent)?;
    }

    let staged_restore = db_parent.join(format!(".rustnotes-restore-{}.tmp", uuid::Uuid::new_v4()));

    if let Err(err) = fs::copy(backup_file, &staged_restore) {
        let _ = fs::remove_file(&staged_restore);
        return Err(err.into());
    }

    let staged_images = match stage_backup_images(backup_file, db_parent) {
        Ok(staged) => staged,
        Err(err) => {
            let _ = fs::remove_file(&staged_restore);
            return Err(err);
        }
    };

    let pre_restore_backup = if db_path.exists() {
        match create_backup(db_path, backup_dir, keep_limit) {
            Ok(path) => path,
            Err(err) => {
                let _ = fs::remove_file(&staged_restore);
                if let Some(dir) = &staged_images {
                    let _ = fs::remove_dir_all(dir);
                }
                return Err(err);
            }
        }
    } else {
        db_path.to_path_buf()
    };

    remove_sqlite_sidecars(db_path);
    if let Err(err) = fs::rename(&staged_restore, db_path) {
        let _ = fs::remove_file(&staged_restore);
        if let Some(dir) = &staged_images {
            let _ = fs::remove_dir_all(dir);
        }
        return Err(err.into());
    }

    if let Some(staged_dir) = staged_images {
        let apply_res = apply_staged_images(&staged_dir, db_path);
        let _ = fs::remove_dir_all(&staged_dir);
        apply_res?;
    }

    Ok(pre_restore_backup)
}

fn collect_managed_image_files(dir: &Path) -> Result<Vec<(String, PathBuf)>, BackupError> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !validate_managed_image_filename(&name) {
            continue;
        }
        files.push((name, entry.path()));
    }
    Ok(files)
}

fn snapshot_images_for_backup(db_path: &Path, backup_file: &Path) -> Result<(), BackupError> {
    let live_images_dir = db_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(IMAGES_DIR_NAME);
    let files = collect_managed_image_files(&live_images_dir)?;
    if files.is_empty() {
        return Ok(());
    }

    let Some(dest_dir) = backup_images_dir(backup_file) else {
        return Ok(());
    };
    let parent = dest_dir.parent().unwrap_or_else(|| Path::new("."));
    let stem = backup_file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("backup");
    let tmp_dir = parent.join(format!(".{stem}.images.{}.tmp", uuid::Uuid::new_v4()));
    fs::create_dir_all(&tmp_dir)?;

    for (name, src_path) in files {
        if let Err(err) = fs::copy(&src_path, tmp_dir.join(&name)) {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err(err.into());
        }
    }

    if let Err(err) = fs::rename(&tmp_dir, &dest_dir) {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(err.into());
    }

    Ok(())
}

fn stage_backup_images(
    backup_file: &Path,
    db_parent: &Path,
) -> Result<Option<PathBuf>, BackupError> {
    let Some(src_dir) = backup_images_dir(backup_file) else {
        return Ok(None);
    };
    let files = collect_managed_image_files(&src_dir)?;
    if files.is_empty() {
        return Ok(None);
    }

    let staged_dir = db_parent.join(format!(
        ".rustnotes-restore-images-{}.tmp",
        uuid::Uuid::new_v4()
    ));
    fs::create_dir_all(&staged_dir)?;
    for (name, src_path) in files {
        if let Err(err) = fs::copy(&src_path, staged_dir.join(&name)) {
            let _ = fs::remove_dir_all(&staged_dir);
            return Err(err.into());
        }
    }
    Ok(Some(staged_dir))
}

fn apply_staged_images(staged_dir: &Path, db_path: &Path) -> Result<(), BackupError> {
    let files = collect_managed_image_files(staged_dir)?;
    if files.is_empty() {
        return Ok(());
    }
    let live_images_dir = db_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(IMAGES_DIR_NAME);
    fs::create_dir_all(&live_images_dir)?;

    for (name, src_path) in files {
        let dest = live_images_dir.join(&name);
        if fs::rename(&src_path, &dest).is_err() {
            let tmp = live_images_dir.join(format!(".{name}.{}.tmp", uuid::Uuid::new_v4()));
            if let Err(err) = fs::copy(&src_path, &tmp) {
                let _ = fs::remove_file(&tmp);
                return Err(err.into());
            }
            if let Err(err) = fs::rename(&tmp, &dest) {
                let _ = fs::remove_file(&tmp);
                return Err(err.into());
            }
        }
    }
    Ok(())
}

pub fn should_auto_backup(
    last_backup: Option<DateTime<Utc>>,
    interval: BackupInterval,
    now: DateTime<Utc>,
) -> bool {
    let Some(required_elapsed) = interval.duration() else {
        return false;
    };
    let Some(last) = last_backup else {
        return true;
    };
    now.signed_duration_since(last) >= required_elapsed
}

fn sqlite_online_backup(src_path: &Path, dst_path: &Path) -> Result<(), BackupError> {
    let src = Connection::open_with_flags(
        src_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let mut dst = Connection::open(dst_path)?;
    {
        let backup = Backup::new(&src, &mut dst)?;
        backup.run_to_completion(100, StdDuration::from_millis(5), None)?;
    }
    Ok(())
}

fn unique_backup_path(backup_dir: &Path) -> PathBuf {
    let stamp = Utc::now().format("%Y%m%d-%H%M%S-%6f");
    for seq in 0u32..1000 {
        let candidate = backup_dir.join(format!("{BACKUP_PREFIX}{stamp}-{seq:03}.{BACKUP_EXT}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    backup_dir.join(format!(
        "{BACKUP_PREFIX}{stamp}-{}.{BACKUP_EXT}",
        uuid::Uuid::new_v4()
    ))
}

fn remove_sqlite_sidecars(db_path: &Path) {
    let mut wal = db_path.as_os_str().to_os_string();
    wal.push("-wal");
    let _ = fs::remove_file(PathBuf::from(wal));

    let mut shm = db_path.as_os_str().to_os_string();
    shm.push("-shm");
    let _ = fs::remove_file(PathBuf::from(shm));
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;
    use crate::storage::NoteStore;

    fn temp_workspace(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rustnotes-{label}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn create_list_and_enforce_keep_limit() {
        let root = temp_workspace("backup-limit");
        let db_path = root.join("notes.db");
        let backup_dir = root.join("backups");

        let store = NoteStore::open(&db_path).unwrap();
        store.create_ephemeral("snapshot 1").unwrap();

        let b1 = create_backup(&db_path, &backup_dir, 2).unwrap();
        store.create_ephemeral("snapshot 2").unwrap();
        let b2 = create_backup(&db_path, &backup_dir, 2).unwrap();
        store.create_ephemeral("snapshot 3").unwrap();
        let b3 = create_backup(&db_path, &backup_dir, 2).unwrap();

        let listed = list_backups(&backup_dir).unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].path, b3);
        assert_eq!(listed[1].path, b2);
        assert!(!b1.exists());
        assert!(listed[0].size_bytes > 0);

        drop(store);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_backs_up_current_db_and_replaces_content() {
        let root = temp_workspace("backup-restore");
        let db_path = root.join("notes.db");
        let backup_dir = root.join("backups");

        {
            let store = NoteStore::open(&db_path).unwrap();
            store.create_ephemeral("before restore").unwrap();
        }

        let snapshot = create_backup(&db_path, &backup_dir, 10).unwrap();

        {
            let store = NoteStore::open(&db_path).unwrap();
            store.create_ephemeral("after snapshot").unwrap();
        }

        let safety_backup = restore_backup(&snapshot, &db_path, &backup_dir, 10).unwrap();
        assert!(safety_backup.exists());
        assert_ne!(safety_backup, snapshot);

        {
            let restored = NoteStore::open(&db_path).unwrap();
            let contents: Vec<String> = restored
                .list_ephemeral()
                .unwrap()
                .into_iter()
                .map(|n| n.content)
                .collect();
            assert!(contents.contains(&"before restore".to_owned()));
            assert!(!contents.contains(&"after snapshot".to_owned()));
        }

        {
            let safety_store = NoteStore::open(&safety_backup).unwrap();
            let contents: Vec<String> = safety_store
                .list_ephemeral()
                .unwrap()
                .into_iter()
                .map(|n| n.content)
                .collect();
            assert!(contents.contains(&"after snapshot".to_owned()));
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_succeeds_even_when_keep_limit_is_one() {
        let root = temp_workspace("backup-limit-one");
        let db_path = root.join("notes.db");
        let backup_dir = root.join("backups");

        {
            let store = NoteStore::open(&db_path).unwrap();
            store.create_ephemeral("v1").unwrap();
        }

        let snapshot = create_backup(&db_path, &backup_dir, 1).unwrap();

        {
            let store = NoteStore::open(&db_path).unwrap();
            store.create_ephemeral("v2").unwrap();
        }

        let safety = restore_backup(&snapshot, &db_path, &backup_dir, 1).unwrap();
        assert!(safety.exists());
        assert_eq!(list_backups(&backup_dir).unwrap().len(), 1);

        let restored = NoteStore::open(&db_path).unwrap();
        let contents: Vec<String> = restored
            .list_ephemeral()
            .unwrap()
            .into_iter()
            .map(|n| n.content)
            .collect();
        assert!(contents.contains(&"v1".to_owned()));
        assert!(!contents.contains(&"v2".to_owned()));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_paths_and_empty_dir_behave_cleanly() {
        let root = temp_workspace("backup-missing");
        let missing_db = root.join("nope.db");
        let missing_dir = root.join("no-backups-yet");

        assert!(list_backups(&missing_dir).unwrap().is_empty());
        assert!(matches!(
            create_backup(&missing_db, &missing_dir, 5),
            Err(BackupError::SourceMissing(_))
        ));
        assert!(matches!(
            restore_backup(&missing_db, &root.join("notes.db"), &missing_dir, 5),
            Err(BackupError::SourceMissing(_))
        ));

        let db_path = root.join("notes.db");
        let store = NoteStore::open(&db_path).unwrap();
        store.create_ephemeral("keep zero clamped to one").unwrap();
        let kept = create_backup(&db_path, &missing_dir, 0).unwrap();
        assert!(kept.exists());
        assert_eq!(list_backups(&missing_dir).unwrap().len(), 1);

        drop(store);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn should_auto_backup_respects_interval() {
        let now = Utc::now();
        assert!(!should_auto_backup(None, BackupInterval::Never, now));
        assert!(should_auto_backup(None, BackupInterval::Hour1, now));
        assert!(!should_auto_backup(
            Some(now - Duration::minutes(59)),
            BackupInterval::Hour1,
            now
        ));
        assert!(should_auto_backup(
            Some(now - Duration::minutes(60)),
            BackupInterval::Hour1,
            now
        ));
        assert!(should_auto_backup(
            Some(now - Duration::days(31)),
            BackupInterval::Month1,
            now
        ));
    }

    #[test]
    fn corrupt_and_invalid_backups_rejected_without_touching_live_db() {
        let root = temp_workspace("backup-corrupt");
        let db_path = root.join("notes.db");
        let backup_dir = root.join("backups");

        let live_id = {
            let store = NoteStore::open(&db_path).unwrap();
            let note = store.create_ephemeral("Live precious note").unwrap();
            note.id
        };

        // 1. Short non-SQLite file
        let short_bad = root.join("short-corrupt.db");
        fs::write(&short_bad, b"NOT A SQLITE FILE").unwrap();
        assert!(matches!(
            restore_backup(&short_bad, &db_path, &backup_dir, 10),
            Err(BackupError::InvalidBackup(_))
        ));

        // 2. Large non-SQLite garbage (>= 100 bytes)
        let big_bad = root.join("big-corrupt.db");
        fs::write(&big_bad, vec![b'X'; 4096]).unwrap();
        assert!(matches!(
            restore_backup(&big_bad, &db_path, &backup_dir, 10),
            Err(BackupError::InvalidBackup(_))
        ));

        // 3. Valid SQLite file missing the `notes` table
        let wrong_schema = root.join("wrong-schema.db");
        {
            let conn = Connection::open(&wrong_schema).unwrap();
            conn.execute_batch("CREATE TABLE unrelated (id INTEGER PRIMARY KEY);")
                .unwrap();
        }
        assert!(matches!(
            restore_backup(&wrong_schema, &db_path, &backup_dir, 10),
            Err(BackupError::InvalidBackup(_))
        ));

        // 4. Valid SQLite header followed by corrupted body pages
        let valid_snapshot = create_backup(&db_path, &backup_dir, 10).unwrap();
        let mut corrupted_bytes = fs::read(&valid_snapshot).unwrap();
        for b in corrupted_bytes.iter_mut().skip(100) {
            *b ^= 0xFF;
        }
        let body_corrupt = root.join("body-corrupt.db");
        fs::write(&body_corrupt, &corrupted_bytes).unwrap();
        assert!(matches!(
            restore_backup(&body_corrupt, &db_path, &backup_dir, 10),
            Err(BackupError::InvalidBackup(_))
        ));

        // Live database must remain 100% intact and no extra pre-restore backups created
        assert_eq!(list_backups(&backup_dir).unwrap().len(), 1);
        let live_store = NoteStore::open(&db_path).unwrap();
        assert_eq!(
            live_store.get_note(&live_id).unwrap().unwrap().content,
            "Live precious note"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn backup_and_restore_preserves_images_and_prunes_companion_dirs() {
        let root = temp_workspace("backup-images");
        let db_path = root.join("notes.db");
        let backup_dir = root.join("backups");

        let img_bytes = b"\x89PNG\r\n\x1a\nfake-png-payload-bytes".to_vec();
        let rel = crate::storage::save_image_bytes(&root, &img_bytes, "png").unwrap();
        let img_path = crate::storage::resolve_image_path(&root, &rel).unwrap();

        {
            let store = NoteStore::open(&db_path).unwrap();
            store
                .create_ephemeral(&format!("Photo note\n![pic]({rel})"))
                .unwrap();
        }

        // Create 3 backups with keep_limit = 2 -> b1 and b1.images must be pruned
        let b1 = create_backup(&db_path, &backup_dir, 2).unwrap();
        let b1_images = backup_images_dir(&b1).unwrap();
        assert!(b1_images.is_dir());

        let b2 = create_backup(&db_path, &backup_dir, 2).unwrap();
        let b2_images = backup_images_dir(&b2).unwrap();
        assert!(b2_images.is_dir());

        let b3 = create_backup(&db_path, &backup_dir, 2).unwrap();
        let b3_images = backup_images_dir(&b3).unwrap();
        assert!(b3_images.is_dir());
        assert!(!b1.exists());
        assert!(!b1_images.exists(), "pruned backup's .images dir must be removed");

        // Mutate live DB and delete live image on disk
        {
            let store = NoteStore::open(&db_path).unwrap();
            let note = &store.list_ephemeral().unwrap()[0];
            store.update_note_content(&note.id, "Overwritten").unwrap();
        }
        fs::remove_file(&img_path).unwrap();
        assert!(!img_path.exists());

        // Restore with keep_limit = 1 to verify staged images survive pruning during restore
        restore_backup(&b3, &db_path, &backup_dir, 1).unwrap();
        assert!(img_path.exists());
        assert_eq!(fs::read(&img_path).unwrap(), img_bytes);
        let restored = NoteStore::open(&db_path).unwrap();
        assert!(restored
            .list_ephemeral()
            .unwrap()
            .iter()
            .any(|n| n.content.contains("Photo note")));

        let _ = fs::remove_dir_all(&root);
    }
}
