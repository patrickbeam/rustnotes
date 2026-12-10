use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration as StdDuration;

use chrono::{DateTime, Utc};
use rusqlite::{backup::Backup, Connection, OpenFlags};
use thiserror::Error;

use crate::domain::BackupInterval;

const BACKUP_PREFIX: &str = "rustnotes-backup-";
const BACKUP_EXT: &str = "db";

#[derive(Debug, Error)]
pub enum BackupError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("sqlite backup error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("source file does not exist: {0}")]
    SourceMissing(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupInfo {
    pub path: PathBuf,
    pub filename: String,
    pub modified: DateTime<Utc>,
    pub size_bytes: u64,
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

    let clamped_limit = keep_limit.clamp(1, 100);
    let backups = list_backups(backup_dir)?;
    for stale in backups.into_iter().skip(clamped_limit) {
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
    if !backup_file.exists() {
        return Err(BackupError::SourceMissing(backup_file.to_path_buf()));
    }

    if let Some(parent) = db_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let staged_restore = db_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(".rustnotes-restore-{}.tmp", uuid::Uuid::new_v4()));

    if let Err(err) = fs::copy(backup_file, &staged_restore) {
        let _ = fs::remove_file(&staged_restore);
        return Err(err.into());
    }

    let pre_restore_backup = if db_path.exists() {
        match create_backup(db_path, backup_dir, keep_limit) {
            Ok(path) => path,
            Err(err) => {
                let _ = fs::remove_file(&staged_restore);
                return Err(err);
            }
        }
    } else {
        db_path.to_path_buf()
    };

    remove_sqlite_sidecars(db_path);
    if let Err(err) = fs::rename(&staged_restore, db_path) {
        let _ = fs::remove_file(&staged_restore);
        return Err(err.into());
    }

    Ok(pre_restore_backup)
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
}
