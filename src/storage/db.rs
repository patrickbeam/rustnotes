use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::domain::{Note, NoteId, NoteSpace, Settings, SlotIndex, VoidNote};
use crate::integrations::updater::sha256_hex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncRecordStatus {
    Active,
    Void,
    Purged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncLocalRecord {
    pub id: NoteId,
    pub space: NoteSpace,
    pub status: SyncRecordStatus,
    pub content: String,
    pub content_hash: String,
    pub stack_order: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub deleted_at: Option<DateTime<Utc>>,
    pub base_server_seq: i64,
    pub base_hash: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncRemoteRecord {
    pub id: NoteId,
    pub space: NoteSpace,
    pub status: SyncRecordStatus,
    pub content: String,
    pub content_hash: String,
    pub stack_order: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub deleted_at: Option<DateTime<Utc>>,
    pub server_seq: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncApplyStats {
    pub pushed: usize,
    pub pulled: usize,
    pub conflicts: usize,
    pub remote_changed_ids: Vec<NoteId>,
}

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid timestamp stored in database: {0}")]
    InvalidTimestamp(String),
    #[error("invalid slot index stored in database: {0}")]
    InvalidSlot(i64),
}

pub struct NoteStore {
    conn: Connection,
    db_path: Option<PathBuf>,
}

impl NoteStore {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             PRAGMA mmap_size = 67108864;",
        )?;
        let mut store = Self {
            conn,
            db_path: Some(path.to_path_buf()),
        };
        store.init()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        let mut store = Self {
            conn,
            db_path: None,
        };
        store.init()?;
        Ok(store)
    }

    pub fn db_path(&self) -> Option<&Path> {
        self.db_path.as_deref()
    }

    fn init(&mut self) -> Result<(), StoreError> {
        self.conn.execute_batch(
            "PRAGMA temp_store = MEMORY;
            PRAGMA cache_size = -16000;

            CREATE TABLE IF NOT EXISTS notes (
                id TEXT PRIMARY KEY,
                slot_index INTEGER UNIQUE,
                content TEXT NOT NULL,
                stack_order INTEGER NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                CHECK (slot_index IS NULL OR (slot_index >= 0 AND slot_index <= 8))
            );
            CREATE INDEX IF NOT EXISTS idx_notes_ephemeral_order
                ON notes (stack_order DESC) WHERE slot_index IS NULL;
            CREATE INDEX IF NOT EXISTS idx_notes_ephemeral_updated_at
                ON notes (updated_at) WHERE slot_index IS NULL;

            CREATE TABLE IF NOT EXISTS the_void (
                id TEXT PRIMARY KEY,
                content TEXT NOT NULL,
                original_stack_order INTEGER NOT NULL,
                deleted_at TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_the_void_deleted_at
                ON the_void (deleted_at DESC);

            CREATE TABLE IF NOT EXISTS settings (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                json TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS currency_rates (
                code TEXT PRIMARY KEY,
                usd_rate REAL NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS sync_state (
                id TEXT PRIMARY KEY,
                dirty INTEGER NOT NULL DEFAULT 1,
                base_hash TEXT,
                server_seq INTEGER NOT NULL DEFAULT 0,
                tombstone_at TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_sync_state_dirty
                ON sync_state (dirty) WHERE dirty = 1;

            CREATE TABLE IF NOT EXISTS sync_uploaded_images (
                filename TEXT NOT NULL,
                server_url TEXT NOT NULL,
                uploaded_at TEXT NOT NULL,
                PRIMARY KEY (server_url, filename)
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS notes_fts USING fts5(
                title,
                content,
                tokenize='unicode61 remove_diacritics 2'
            );

            CREATE TRIGGER IF NOT EXISTS notes_fts_ai AFTER INSERT ON notes BEGIN
                INSERT INTO notes_fts(rowid, title, content)
                VALUES (
                    NEW.rowid,
                    CASE
                        WHEN instr(ltrim(NEW.content, char(10) || char(13) || ' ' || char(9)), char(10)) > 0
                        THEN substr(
                            ltrim(NEW.content, char(10) || char(13) || ' ' || char(9)),
                            1,
                            instr(ltrim(NEW.content, char(10) || char(13) || ' ' || char(9)), char(10)) - 1
                        )
                        ELSE ltrim(NEW.content, char(10) || char(13) || ' ' || char(9))
                    END,
                    NEW.content
                );
            END;

            CREATE TRIGGER IF NOT EXISTS notes_fts_ad AFTER DELETE ON notes BEGIN
                DELETE FROM notes_fts WHERE rowid = OLD.rowid;
            END;

            CREATE TRIGGER IF NOT EXISTS notes_fts_au AFTER UPDATE OF content ON notes BEGIN
                DELETE FROM notes_fts WHERE rowid = OLD.rowid;
                INSERT INTO notes_fts(rowid, title, content)
                VALUES (
                    NEW.rowid,
                    CASE
                        WHEN instr(ltrim(NEW.content, char(10) || char(13) || ' ' || char(9)), char(10)) > 0
                        THEN substr(
                            ltrim(NEW.content, char(10) || char(13) || ' ' || char(9)),
                            1,
                            instr(ltrim(NEW.content, char(10) || char(13) || ' ' || char(9)), char(10)) - 1
                        )
                        ELSE ltrim(NEW.content, char(10) || char(13) || ' ' || char(9))
                    END,
                    NEW.content
                );
            END;",
        )?;

        let mut valid_slots = 0usize;
        {
            let mut stmt = self.conn.prepare(
                "SELECT n.slot_index, n.id, s.id IS NOT NULL
                 FROM notes n
                 LEFT JOIN sync_state s ON s.id = n.id
                 WHERE n.slot_index IS NOT NULL",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?))
            })?;
            for row in rows {
                let (slot_raw, id, has_sync) = row?;
                if let Some(slot) = u8::try_from(slot_raw).ok().and_then(SlotIndex::new) {
                    if id == NoteId::for_slot(slot).as_str() && has_sync {
                        valid_slots += 1;
                    }
                }
            }
        }

        let (ephemeral_count, notes_count, fts_count): (i64, i64, i64) = self.conn.query_row(
            "SELECT
                (SELECT COUNT(*) FROM notes WHERE slot_index IS NULL),
                (SELECT COUNT(*) FROM notes),
                (SELECT COUNT(*) FROM notes_fts)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;

        if valid_slots == SlotIndex::ALL.len() && ephemeral_count > 0 && notes_count == fts_count {
            return Ok(());
        }

        let tx = self.conn.transaction()?;
        let now = format_ts(Utc::now());

        if valid_slots != SlotIndex::ALL.len() {
            for slot in SlotIndex::ALL {
                let canonical_id = NoteId::for_slot(slot);
                let existing: Option<(String, String)> = tx
                    .query_row(
                        "SELECT id, content FROM notes WHERE slot_index = ?1",
                        params![slot.get() as i64],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;

                match existing {
                    Some((old_id, content)) => {
                        if old_id != canonical_id.as_str() {
                            tx.execute(
                                "UPDATE notes SET id = ?1 WHERE slot_index = ?2",
                                params![canonical_id.as_str(), slot.get() as i64],
                            )?;
                            tx.execute(
                                "UPDATE OR REPLACE sync_state SET id = ?1 WHERE id = ?2",
                                params![canonical_id.as_str(), &old_id],
                            )?;
                        }
                        let has_sync: bool = tx
                            .query_row(
                                "SELECT 1 FROM sync_state WHERE id = ?1",
                                params![canonical_id.as_str()],
                                |_| Ok(true),
                            )
                            .optional()?
                            .unwrap_or(false);
                        if !has_sync {
                            let dirty = if content == slot.default_title() { 0 } else { 1 };
                            tx.execute(
                                "INSERT OR IGNORE INTO sync_state (id, dirty, base_hash, server_seq, tombstone_at)
                                 VALUES (?1, ?2, NULL, 0, NULL)",
                                params![canonical_id.as_str(), dirty],
                            )?;
                        }
                    }
                    None => {
                        tx.execute(
                            "INSERT INTO notes (id, slot_index, content, stack_order, created_at, updated_at)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                            params![
                                canonical_id.as_str(),
                                slot.get() as i64,
                                slot.default_title(),
                                slot.get() as i64,
                                &now,
                                &now
                            ],
                        )?;
                        tx.execute(
                            "INSERT OR IGNORE INTO sync_state (id, dirty, base_hash, server_seq, tombstone_at)
                             VALUES (?1, 0, NULL, 0, NULL)",
                            params![canonical_id.as_str()],
                        )?;
                    }
                }
            }
        }

        if ephemeral_count == 0 {
            let id = NoteId::new();
            tx.execute(
                "INSERT INTO notes (id, slot_index, content, stack_order, created_at, updated_at)
                 VALUES (?1, NULL, '', 1, ?2, ?3)",
                params![id.as_str(), &now, &now],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO sync_state (id, dirty, base_hash, server_seq, tombstone_at)
                 VALUES (?1, 0, NULL, 0, NULL)",
                params![id.as_str()],
            )?;
        }

        let (final_notes_count, final_fts_count): (i64, i64) = tx.query_row(
            "SELECT (SELECT COUNT(*) FROM notes), (SELECT COUNT(*) FROM notes_fts)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if final_notes_count != final_fts_count {
            tx.execute("DELETE FROM notes_fts", [])?;
            tx.execute(
                "INSERT INTO notes_fts(rowid, title, content)
                 SELECT
                     rowid,
                     CASE
                         WHEN instr(ltrim(content, char(10) || char(13) || ' ' || char(9)), char(10)) > 0
                         THEN substr(
                             ltrim(content, char(10) || char(13) || ' ' || char(9)),
                             1,
                             instr(ltrim(content, char(10) || char(13) || ' ' || char(9)), char(10)) - 1
                         )
                         ELSE ltrim(content, char(10) || char(13) || ' ' || char(9))
                     END,
                     content
                 FROM notes",
                [],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    pub fn list_ephemeral(&self) -> Result<Vec<Note>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, slot_index, content, stack_order, created_at, updated_at
             FROM notes
             WHERE slot_index IS NULL
             ORDER BY stack_order DESC, created_at DESC",
        )?;
        let rows = stmt.query_map([], map_note_row)?;
        collect_rows(rows)
    }

    pub fn list_slotted(&self) -> Result<Vec<Note>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, slot_index, content, stack_order, created_at, updated_at
             FROM notes
             WHERE slot_index IS NOT NULL
             ORDER BY slot_index ASC",
        )?;
        let rows = stmt.query_map([], map_note_row)?;
        collect_rows(rows)
    }

    pub fn get_note(&self, id: &NoteId) -> Result<Option<Note>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, slot_index, content, stack_order, created_at, updated_at
             FROM notes
             WHERE id = ?1",
        )?;
        let row = stmt
            .query_row(params![id.as_str()], map_note_row)
            .optional()?;
        row.transpose()
    }

    pub fn create_ephemeral(&self, content: &str) -> Result<Note, StoreError> {
        let now = Utc::now();
        let now_str = format_ts(now);
        let id = NoteId::new();
        let next_order: i64 = self.conn.query_row(
            "SELECT COALESCE(MAX(stack_order), 0) + 1 FROM notes WHERE slot_index IS NULL",
            [],
            |row| row.get(0),
        )?;

        self.conn.execute(
            "INSERT INTO notes (id, slot_index, content, stack_order, created_at, updated_at)
             VALUES (?1, NULL, ?2, ?3, ?4, ?5)",
            params![id.as_str(), content, next_order, &now_str, &now_str],
        )?;
        let dirty = if content.trim().is_empty() { 0 } else { 1 };
        mark_sync_dirty_conn(&self.conn, id.as_str(), dirty)?;

        Ok(Note {
            id,
            space: NoteSpace::Ephemeral,
            content: content.to_owned(),
            stack_order: next_order,
            created_at: now,
            updated_at: now,
        })
    }

    pub fn create_ephemeral_at_end(&self, content: &str) -> Result<Note, StoreError> {
        let now = Utc::now();
        let now_str = format_ts(now);
        let id = NoteId::new();
        let next_order: i64 = self.conn.query_row(
            "SELECT COALESCE(MIN(stack_order), 1) - 1 FROM notes WHERE slot_index IS NULL",
            [],
            |row| row.get(0),
        )?;

        self.conn.execute(
            "INSERT INTO notes (id, slot_index, content, stack_order, created_at, updated_at)
             VALUES (?1, NULL, ?2, ?3, ?4, ?5)",
            params![id.as_str(), content, next_order, &now_str, &now_str],
        )?;
        let dirty = if content.trim().is_empty() { 0 } else { 1 };
        mark_sync_dirty_conn(&self.conn, id.as_str(), dirty)?;

        Ok(Note {
            id,
            space: NoteSpace::Ephemeral,
            content: content.to_owned(),
            stack_order: next_order,
            created_at: now,
            updated_at: now,
        })
    }

    pub fn update_note_content(&self, id: &NoteId, content: &str) -> Result<(), StoreError> {
        let now_str = format_ts(Utc::now());
        self.conn.execute_batch("SAVEPOINT update_note_content")?;
        let res = (|| -> Result<(), StoreError> {
            self.conn.execute(
                "UPDATE notes SET content = ?1, updated_at = ?2 WHERE id = ?3",
                params![content, &now_str, id.as_str()],
            )?;
            mark_sync_dirty_conn(&self.conn, id.as_str(), 1)?;
            Ok(())
        })();
        match res {
            Ok(()) => {
                self.conn
                    .execute_batch("RELEASE SAVEPOINT update_note_content")?;
                Ok(())
            }
            Err(err) => {
                let _ = self.conn.execute_batch(
                    "ROLLBACK TO SAVEPOINT update_note_content; RELEASE SAVEPOINT update_note_content;",
                );
                Err(err)
            }
        }
    }

    pub fn promote_to_front(&self, id: &NoteId) -> Result<bool, StoreError> {
        let is_ephemeral: Option<bool> = self
            .conn
            .query_row(
                "SELECT slot_index IS NULL FROM notes WHERE id = ?1",
                params![id.as_str()],
                |row| row.get(0),
            )
            .optional()?;

        if is_ephemeral != Some(true) {
            return Ok(false);
        }

        let next_order: i64 = self.conn.query_row(
            "SELECT COALESCE(MAX(stack_order), 0) + 1 FROM notes WHERE slot_index IS NULL",
            [],
            |row| row.get(0),
        )?;

        self.conn.execute(
            "UPDATE notes SET stack_order = ?1 WHERE id = ?2 AND slot_index IS NULL",
            params![next_order, id.as_str()],
        )?;
        mark_sync_dirty_conn(&self.conn, id.as_str(), 1)?;
        Ok(true)
    }

    pub fn promote_many_to_front(&mut self, ids: &[NoteId]) -> Result<usize, StoreError> {
        let tx = self.conn.transaction()?;
        let mut seen = HashSet::new();
        let mut valid_ephemeral = Vec::new();

        for id in ids {
            if !seen.insert(id.as_str()) {
                continue;
            }
            let is_ephemeral: Option<bool> = tx
                .query_row(
                    "SELECT slot_index IS NULL FROM notes WHERE id = ?1",
                    params![id.as_str()],
                    |row| row.get(0),
                )
                .optional()?;
            if is_ephemeral == Some(true) {
                valid_ephemeral.push(id.clone());
            }
        }

        if valid_ephemeral.is_empty() {
            tx.commit()?;
            return Ok(0);
        }

        let mut next_order: i64 = tx.query_row(
            "SELECT COALESCE(MAX(stack_order), 0) + 1 FROM notes WHERE slot_index IS NULL",
            [],
            |row| row.get(0),
        )?;

        for id in valid_ephemeral.iter().rev() {
            tx.execute(
                "UPDATE notes SET stack_order = ?1 WHERE id = ?2 AND slot_index IS NULL",
                params![next_order, id.as_str()],
            )?;
            mark_sync_dirty_conn(&tx, id.as_str(), 1)?;
            next_order += 1;
        }

        let count = valid_ephemeral.len();
        tx.commit()?;
        Ok(count)
    }

    pub fn reorder_ephemeral(&mut self, ordered_ids_newest_first: &[NoteId]) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;

        let existing_ids: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT id FROM notes WHERE slot_index IS NULL ORDER BY stack_order DESC, created_at DESC",
            )?;
            let mapped = stmt.query_map([], |row| row.get::<_, String>(0))?;
            let mut out = Vec::new();
            for item in mapped {
                out.push(item?);
            }
            out
        };

        let existing_set: HashSet<&str> = existing_ids.iter().map(String::as_str).collect();
        let mut final_order: Vec<String> = Vec::with_capacity(existing_ids.len());
        let mut placed: HashSet<String> = HashSet::with_capacity(existing_ids.len());

        for id in ordered_ids_newest_first {
            if existing_set.contains(id.as_str()) && placed.insert(id.0.clone()) {
                final_order.push(id.0.clone());
            }
        }
        for id in existing_ids {
            if placed.insert(id.clone()) {
                final_order.push(id);
            }
        }

        let total = final_order.len() as i64;
        for (idx, id) in final_order.iter().enumerate() {
            let new_order = total - idx as i64;
            tx.execute(
                "UPDATE notes SET stack_order = ?1 WHERE id = ?2 AND slot_index IS NULL",
                params![new_order, id],
            )?;
            mark_sync_dirty_conn(&tx, id, 1)?;
        }

        tx.commit()?;
        Ok(())
    }

    pub fn delete_to_void(&mut self, id: &NoteId) -> Result<bool, StoreError> {
        let tx = self.conn.transaction()?;
        let moved = move_ephemeral_to_void_tx(&tx, id, Utc::now())?;
        tx.commit()?;
        Ok(moved)
    }

    pub fn delete_many_to_void(&mut self, ids: &[NoteId]) -> Result<usize, StoreError> {
        let tx = self.conn.transaction()?;
        let now = Utc::now();
        let mut moved_count = 0;
        for id in ids {
            if move_ephemeral_to_void_tx(&tx, id, now)? {
                moved_count += 1;
            }
        }
        tx.commit()?;
        Ok(moved_count)
    }

    pub fn delete_ephemeral_if_empty(&self, id: &NoteId) -> Result<bool, StoreError> {
        let content: Option<String> = self
            .conn
            .query_row(
                "SELECT content FROM notes WHERE id = ?1 AND slot_index IS NULL",
                params![id.as_str()],
                |row| row.get(0),
            )
            .optional()?;

        let Some(text) = content else {
            return Ok(false);
        };

        if !text.trim().is_empty() {
            return Ok(false);
        }

        let affected = self.conn.execute(
            "DELETE FROM notes WHERE id = ?1 AND slot_index IS NULL",
            params![id.as_str()],
        )?;
        if affected > 0 {
            let synced_before: Option<(i64, Option<String>)> = self
                .conn
                .query_row(
                    "SELECT server_seq, base_hash FROM sync_state WHERE id = ?1",
                    params![id.as_str()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if matches!(synced_before, Some((seq, _)) if seq > 0)
                || matches!(synced_before, Some((_, Some(_))))
            {
                mark_sync_tombstone_conn(&self.conn, id.as_str(), Utc::now())?;
            } else {
                self.conn
                    .execute("DELETE FROM sync_state WHERE id = ?1", params![id.as_str()])?;
            }
        }
        Ok(affected > 0)
    }

    pub fn list_void(&self) -> Result<Vec<VoidNote>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, content, original_stack_order, deleted_at, created_at, updated_at
             FROM the_void
             ORDER BY deleted_at DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([], map_void_row)?;
        collect_rows(rows)
    }

    pub fn restore_from_void(&mut self, id: &NoteId) -> Result<Option<Note>, StoreError> {
        let tx = self.conn.transaction()?;
        let void_note = {
            let mut stmt = tx.prepare(
                "SELECT id, content, original_stack_order, deleted_at, created_at, updated_at
                 FROM the_void
                 WHERE id = ?1",
            )?;
            stmt.query_row(params![id.as_str()], map_void_row)
                .optional()?
                .transpose()?
        };

        let Some(void_note) = void_note else {
            tx.commit()?;
            return Ok(None);
        };

        let next_order: i64 = tx.query_row(
            "SELECT COALESCE(MAX(stack_order), 0) + 1 FROM notes WHERE slot_index IS NULL",
            [],
            |row| row.get(0),
        )?;

        let restored_at = Utc::now();
        let created_str = format_ts(void_note.created_at);
        let updated_str = format_ts(restored_at);

        tx.execute(
            "INSERT INTO notes (id, slot_index, content, stack_order, created_at, updated_at)
             VALUES (?1, NULL, ?2, ?3, ?4, ?5)",
            params![
                void_note.id.as_str(),
                &void_note.content,
                next_order,
                &created_str,
                &updated_str
            ],
        )?;

        tx.execute("DELETE FROM the_void WHERE id = ?1", params![id.as_str()])?;
        mark_sync_dirty_conn(&tx, id.as_str(), 1)?;
        tx.commit()?;

        Ok(Some(Note {
            id: void_note.id,
            space: NoteSpace::Ephemeral,
            content: void_note.content,
            stack_order: next_order,
            created_at: void_note.created_at,
            updated_at: restored_at,
        }))
    }

    pub fn destroy_from_void(&self, id: &NoteId) -> Result<bool, StoreError> {
        let affected = self
            .conn
            .execute("DELETE FROM the_void WHERE id = ?1", params![id.as_str()])?;
        if affected > 0 {
            mark_sync_tombstone_conn(&self.conn, id.as_str(), Utc::now())?;
        }
        Ok(affected > 0)
    }

    pub fn empty_void(&self) -> Result<usize, StoreError> {
        let ids: Vec<String> = {
            let mut stmt = self.conn.prepare("SELECT id FROM the_void")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            out
        };
        let affected = self.conn.execute("DELETE FROM the_void", [])?;
        let now = Utc::now();
        for id in ids {
            mark_sync_tombstone_conn(&self.conn, &id, now)?;
        }
        Ok(affected)
    }

    pub fn expire_unmodified_before(&mut self, cutoff: DateTime<Utc>) -> Result<usize, StoreError> {
        // Any RFC3339 timestamp whose UTC instant is < cutoff has wall-clock time < cutoff + 24h,
        // even with maximum timezone offsets (+23:59) or varying subsecond formatting.
        let sql_upper_bound = cutoff
            .checked_add_signed(chrono::Duration::days(1))
            .map(format_ts);
        let expired_ids: Vec<NoteId> = {
            let mut out = Vec::new();
            if let Some(bound) = sql_upper_bound {
                let mut stmt = self.conn.prepare_cached(
                    "SELECT id, updated_at FROM notes WHERE slot_index IS NULL AND updated_at < ?1",
                )?;
                let mut rows = stmt.query(params![bound])?;
                while let Some(row) = rows.next()? {
                    let updated_at = parse_ts(row_str(row, 1)?)?;
                    if updated_at < cutoff {
                        out.push(NoteId(row.get(0)?));
                    }
                }
            } else {
                let mut stmt = self.conn.prepare_cached(
                    "SELECT id, updated_at FROM notes WHERE slot_index IS NULL",
                )?;
                let mut rows = stmt.query([])?;
                while let Some(row) = rows.next()? {
                    let updated_at = parse_ts(row_str(row, 1)?)?;
                    if updated_at < cutoff {
                        out.push(NoteId(row.get(0)?));
                    }
                }
            }
            out
        };

        if expired_ids.is_empty() {
            return Ok(0);
        }

        let tx = self.conn.transaction()?;
        let now = Utc::now();
        let mut count = 0;
        for id in &expired_ids {
            if move_ephemeral_to_void_tx(&tx, id, now)? {
                count += 1;
            }
        }
        tx.commit()?;
        Ok(count)
    }

    pub fn purge_void_before(&self, cutoff: DateTime<Utc>) -> Result<usize, StoreError> {
        let sql_upper_bound = cutoff
            .checked_add_signed(chrono::Duration::days(1))
            .map(format_ts);
        let ids_to_purge: Vec<String> = {
            let mut out = Vec::new();
            if let Some(bound) = sql_upper_bound {
                let mut stmt = self
                    .conn
                    .prepare_cached("SELECT id, deleted_at FROM the_void WHERE deleted_at < ?1")?;
                let mut rows = stmt.query(params![bound])?;
                while let Some(row) = rows.next()? {
                    let deleted_at = parse_ts(row_str(row, 1)?)?;
                    if deleted_at < cutoff {
                        out.push(row.get(0)?);
                    }
                }
            } else {
                let mut stmt = self
                    .conn
                    .prepare_cached("SELECT id, deleted_at FROM the_void")?;
                let mut rows = stmt.query([])?;
                while let Some(row) = rows.next()? {
                    let deleted_at = parse_ts(row_str(row, 1)?)?;
                    if deleted_at < cutoff {
                        out.push(row.get(0)?);
                    }
                }
            }
            out
        };

        if ids_to_purge.is_empty() {
            return Ok(0);
        }

        self.conn.execute_batch("SAVEPOINT purge_void_before")?;
        let res = (|| -> Result<usize, StoreError> {
            let mut purged = 0;
            let now = Utc::now();
            for id in &ids_to_purge {
                let n = self
                    .conn
                    .execute("DELETE FROM the_void WHERE id = ?1", params![id])?;
                if n > 0 {
                    mark_sync_tombstone_conn(&self.conn, id, now)?;
                    purged += n;
                }
            }
            Ok(purged)
        })();
        match res {
            Ok(purged) => {
                self.conn
                    .execute_batch("RELEASE SAVEPOINT purge_void_before")?;
                Ok(purged)
            }
            Err(err) => {
                let _ = self.conn.execute_batch(
                    "ROLLBACK TO SAVEPOINT purge_void_before; RELEASE SAVEPOINT purge_void_before;",
                );
                Err(err)
            }
        }
    }

    pub fn load_settings(&self) -> Result<Settings, StoreError> {
        let json: Option<String> = self
            .conn
            .query_row("SELECT json FROM settings WHERE id = 1", [], |row| row.get(0))
            .optional()?;

        match json {
            Some(raw) => {
                let mut settings: Settings = serde_json::from_str(&raw)?;
                settings.normalize();
                Ok(settings)
            }
            None => Ok(Settings::default()),
        }
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<(), StoreError> {
        let mut normalized = settings.clone();
        normalized.normalize();
        let raw = serde_json::to_string(&normalized)?;
        let now_str = format_ts(Utc::now());
        self.conn.execute(
            "INSERT OR REPLACE INTO settings (id, json, updated_at) VALUES (1, ?1, ?2)",
            params![raw, &now_str],
        )?;
        Ok(())
    }

    pub fn load_currency_rates(
        &self,
    ) -> Result<(BTreeMap<String, f64>, Option<DateTime<Utc>>), StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT code, usd_rate, updated_at FROM currency_rates ORDER BY code ASC")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, f64>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;

        let mut rates = BTreeMap::new();
        let mut latest: Option<DateTime<Utc>> = None;

        for row in rows {
            let (code, usd_rate, updated_str) = row?;
            let updated_at = parse_ts(&updated_str)?;
            latest = Some(match latest {
                Some(prev) if prev >= updated_at => prev,
                _ => updated_at,
            });
            rates.insert(code, usd_rate);
        }

        Ok((rates, latest))
    }

    pub fn save_currency_rates(
        &mut self,
        rates: &BTreeMap<String, f64>,
        updated_at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        let ts = format_ts(updated_at);
        tx.execute("DELETE FROM currency_rates", [])?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO currency_rates (code, usd_rate, updated_at) VALUES (?1, ?2, ?3)",
            )?;
            for (code, rate) in rates {
                stmt.execute(params![code.to_ascii_uppercase(), rate, &ts])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn search_notes(&self, query: &str, slotted: bool) -> Result<Vec<Note>, StoreError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return if slotted {
                self.list_slotted()
            } else {
                self.list_ephemeral()
            };
        }

        let tokens = extract_fts_tokens(trimmed);
        if tokens.is_empty() {
            return self.search_notes_like_fallback(trimmed, slotted);
        }

        let mut fts_query = String::with_capacity(trimmed.len() + tokens.len() * 8);
        for (i, tok) in tokens.iter().enumerate() {
            if i > 0 {
                fts_query.push_str(" AND ");
            }
            fts_query.push('"');
            fts_query.push_str(tok);
            fts_query.push_str("\"*");
        }

        let sql = if slotted {
            "SELECT n.id, n.slot_index, n.content, n.stack_order, n.created_at, n.updated_at,
                    bm25(notes_fts, 10.0, 1.0)
             FROM notes_fts
             CROSS JOIN notes n ON n.rowid = notes_fts.rowid
             WHERE notes_fts MATCH ?1 AND n.slot_index IS NOT NULL"
        } else {
            "SELECT n.id, n.content, n.stack_order, n.created_at, n.updated_at,
                    bm25(notes_fts, 10.0, 1.0)
             FROM notes_fts
             CROSS JOIN notes n ON n.rowid = notes_fts.rowid
             WHERE notes_fts MATCH ?1 AND n.slot_index IS NULL"
        };

        let mut stmt = self.conn.prepare_cached(sql)?;
        let mut rows = stmt.query(params![fts_query])?;
        let mut scored: Vec<(f64, Note)> = Vec::new();
        if slotted {
            while let Some(row) = rows.next()? {
                let note = map_note_row(row)??;
                let score: f64 = row.get(6)?;
                scored.push((score, note));
            }
        } else {
            while let Some(row) = rows.next()? {
                let id = NoteId(row.get(0)?);
                let content: String = row.get(1)?;
                let stack_order: i64 = row.get(2)?;
                let created_str = row_str(row, 3)?;
                let updated_str = row_str(row, 4)?;
                let created_at = parse_ts(created_str)?;
                let updated_at = if updated_str == created_str {
                    created_at
                } else {
                    parse_ts(updated_str)?
                };
                let score: f64 = row.get(5)?;
                scored.push((
                    score,
                    Note {
                        id,
                        space: NoteSpace::Ephemeral,
                        content,
                        stack_order,
                        created_at,
                        updated_at,
                    },
                ));
            }
        }

        // For whitespace-delimited words containing punctuation (e.g. "alpha-420" or "$100"),
        // verify the exact token appears so "alpha-1 ... 420" does not false-match "alpha-420".
        let punctuated_words: Vec<&str> = trimmed
            .split_whitespace()
            .filter(|w| w.chars().any(|c| !c.is_alphanumeric()))
            .collect();
        if !punctuated_words.is_empty() {
            scored.retain(|(_, note)| {
                punctuated_words
                    .iter()
                    .all(|w| contains_ignore_case(&note.content, w))
            });
        }

        if scored.is_empty() {
            return self.search_notes_like_fallback(trimmed, slotted);
        }

        if slotted {
            scored.sort_unstable_by(|(sa, a), (sb, b)| {
                sa.total_cmp(sb).then_with(|| a.stack_order.cmp(&b.stack_order))
            });
        } else {
            scored.sort_unstable_by(|(sa, a), (sb, b)| {
                sa.total_cmp(sb)
                    .then_with(|| b.stack_order.cmp(&a.stack_order))
                    .then_with(|| b.created_at.cmp(&a.created_at))
            });
        }

        Ok(scored.into_iter().map(|(_, note)| note).collect())
    }

    fn search_notes_like_fallback(
        &self,
        trimmed: &str,
        slotted: bool,
    ) -> Result<Vec<Note>, StoreError> {
        let terms: Vec<&str> = trimmed.split_whitespace().collect();
        if terms.is_empty() {
            return Ok(Vec::new());
        }

        let all_ascii = terms.iter().all(|t| t.is_ascii());
        let mut notes = if all_ascii {
            let patterns: Vec<String> = terms
                .iter()
                .map(|t| format!("%{}%", escape_like_pattern(t)))
                .collect();
            let mut sql = String::from(
                "SELECT id, slot_index, content, stack_order, created_at, updated_at
                 FROM notes
                 WHERE ",
            );
            sql.push_str(if slotted {
                "slot_index IS NOT NULL"
            } else {
                "slot_index IS NULL"
            });
            for idx in 1..=patterns.len() {
                sql.push_str(&format!(" AND content LIKE ?{idx} ESCAPE '\\'"));
            }
            let mut stmt = self.conn.prepare_cached(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(patterns.iter()), map_note_row)?;
            collect_rows(rows)?
        } else {
            // Non-ASCII queries need Unicode-aware case folding, which SQLite's built-in
            // ASCII-only LIKE/LOWER does not cover.
            let all = if slotted {
                self.list_slotted()?
            } else {
                self.list_ephemeral()?
            };
            all.into_iter()
                .filter(|n| terms.iter().all(|t| contains_ignore_case(&n.content, t)))
                .collect()
        };

        // Rank with title-first preference: all terms in title > partial title hits > body only.
        let total_terms = terms.len();
        notes.sort_unstable_by(|a, b| {
            let a_title = a.first_line();
            let b_title = b.first_line();
            let a_hits = terms
                .iter()
                .filter(|t| contains_ignore_case(a_title, t))
                .count();
            let b_hits = terms
                .iter()
                .filter(|t| contains_ignore_case(b_title, t))
                .count();
            let a_all = a_hits == total_terms;
            let b_all = b_hits == total_terms;
            b_all
                .cmp(&a_all)
                .then_with(|| b_hits.cmp(&a_hits))
                .then_with(|| {
                    if slotted {
                        a.stack_order.cmp(&b.stack_order)
                    } else {
                        b.stack_order
                            .cmp(&a.stack_order)
                            .then_with(|| b.created_at.cmp(&a.created_at))
                    }
                })
        });

        Ok(notes)
    }

    pub fn get_meta(&self, key: &str) -> Result<Option<String>, StoreError> {
        let val = self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", params![key], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(val)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params![key, value],
        )?;
        Ok(())
    }

    /// Returns this machine's persistent sync device ID, generating one on first use.
    pub fn device_id(&self) -> Result<String, StoreError> {
        if let Some(existing) = self.get_meta("sync_device_id")? {
            if !existing.trim().is_empty() {
                return Ok(existing);
            }
        }
        let generated = uuid::Uuid::new_v4().to_string();
        self.set_meta("sync_device_id", &generated)?;
        Ok(generated)
    }

    /// Ensures sync metadata is scoped to `server_url`. If the URL changed since the last
    /// sync, resets the cursor and marks local non-default notes dirty so the new server
    /// receives a clean full sync.
    pub fn ensure_sync_server(&mut self, server_url: &str) -> Result<bool, StoreError> {
        let normalized = server_url.trim().trim_end_matches('/');
        let previous = self.get_meta("sync_server_url")?;
        if previous.as_deref() == Some(normalized) {
            return Ok(false);
        }
        self.reset_sync_state()?;
        self.set_meta("sync_server_url", normalized)?;
        Ok(true)
    }

    pub fn sync_cursor(&self, server_url: &str) -> Result<i64, StoreError> {
        let normalized = server_url.trim().trim_end_matches('/');
        if self.get_meta("sync_server_url")?.as_deref() != Some(normalized) {
            return Ok(0);
        }
        let raw = self.get_meta("sync_cursor")?;
        Ok(raw.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0))
    }

    pub fn last_sync_at(&self) -> Result<Option<DateTime<Utc>>, StoreError> {
        match self.get_meta("sync_last_at")? {
            Some(raw) => Ok(parse_ts(&raw).ok()),
            None => Ok(None),
        }
    }

    pub fn reset_sync_state(&mut self) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM sync_state", [])?;
        tx.execute("DELETE FROM sync_uploaded_images", [])?;
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('sync_cursor', '0')",
            [],
        )?;

        // Mark all non-default notes as dirty and default/empty untouched notes as clean.
        let note_rows: Vec<(String, Option<i64>, String)> = {
            let mut stmt = tx.prepare("SELECT id, slot_index, content FROM notes")?;
            let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            let mut out = Vec::new();
            for row in mapped {
                out.push(row?);
            }
            out
        };
        for (id, slot_opt, content) in note_rows {
            let dirty = match slot_opt.and_then(|raw| u8::try_from(raw).ok().and_then(SlotIndex::new)) {
                Some(slot) => i64::from(content != slot.default_title()),
                None => i64::from(!content.trim().is_empty()),
            };
            tx.execute(
                "INSERT INTO sync_state (id, dirty, base_hash, server_seq, tombstone_at)
                 VALUES (?1, ?2, NULL, 0, NULL)",
                params![id, dirty],
            )?;
        }

        let void_ids: Vec<String> = {
            let mut stmt = tx.prepare("SELECT id FROM the_void")?;
            let mapped = stmt.query_map([], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for row in mapped {
                out.push(row?);
            }
            out
        };
        for id in void_ids {
            tx.execute(
                "INSERT OR REPLACE INTO sync_state (id, dirty, base_hash, server_seq, tombstone_at)
                 VALUES (?1, 1, NULL, 0, NULL)",
                params![id],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    pub fn pending_sync_count(&self) -> Result<usize, StoreError> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM (
                SELECT n.id
                FROM notes n
                LEFT JOIN sync_state s ON s.id = n.id
                WHERE (s.dirty IS NOT NULL AND s.dirty != 0)
                   OR (s.dirty IS NULL AND (
                       (n.slot_index IS NULL AND trim(n.content, ' ' || char(9) || char(10) || char(13)) != '')
                       OR (n.slot_index IS NOT NULL AND n.content != CASE n.slot_index
                           WHEN 0 THEN 'Zeus'
                           WHEN 1 THEN 'Athena'
                           WHEN 2 THEN 'Apollo'
                           WHEN 3 THEN 'Artemis'
                           WHEN 4 THEN 'Hermes'
                           WHEN 5 THEN 'Poseidon'
                           WHEN 6 THEN 'Hera'
                           WHEN 7 THEN 'Demeter'
                           WHEN 8 THEN 'Hades'
                           ELSE ''
                       END)
                   ))
                UNION
                SELECT v.id
                FROM the_void v
                LEFT JOIN sync_state s ON s.id = v.id
                WHERE s.dirty IS NULL OR s.dirty != 0
                UNION
                SELECT s.id
                FROM sync_state s
                WHERE s.dirty = 1 AND s.tombstone_at IS NOT NULL
            )",
            [],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as usize)
    }

    pub fn is_image_uploaded(&self, server_url: &str, filename: &str) -> Result<bool, StoreError> {
        let normalized = server_url.trim().trim_end_matches('/');
        let exists: bool = self
            .conn
            .query_row(
                "SELECT 1 FROM sync_uploaded_images WHERE server_url = ?1 AND filename = ?2",
                params![normalized, filename],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        Ok(exists)
    }

    pub fn mark_image_uploaded(&self, server_url: &str, filename: &str) -> Result<(), StoreError> {
        let normalized = server_url.trim().trim_end_matches('/');
        let now = format_ts(Utc::now());
        self.conn.execute(
            "INSERT OR REPLACE INTO sync_uploaded_images (filename, server_url, uploaded_at)
             VALUES (?1, ?2, ?3)",
            params![filename, normalized, &now],
        )?;
        Ok(())
    }

    /// Collect all locally modified active notes, void notes, and tombstones that need to be pushed.
    pub fn collect_dirty_sync_records(&self) -> Result<Vec<SyncLocalRecord>, StoreError> {
        let mut records = Vec::new();
        let mut seen = HashSet::new();

        // 1. Active notes that are marked dirty or untracked & non-default
        {
            let mut stmt = self.conn.prepare(
                "SELECT n.id, n.slot_index, n.content, n.stack_order, n.created_at, n.updated_at,
                        s.dirty, s.base_hash, COALESCE(s.server_seq, 0)
                 FROM notes n
                 LEFT JOIN sync_state s ON s.id = n.id",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, Option<i64>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, i64>(8)?,
                ))
            })?;
            for row in rows {
                let (id, slot_opt, content, stack_order, created_s, updated_s, dirty_opt, base_hash, base_seq) =
                    row?;
                let space = match slot_opt {
                    None => NoteSpace::Ephemeral,
                    Some(raw) => match u8::try_from(raw).ok().and_then(SlotIndex::new) {
                        Some(slot) => NoteSpace::Slotted(slot),
                        None => return Err(StoreError::InvalidSlot(raw)),
                    },
                };
                let is_dirty = match dirty_opt {
                    Some(v) => v != 0,
                    None => match space {
                        NoteSpace::Ephemeral => !content.trim().is_empty(),
                        NoteSpace::Slotted(slot) => content != slot.default_title(),
                    },
                };
                if !is_dirty {
                    continue;
                }
                seen.insert(id.clone());
                let content_hash = sha256_hex(content.as_bytes());
                records.push(SyncLocalRecord {
                    id: NoteId(id),
                    space,
                    status: SyncRecordStatus::Active,
                    content,
                    content_hash,
                    stack_order,
                    created_at: parse_ts(&created_s)?,
                    updated_at: parse_ts(&updated_s)?,
                    deleted_at: None,
                    base_server_seq: base_seq,
                    base_hash,
                });
            }
        }

        // 2. Void notes that are dirty or untracked
        {
            let mut stmt = self.conn.prepare(
                "SELECT v.id, v.content, v.original_stack_order, v.deleted_at, v.created_at, v.updated_at,
                        s.dirty, s.base_hash, COALESCE(s.server_seq, 0)
                 FROM the_void v
                 LEFT JOIN sync_state s ON s.id = v.id",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, Option<i64>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, i64>(8)?,
                ))
            })?;
            for row in rows {
                let (id, content, stack_order, deleted_s, created_s, updated_s, dirty_opt, base_hash, base_seq) =
                    row?;
                let is_dirty = dirty_opt != Some(0);
                if !is_dirty || !seen.insert(id.clone()) {
                    continue;
                }
                let content_hash = sha256_hex(content.as_bytes());
                records.push(SyncLocalRecord {
                    id: NoteId(id),
                    space: NoteSpace::Ephemeral,
                    status: SyncRecordStatus::Void,
                    content,
                    content_hash,
                    stack_order,
                    created_at: parse_ts(&created_s)?,
                    updated_at: parse_ts(&updated_s)?,
                    deleted_at: Some(parse_ts(&deleted_s)?),
                    base_server_seq: base_seq,
                    base_hash,
                });
            }
        }

        // 3. Purged tombstones (in sync_state with dirty = 1 and tombstone_at IS NOT NULL)
        {
            let mut stmt = self.conn.prepare(
                "SELECT id, base_hash, server_seq, tombstone_at
                 FROM sync_state
                 WHERE dirty = 1 AND tombstone_at IS NOT NULL",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })?;
            for row in rows {
                let (id, base_hash, base_seq, tomb_s) = row?;
                if !seen.insert(id.clone()) {
                    continue;
                }
                let tomb_ts = parse_ts(&tomb_s)?;
                records.push(SyncLocalRecord {
                    id: NoteId(id),
                    space: NoteSpace::Ephemeral,
                    status: SyncRecordStatus::Purged,
                    content: String::new(),
                    content_hash: sha256_hex(b""),
                    stack_order: 0,
                    created_at: tomb_ts,
                    updated_at: tomb_ts,
                    deleted_at: Some(tomb_ts),
                    base_server_seq: base_seq,
                    base_hash,
                });
            }
        }

        Ok(records)
    }

    /// Atomically apply the results of a sync round-trip (accepted pushes + pulled remote records).
    pub fn apply_sync_outcome(
        &mut self,
        server_url: &str,
        pushed: &HashMap<String, (SyncRecordStatus, String)>,
        accepted: &[(String, i64)],
        remote_records: &[SyncRemoteRecord],
        new_cursor: i64,
    ) -> Result<SyncApplyStats, StoreError> {
        let normalized_url = server_url.trim().trim_end_matches('/');
        let tx = self.conn.transaction()?;
        let mut stats = SyncApplyStats::default();

        // 1. Mark accepted pushed records as synced unless edited again while in flight.
        for (id, new_seq) in accepted {
            stats.pushed += 1;
            let (pushed_status, pushed_hash) = match pushed.get(id) {
                Some(v) => v,
                None => continue,
            };
            let (cur_status, cur_hash) = current_record_status_and_hash_tx(&tx, id)?;
            let unchanged_during_flight =
                cur_status == *pushed_status && cur_hash.as_deref() == Some(pushed_hash.as_str());
            let next_dirty = i64::from(!unchanged_during_flight);
            let tomb_opt: Option<String> = if cur_status == SyncRecordStatus::Purged {
                Some(format_ts(Utc::now()))
            } else {
                None
            };
            tx.execute(
                "INSERT INTO sync_state (id, dirty, base_hash, server_seq, tombstone_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(id) DO UPDATE SET
                    dirty = excluded.dirty,
                    base_hash = excluded.base_hash,
                    server_seq = MAX(sync_state.server_seq, excluded.server_seq),
                    tombstone_at = COALESCE(sync_state.tombstone_at, excluded.tombstone_at)",
                params![id, next_dirty, pushed_hash, new_seq, tomb_opt],
            )?;
        }

        // 2. Apply pulled remote records (including conflict server_records) with zero-data-loss merge.
        for remote in remote_records {
            let applied = apply_single_remote_record_tx(&tx, remote)?;
            if applied.changed {
                stats.pulled += 1;
                stats.remote_changed_ids.push(remote.id.clone());
            }
            if applied.conflict_created {
                stats.conflicts += 1;
            }
        }

        // 3. Ensure at least one ephemeral note always exists locally.
        let eph_count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM notes WHERE slot_index IS NULL",
            [],
            |r| r.get(0),
        )?;
        if eph_count == 0 {
            let now_str = format_ts(Utc::now());
            let fresh_id = NoteId::new();
            tx.execute(
                "INSERT INTO notes (id, slot_index, content, stack_order, created_at, updated_at)
                 VALUES (?1, NULL, '', 1, ?2, ?3)",
                params![fresh_id.as_str(), &now_str, &now_str],
            )?;
            tx.execute(
                "INSERT OR REPLACE INTO sync_state (id, dirty, base_hash, server_seq, tombstone_at)
                 VALUES (?1, 0, NULL, 0, NULL)",
                params![fresh_id.as_str()],
            )?;
        }

        // 4. Advance cursor and last_sync_at.
        let prev_cursor: i64 = tx
            .query_row(
                "SELECT value FROM meta WHERE key = 'sync_cursor'",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        let final_cursor = prev_cursor.max(new_cursor);
        let now_str = format_ts(Utc::now());
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('sync_server_url', ?1)",
            params![normalized_url],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('sync_cursor', ?1)",
            params![final_cursor.to_string()],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('sync_last_at', ?1)",
            params![&now_str],
        )?;

        tx.commit()?;
        Ok(stats)
    }
}

fn mark_sync_dirty_conn(conn: &Connection, id: &str, dirty: i64) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO sync_state (id, dirty, base_hash, server_seq, tombstone_at)
         VALUES (?1, ?2, NULL, 0, NULL)
         ON CONFLICT(id) DO UPDATE SET
            dirty = CASE WHEN excluded.dirty != 0 THEN 1 ELSE sync_state.dirty END,
            tombstone_at = NULL",
        params![id, dirty],
    )?;
    Ok(())
}

fn mark_sync_tombstone_conn(
    conn: &Connection,
    id: &str,
    deleted_at: DateTime<Utc>,
) -> Result<(), StoreError> {
    let ts = format_ts(deleted_at);
    conn.execute(
        "INSERT INTO sync_state (id, dirty, base_hash, server_seq, tombstone_at)
         VALUES (?1, 1, NULL, 0, ?2)
         ON CONFLICT(id) DO UPDATE SET
            dirty = 1,
            tombstone_at = excluded.tombstone_at",
        params![id, &ts],
    )?;
    Ok(())
}

fn current_record_status_and_hash_tx(
    tx: &Transaction<'_>,
    id: &str,
) -> Result<(SyncRecordStatus, Option<String>), StoreError> {
    if let Some(content) = tx
        .query_row(
            "SELECT content FROM notes WHERE id = ?1",
            params![id],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    {
        return Ok((SyncRecordStatus::Active, Some(sha256_hex(content.as_bytes()))));
    }
    if let Some(content) = tx
        .query_row(
            "SELECT content FROM the_void WHERE id = ?1",
            params![id],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    {
        return Ok((SyncRecordStatus::Void, Some(sha256_hex(content.as_bytes()))));
    }
    Ok((SyncRecordStatus::Purged, Some(sha256_hex(b""))))
}

struct RemoteApplyResult {
    changed: bool,
    conflict_created: bool,
}

fn insert_conflict_copy_tx(
    tx: &Transaction<'_>,
    label: &str,
    content: &str,
    created_at: DateTime<Utc>,
) -> Result<(), StoreError> {
    if content.trim().is_empty() {
        return Ok(());
    }
    let now = Utc::now();
    let stamp = now.format("%Y-%m-%d %H:%M UTC");
    let copy_content = format!("// Conflict copy ({label}, {stamp})\n{content}");
    let next_order: i64 = tx.query_row(
        "SELECT COALESCE(MAX(stack_order), 0) + 1 FROM notes WHERE slot_index IS NULL",
        [],
        |r| r.get(0),
    )?;
    let copy_id = NoteId::new();
    let created_str = format_ts(created_at);
    let updated_str = format_ts(now);
    tx.execute(
        "INSERT INTO notes (id, slot_index, content, stack_order, created_at, updated_at)
         VALUES (?1, NULL, ?2, ?3, ?4, ?5)",
        params![
            copy_id.as_str(),
            &copy_content,
            next_order,
            &created_str,
            &updated_str
        ],
    )?;
    mark_sync_dirty_conn(tx, copy_id.as_str(), 1)?;
    Ok(())
}

fn apply_single_remote_record_tx(
    tx: &Transaction<'_>,
    remote: &SyncRemoteRecord,
) -> Result<RemoteApplyResult, StoreError> {
    // Resolve canonical ID & slot for slotted notes
    let resolved_slot = remote
        .space
        .slot()
        .or_else(|| remote.id.slot_from_canonical());
    let target_id = match resolved_slot {
        Some(slot) => NoteId::for_slot(slot),
        None => remote.id.clone(),
    };

    // Never allow a remote record to move/purge a slotted note out of `notes`.
    let effective_status = if resolved_slot.is_some() {
        SyncRecordStatus::Active
    } else {
        remote.status
    };

    let sync_row: Option<(i64, Option<String>, i64, Option<String>)> = tx
        .query_row(
            "SELECT dirty, base_hash, server_seq, tombstone_at FROM sync_state WHERE id = ?1",
            params![target_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let (local_dirty, base_hash, local_seq, local_tomb) = match sync_row {
        Some((d, bh, seq, tb)) => (d != 0, bh, seq, tb),
        None => (false, None, 0, None),
    };

    // Inspect local active / void state
    let local_note: Option<(Option<i64>, String, i64, String, String)> = tx
        .query_row(
            "SELECT slot_index, content, stack_order, created_at, updated_at FROM notes WHERE id = ?1",
            params![target_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let local_void: Option<(String, i64, String, String, String)> = if local_note.is_none() {
        tx.query_row(
            "SELECT content, original_stack_order, deleted_at, created_at, updated_at FROM the_void WHERE id = ?1",
            params![target_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?
    } else {
        None
    };

    let (local_status, local_content, local_updated_at, local_created_at) =
        if let Some((_, ref c, _, ref ca, ref ua)) = local_note {
            (
                SyncRecordStatus::Active,
                c.as_str(),
                parse_ts(ua)?,
                parse_ts(ca)?,
            )
        } else if let Some((ref c, _, ref da, ref ca, _)) = local_void {
            (
                SyncRecordStatus::Void,
                c.as_str(),
                parse_ts(da)?,
                parse_ts(ca)?,
            )
        } else if let Some(ref tb) = local_tomb {
            let ts = parse_ts(tb)?;
            (SyncRecordStatus::Purged, "", ts, ts)
        } else {
            (SyncRecordStatus::Purged, "", remote.created_at, remote.created_at)
        };

    let local_hash = sha256_hex(local_content.as_bytes());
    let local_is_untouched_default_slot = resolved_slot
        .is_some_and(|slot| local_status == SyncRecordStatus::Active && local_content == slot.default_title());

    // Already converged?
    if local_status == effective_status && local_hash == remote.content_hash {
        tx.execute(
            "INSERT INTO sync_state (id, dirty, base_hash, server_seq, tombstone_at)
             VALUES (?1, 0, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
                dirty = 0,
                base_hash = excluded.base_hash,
                server_seq = MAX(sync_state.server_seq, excluded.server_seq),
                tombstone_at = excluded.tombstone_at",
            params![
                target_id.as_str(),
                &remote.content_hash,
                remote.server_seq,
                if effective_status == SyncRecordStatus::Purged {
                    Some(format_ts(remote.deleted_at.unwrap_or(remote.updated_at)))
                } else {
                    None
                }
            ],
        )?;
        return Ok(RemoteApplyResult {
            changed: false,
            conflict_created: false,
        });
    }

    // Check for true local/remote divergence
    let mut conflict_created = false;
    let remote_ts = match effective_status {
        SyncRecordStatus::Active => remote.updated_at,
        SyncRecordStatus::Void | SyncRecordStatus::Purged => {
            remote.deleted_at.unwrap_or(remote.updated_at)
        }
    };

    let remote_content_changed = base_hash.as_deref() != Some(remote.content_hash.as_str());
    let remote_lifecycle_changed =
        local_status != effective_status && remote.server_seq > local_seq;
    let remote_changed_from_base = remote_content_changed || remote_lifecycle_changed;
    if local_dirty && !remote_changed_from_base {
        // Local dirty edits are already based on this exact remote version; keep local edits intact.
        tx.execute(
            "INSERT INTO sync_state (id, dirty, base_hash, server_seq, tombstone_at)
             VALUES (?1, 1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
                dirty = 1,
                base_hash = excluded.base_hash,
                server_seq = MAX(sync_state.server_seq, excluded.server_seq)",
            params![
                target_id.as_str(),
                &remote.content_hash,
                remote.server_seq,
                local_tomb
            ],
        )?;
        return Ok(RemoteApplyResult {
            changed: false,
            conflict_created: false,
        });
    }

    let has_local_conflict =
        local_dirty && !local_is_untouched_default_slot && remote_changed_from_base;

    if has_local_conflict {
        if local_status == SyncRecordStatus::Active && effective_status == SyncRecordStatus::Active {
            let remote_is_default_slot =
                resolved_slot.is_some_and(|slot| remote.content == slot.default_title());
            if remote_is_default_slot {
                // Local real edits win cleanly over a remote untouched default slot title.
                tx.execute(
                    "INSERT INTO sync_state (id, dirty, base_hash, server_seq, tombstone_at)
                     VALUES (?1, 1, ?2, ?3, NULL)
                     ON CONFLICT(id) DO UPDATE SET
                        dirty = 1,
                        base_hash = excluded.base_hash,
                        server_seq = MAX(sync_state.server_seq, excluded.server_seq),
                        tombstone_at = NULL",
                    params![target_id.as_str(), &remote.content_hash, remote.server_seq],
                )?;
                return Ok(RemoteApplyResult {
                    changed: false,
                    conflict_created: false,
                });
            }

            if local_updated_at >= remote_ts {
                // Local wins; preserve remote content as a conflict copy and bump server_seq so next push succeeds.
                insert_conflict_copy_tx(tx, "remote", &remote.content, remote.created_at)?;
                tx.execute(
                    "INSERT INTO sync_state (id, dirty, base_hash, server_seq, tombstone_at)
                     VALUES (?1, 1, ?2, ?3, NULL)
                     ON CONFLICT(id) DO UPDATE SET
                        dirty = 1,
                        base_hash = excluded.base_hash,
                        server_seq = MAX(sync_state.server_seq, excluded.server_seq),
                        tombstone_at = NULL",
                    params![target_id.as_str(), &remote.content_hash, remote.server_seq],
                )?;
                return Ok(RemoteApplyResult {
                    changed: true,
                    conflict_created: true,
                });
            } else {
                // Remote wins; preserve local content as a conflict copy before applying remote.
                insert_conflict_copy_tx(tx, "local", local_content, local_created_at)?;
                conflict_created = true;
            }
        } else if local_updated_at >= remote_ts {
            // Local lifecycle state (Active vs Void/Purged) is newer; keep local & rebase server_seq.
            let preserve_remote_active = matches!(
                local_status,
                SyncRecordStatus::Void | SyncRecordStatus::Purged
            ) && effective_status == SyncRecordStatus::Active;
            if preserve_remote_active {
                insert_conflict_copy_tx(tx, "remote", &remote.content, remote.created_at)?;
            }
            tx.execute(
                "INSERT INTO sync_state (id, dirty, base_hash, server_seq, tombstone_at)
                 VALUES (?1, 1, ?2, ?3, ?4)
                 ON CONFLICT(id) DO UPDATE SET
                    dirty = 1,
                    base_hash = excluded.base_hash,
                    server_seq = MAX(sync_state.server_seq, excluded.server_seq)",
                params![
                    target_id.as_str(),
                    &remote.content_hash,
                    remote.server_seq,
                    local_tomb
                ],
            )?;
            return Ok(RemoteApplyResult {
                changed: preserve_remote_active,
                conflict_created: preserve_remote_active,
            });
        } else if local_status == SyncRecordStatus::Active
            && matches!(
                effective_status,
                SyncRecordStatus::Void | SyncRecordStatus::Purged
            )
        {
            // Remote Void/Purged is newer; preserve local offline edits as a conflict copy before applying.
            insert_conflict_copy_tx(tx, "local", local_content, local_created_at)?;
            conflict_created = true;
        }
    }

    // Apply remote state cleanly into local SQLite.
    let created_str = format_ts(remote.created_at);
    let updated_str = format_ts(remote.updated_at);
    match effective_status {
        SyncRecordStatus::Active => {
            tx.execute(
                "DELETE FROM the_void WHERE id = ?1",
                params![target_id.as_str()],
            )?;
            if let Some(slot) = resolved_slot {
                tx.execute(
                    "INSERT INTO notes (id, slot_index, content, stack_order, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(slot_index) DO UPDATE SET
                        id = excluded.id,
                        content = excluded.content,
                        created_at = excluded.created_at,
                        updated_at = excluded.updated_at",
                    params![
                        target_id.as_str(),
                        slot.get() as i64,
                        &remote.content,
                        slot.get() as i64,
                        &created_str,
                        &updated_str
                    ],
                )?;
            } else {
                let stack_order = if local_note.is_some() {
                    remote.stack_order
                } else {
                    let max_local: i64 = tx.query_row(
                        "SELECT COALESCE(MAX(stack_order), 0) FROM notes WHERE slot_index IS NULL",
                        [],
                        |r| r.get(0),
                    )?;
                    remote.stack_order.max(max_local + 1)
                };
                tx.execute(
                    "INSERT INTO notes (id, slot_index, content, stack_order, created_at, updated_at)
                     VALUES (?1, NULL, ?2, ?3, ?4, ?5)
                     ON CONFLICT(id) DO UPDATE SET
                        content = excluded.content,
                        stack_order = excluded.stack_order,
                        created_at = excluded.created_at,
                        updated_at = excluded.updated_at",
                    params![
                        target_id.as_str(),
                        &remote.content,
                        stack_order,
                        &created_str,
                        &updated_str
                    ],
                )?;
            }
            tx.execute(
                "INSERT INTO sync_state (id, dirty, base_hash, server_seq, tombstone_at)
                 VALUES (?1, 0, ?2, ?3, NULL)
                 ON CONFLICT(id) DO UPDATE SET
                    dirty = 0,
                    base_hash = excluded.base_hash,
                    server_seq = MAX(sync_state.server_seq, excluded.server_seq),
                    tombstone_at = NULL",
                params![target_id.as_str(), &remote.content_hash, remote.server_seq],
            )?;
        }
        SyncRecordStatus::Void => {
            tx.execute(
                "DELETE FROM notes WHERE id = ?1 AND slot_index IS NULL",
                params![target_id.as_str()],
            )?;
            let deleted_str = format_ts(remote.deleted_at.unwrap_or(remote.updated_at));
            tx.execute(
                "INSERT OR REPLACE INTO the_void
                    (id, content, original_stack_order, deleted_at, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    target_id.as_str(),
                    &remote.content,
                    remote.stack_order,
                    &deleted_str,
                    &created_str,
                    &updated_str
                ],
            )?;
            tx.execute(
                "INSERT INTO sync_state (id, dirty, base_hash, server_seq, tombstone_at)
                 VALUES (?1, 0, ?2, ?3, NULL)
                 ON CONFLICT(id) DO UPDATE SET
                    dirty = 0,
                    base_hash = excluded.base_hash,
                    server_seq = MAX(sync_state.server_seq, excluded.server_seq),
                    tombstone_at = NULL",
                params![target_id.as_str(), &remote.content_hash, remote.server_seq],
            )?;
        }
        SyncRecordStatus::Purged => {
            tx.execute(
                "DELETE FROM notes WHERE id = ?1 AND slot_index IS NULL",
                params![target_id.as_str()],
            )?;
            tx.execute(
                "DELETE FROM the_void WHERE id = ?1",
                params![target_id.as_str()],
            )?;
            let tomb_str = format_ts(remote.deleted_at.unwrap_or(remote.updated_at));
            tx.execute(
                "INSERT INTO sync_state (id, dirty, base_hash, server_seq, tombstone_at)
                 VALUES (?1, 0, ?2, ?3, ?4)
                 ON CONFLICT(id) DO UPDATE SET
                    dirty = 0,
                    base_hash = excluded.base_hash,
                    server_seq = MAX(sync_state.server_seq, excluded.server_seq),
                    tombstone_at = excluded.tombstone_at",
                params![
                    target_id.as_str(),
                    &remote.content_hash,
                    remote.server_seq,
                    &tomb_str
                ],
            )?;
        }
    }

    Ok(RemoteApplyResult {
        changed: true,
        conflict_created,
    })
}

fn move_ephemeral_to_void_tx(
    tx: &Transaction<'_>,
    id: &NoteId,
    deleted_at: DateTime<Utc>,
) -> Result<bool, StoreError> {
    let row: Option<(String, i64, String, String)> = tx
        .query_row(
            "SELECT content, stack_order, created_at, updated_at
             FROM notes
             WHERE id = ?1 AND slot_index IS NULL",
            params![id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;

    let Some((content, stack_order, created_at, updated_at)) = row else {
        return Ok(false);
    };

    let deleted_str = format_ts(deleted_at);
    tx.execute(
        "INSERT OR REPLACE INTO the_void
            (id, content, original_stack_order, deleted_at, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            id.as_str(),
            content,
            stack_order,
            deleted_str,
            created_at,
            updated_at
        ],
    )?;
    tx.execute(
        "DELETE FROM notes WHERE id = ?1 AND slot_index IS NULL",
        params![id.as_str()],
    )?;
    mark_sync_dirty_conn(tx, id.as_str(), 1)?;
    Ok(true)
}

fn row_str<'a>(row: &'a Row<'_>, idx: usize) -> rusqlite::Result<&'a str> {
    row.get_ref(idx)?.as_str().map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(
            idx,
            rusqlite::types::Type::Text,
            Box::new(err),
        )
    })
}

fn extract_fts_tokens(query: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start: Option<usize> = None;
    for (idx, ch) in query.char_indices() {
        if ch.is_alphanumeric() {
            if start.is_none() {
                start = Some(idx);
            }
        } else if let Some(s) = start.take() {
            tokens.push(&query[s..idx]);
        }
    }
    if let Some(s) = start {
        tokens.push(&query[s..]);
    }
    tokens
}

fn escape_like_pattern(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.is_ascii() {
        let nb = needle.as_bytes();
        let hb = haystack.as_bytes();
        if nb.len() > hb.len() {
            return false;
        }
        let first = nb[0].to_ascii_lowercase();
        let last = hb.len() - nb.len();
        let mut i = 0;
        while i <= last {
            if hb[i].to_ascii_lowercase() == first && hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
                return true;
            }
            i += 1;
        }
        false
    } else {
        haystack.to_lowercase().contains(&needle.to_lowercase())
    }
}

fn map_note_row(row: &Row<'_>) -> rusqlite::Result<Result<Note, StoreError>> {
    let id = NoteId(row.get(0)?);
    let slot_opt: Option<i64> = row.get(1)?;
    let content: String = row.get(2)?;
    let stack_order: i64 = row.get(3)?;
    let created_str = row_str(row, 4)?;
    let updated_str = row_str(row, 5)?;

    let space = match slot_opt {
        None => NoteSpace::Ephemeral,
        Some(raw) => match u8::try_from(raw).ok().and_then(SlotIndex::new) {
            Some(slot) => NoteSpace::Slotted(slot),
            None => return Ok(Err(StoreError::InvalidSlot(raw))),
        },
    };

    let created_at = match parse_ts(created_str) {
        Ok(ts) => ts,
        Err(err) => return Ok(Err(err)),
    };
    let updated_at = if updated_str == created_str {
        created_at
    } else {
        match parse_ts(updated_str) {
            Ok(ts) => ts,
            Err(err) => return Ok(Err(err)),
        }
    };

    Ok(Ok(Note {
        id,
        space,
        content,
        stack_order,
        created_at,
        updated_at,
    }))
}

fn map_void_row(row: &Row<'_>) -> rusqlite::Result<Result<VoidNote, StoreError>> {
    let id = NoteId(row.get(0)?);
    let content: String = row.get(1)?;
    let original_stack_order: i64 = row.get(2)?;
    let deleted_str = row_str(row, 3)?;
    let created_str = row_str(row, 4)?;
    let updated_str = row_str(row, 5)?;

    let deleted_at = match parse_ts(deleted_str) {
        Ok(ts) => ts,
        Err(err) => return Ok(Err(err)),
    };
    let created_at = match parse_ts(created_str) {
        Ok(ts) => ts,
        Err(err) => return Ok(Err(err)),
    };
    let updated_at = if updated_str == created_str {
        created_at
    } else {
        match parse_ts(updated_str) {
            Ok(ts) => ts,
            Err(err) => return Ok(Err(err)),
        }
    };

    Ok(Ok(VoidNote {
        id,
        content,
        original_stack_order,
        deleted_at,
        created_at,
        updated_at,
    }))
}

fn collect_rows<T>(
    rows: impl Iterator<Item = rusqlite::Result<Result<T, StoreError>>>,
) -> Result<Vec<T>, StoreError> {
    let mut out = Vec::new();
    for row in rows {
        out.push(row??);
    }
    Ok(out)
}

fn format_ts(ts: DateTime<Utc>) -> String {
    ts.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

fn parse_rfc3339_utc_fast(raw: &str) -> Option<DateTime<Utc>> {
    let b = raw.as_bytes();
    let len = b.len();
    if len < 20 || b[len - 1] != b'Z' {
        return None;
    }
    if b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let d = |idx: usize| -> Option<u32> {
        let ch = b[idx];
        if ch.is_ascii_digit() {
            Some((ch - b'0') as u32)
        } else {
            None
        }
    };
    let year = (d(0)? * 1000 + d(1)? * 100 + d(2)? * 10 + d(3)?) as i32;
    let month = d(5)? * 10 + d(6)?;
    let day = d(8)? * 10 + d(9)?;
    let hour = d(11)? * 10 + d(12)?;
    let min = d(14)? * 10 + d(15)?;
    let sec = d(17)? * 10 + d(18)?;

    let nanos = if len == 20 {
        0
    } else if b[19] == b'.' && (22..=30).contains(&len) {
        let frac_len = len - 21;
        let mut val = 0u32;
        for idx in 20..(len - 1) {
            val = val * 10 + d(idx)?;
        }
        val * 10u32.pow(9 - frac_len as u32)
    } else {
        return None;
    };

    chrono::NaiveDate::from_ymd_opt(year, month, day)?
        .and_hms_nano_opt(hour, min, sec, nanos)
        .map(|naive| naive.and_utc())
}

fn parse_ts(raw: &str) -> Result<DateTime<Utc>, StoreError> {
    if let Some(dt) = parse_rfc3339_utc_fast(raw) {
        return Ok(dt);
    }
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|_| StoreError::InvalidTimestamp(raw.to_owned()))
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;
    use crate::domain::{ColorMode, PaperType};

    #[test]
    fn init_seeds_nine_slotted_and_one_ephemeral_idempotently() {
        let dir = std::env::temp_dir().join(format!("rustnotes-db-test-{}", uuid::Uuid::new_v4()));
        let db_path = dir.join("notes.db");

        {
            let store = NoteStore::open(&db_path).unwrap();
            assert_eq!(store.db_path(), Some(db_path.as_path()));

            let slotted = store.list_slotted().unwrap();
            assert_eq!(slotted.len(), 9);
            for (idx, note) in slotted.iter().enumerate() {
                let slot = SlotIndex::new(idx as u8).unwrap();
                assert_eq!(note.space, NoteSpace::Slotted(slot));
                assert_eq!(note.content, slot.default_title());
                assert_eq!(note.stack_order, idx as i64);
            }

            let ephemeral = store.list_ephemeral().unwrap();
            assert_eq!(ephemeral.len(), 1);
            assert!(ephemeral[0].is_empty());

            store
                .update_note_content(&slotted[0].id, "Custom Zeus Note")
                .unwrap();
        }

        {
            let store = NoteStore::open(&db_path).unwrap();
            let slotted = store.list_slotted().unwrap();
            assert_eq!(slotted.len(), 9);
            assert_eq!(slotted[0].content, "Custom Zeus Note");
            assert_eq!(store.list_ephemeral().unwrap().len(), 1);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ephemeral_create_promote_reorder_and_slotted_protections() {
        let mut store = NoteStore::open_in_memory().unwrap();
        let initial = store.list_ephemeral().unwrap().remove(0);
        let n1 = store.create_ephemeral("one").unwrap();
        let n2 = store.create_ephemeral("two").unwrap();
        let n3 = store.create_ephemeral("three").unwrap();

        let order = store.list_ephemeral().unwrap();
        let ids: Vec<_> = order.iter().map(|n| n.id.clone()).collect();
        assert_eq!(ids, vec![n3.id.clone(), n2.id.clone(), n1.id.clone(), initial.id.clone()]);

        let slotted = store.list_slotted().unwrap();
        assert!(!store.promote_to_front(&slotted[0].id).unwrap());

        assert!(store.promote_to_front(&n1.id).unwrap());
        let ids: Vec<_> = store.list_ephemeral().unwrap().into_iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![n1.id.clone(), n3.id.clone(), n2.id.clone(), initial.id.clone()]);

        let promoted = store
            .promote_many_to_front(&[n2.id.clone(), slotted[1].id.clone(), initial.id.clone(), n2.id.clone()])
            .unwrap();
        assert_eq!(promoted, 2);
        let ids: Vec<_> = store.list_ephemeral().unwrap().into_iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![n2.id.clone(), initial.id.clone(), n1.id.clone(), n3.id.clone()]);

        store
            .reorder_ephemeral(&[n3.id.clone(), slotted[2].id.clone(), n1.id.clone()])
            .unwrap();
        let ids: Vec<_> = store.list_ephemeral().unwrap().into_iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![n3.id.clone(), n1.id.clone(), n2.id.clone(), initial.id.clone()]);

        let tail = store.create_ephemeral_at_end("tail").unwrap();
        let ids: Vec<_> = store.list_ephemeral().unwrap().into_iter().map(|n| n.id).collect();
        assert_eq!(ids.last(), Some(&tail.id));
    }

    #[test]
    fn void_lifecycle_and_slotted_refusal() {
        let mut store = NoteStore::open_in_memory().unwrap();
        let slotted = store.list_slotted().unwrap();
        let n1 = store.create_ephemeral("alpha").unwrap();
        let n2 = store.create_ephemeral("beta").unwrap();
        let empty = store.create_ephemeral("   \n ").unwrap();

        assert!(!store.delete_to_void(&slotted[0].id).unwrap());
        assert_eq!(store.list_slotted().unwrap().len(), 9);

        assert!(!store.delete_ephemeral_if_empty(&n1.id).unwrap());
        assert!(!store.delete_ephemeral_if_empty(&slotted[0].id).unwrap());
        assert!(store.delete_ephemeral_if_empty(&empty.id).unwrap());
        assert!(store.get_note(&empty.id).unwrap().is_none());
        assert!(store.list_void().unwrap().is_empty());

        assert!(store.delete_to_void(&n1.id).unwrap());
        assert!(store.get_note(&n1.id).unwrap().is_none());

        let moved = store
            .delete_many_to_void(&[n2.id.clone(), slotted[3].id.clone()])
            .unwrap();
        assert_eq!(moved, 1);

        let void_notes = store.list_void().unwrap();
        assert_eq!(void_notes.len(), 2);
        assert_eq!(void_notes[0].id, n2.id);
        assert_eq!(void_notes[1].id, n1.id);

        let restored = store.restore_from_void(&n1.id).unwrap().unwrap();
        assert_eq!(restored.id, n1.id);
        assert_eq!(restored.space, NoteSpace::Ephemeral);
        assert_eq!(restored.content, "alpha");
        assert_eq!(store.list_ephemeral().unwrap()[0].id, n1.id);

        assert!(store.destroy_from_void(&n2.id).unwrap());
        assert!(!store.destroy_from_void(&n2.id).unwrap());
        assert!(store.list_void().unwrap().is_empty());

        let n3 = store.create_ephemeral("gamma").unwrap();
        let n4 = store.create_ephemeral("delta").unwrap();
        store.delete_many_to_void(&[n3.id, n4.id]).unwrap();
        assert_eq!(store.empty_void().unwrap(), 2);
        assert!(store.list_void().unwrap().is_empty());
    }

    #[test]
    fn expire_unmodified_and_purge_void_respect_cutoffs_and_never_touch_slotted() {
        let mut store = NoteStore::open_in_memory().unwrap();
        let slotted = store.list_slotted().unwrap();
        let old_note = store.create_ephemeral("stale").unwrap();
        let fresh_note = store.create_ephemeral("fresh").unwrap();

        let old_ts = format_ts(Utc::now() - Duration::days(45));
        store
            .conn
            .execute(
                "UPDATE notes SET updated_at = ?1 WHERE id IN (?2, ?3)",
                params![&old_ts, old_note.id.as_str(), slotted[0].id.as_str()],
            )
            .unwrap();

        let cutoff = Utc::now() - Duration::days(30);
        let expired = store.expire_unmodified_before(cutoff).unwrap();
        assert_eq!(expired, 1);
        assert!(store.get_note(&old_note.id).unwrap().is_none());
        assert!(store.get_note(&fresh_note.id).unwrap().is_some());
        assert!(store.get_note(&slotted[0].id).unwrap().is_some());
        assert_eq!(store.list_void().unwrap().len(), 1);

        let keep_void = store.create_ephemeral("recent delete").unwrap();
        store.delete_to_void(&keep_void.id).unwrap();

        store
            .conn
            .execute(
                "UPDATE the_void SET deleted_at = ?1 WHERE id = ?2",
                params![&old_ts, old_note.id.as_str()],
            )
            .unwrap();

        let purged = store.purge_void_before(cutoff).unwrap();
        assert_eq!(purged, 1);
        let remaining_void = store.list_void().unwrap();
        assert_eq!(remaining_void.len(), 1);
        assert_eq!(remaining_void[0].id, keep_void.id);
    }

    #[test]
    fn settings_currency_rates_search_and_meta_roundtrip() {
        let mut store = NoteStore::open_in_memory().unwrap();

        assert_eq!(store.load_settings().unwrap(), Settings::default());

        let mut custom = Settings::default();
        custom.color_mode = ColorMode::Dark;
        custom.paper_type = PaperType::Dots;
        custom.pinned = true;
        custom.math_significant_digits = 9;
        store.save_settings(&custom).unwrap();

        let loaded = store.load_settings().unwrap();
        assert_eq!(loaded.color_mode, ColorMode::Dark);
        assert_eq!(loaded.paper_type, PaperType::Dots);
        assert!(loaded.pinned);
        assert_eq!(loaded.math_significant_digits, 7);

        let (empty_rates, empty_ts) = store.load_currency_rates().unwrap();
        assert!(empty_rates.is_empty());
        assert!(empty_ts.is_none());

        let mut rates = BTreeMap::new();
        rates.insert("eur".into(), 0.92);
        rates.insert("jpy".into(), 154.5);
        let ts = Utc::now();
        store.save_currency_rates(&rates, ts).unwrap();

        let (loaded_rates, loaded_ts) = store.load_currency_rates().unwrap();
        assert_eq!(loaded_rates.get("EUR"), Some(&0.92));
        assert_eq!(loaded_rates.get("JPY"), Some(&154.5));
        assert_eq!(loaded_ts, Some(ts));

        store.create_ephemeral("Buy Espresso Beans").unwrap();
        store.create_ephemeral("Rust notes roadmap").unwrap();
        let eph_hits = store.search_notes("espresso", false).unwrap();
        assert_eq!(eph_hits.len(), 1);
        assert_eq!(eph_hits[0].content, "Buy Espresso Beans");

        let slot_hits = store.search_notes("athena", true).unwrap();
        assert_eq!(slot_hits.len(), 1);
        assert_eq!(slot_hits[0].content, "Athena");

        assert_eq!(store.get_meta("last_backup").unwrap(), None);
        store.set_meta("last_backup", "2026-12-10T00:00:00Z").unwrap();
        assert_eq!(
            store.get_meta("last_backup").unwrap().as_deref(),
            Some("2026-12-10T00:00:00Z")
        );
    }

    #[test]
    fn fts5_search_ranking_multi_word_prefix_case_special_chars_and_triggers() {
        let mut store = NoteStore::open_in_memory().unwrap();
        let title_note = store
            .create_ephemeral(
                "Quantum Compiler Architecture\nDetailed notes on incremental parsing and latency.\nBudget $100 --- separator",
            )
            .unwrap();
        // Created later (higher stack_order) so recency alone would put it first;
        // BM25 title weighting must still rank title_note above body_note.
        let body_note = store
            .create_ephemeral(
                "Weekly Sync Notes\nDiscussed quantum compiler benchmarks briefly during standup.",
            )
            .unwrap();
        let hyphen_match = store
            .create_ephemeral("Launchpad Checklist\nTracking milestone alpha-420 today.")
            .unwrap();
        let _hyphen_decoy = store
            .create_ephemeral("Other Checklist\nTracking milestone alpha-1 with budget 420.")
            .unwrap();

        // Title ranks above body-only mention
        let hits = store.search_notes("quantum compiler", false).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].id, title_note.id);
        assert_eq!(hits[1].id, body_note.id);

        // Multi-word non-contiguous
        let hits = store.search_notes("quantum latency", false).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, title_note.id);

        // Prefix match
        let hits = store.search_notes("compil", false).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].id, title_note.id);

        // Case-insensitive
        let hits = store.search_notes("LAUNCHPAD", false).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, hyphen_match.id);

        // Hyphenated precision (must not false-match alpha-1 + 420)
        let hits = store.search_notes("alpha-420", false).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, hyphen_match.id);

        // Punctuated & special FTS5 operator queries never error
        for tricky in [
            "\"unclosed",
            "(quantum)",
            "title:quantum",
            "NOT OR AND NEAR *",
            "-quantum",
            "100%",
            "foo_bar",
            "$$$",
        ] {
            assert!(store.search_notes(tricky, false).is_ok(), "failed on {tricky}");
        }

        // Punctuation-only query falls back to LIKE cleanly
        let dash_hits = store.search_notes("---", false).unwrap();
        assert_eq!(dash_hits.len(), 1);
        assert_eq!(dash_hits[0].id, title_note.id);

        // Currency punctuation query matches exact token
        let dollar_hits = store.search_notes("$100", false).unwrap();
        assert_eq!(dollar_hits.len(), 1);
        assert_eq!(dollar_hits[0].id, title_note.id);

        // Trigger sync on UPDATE
        store
            .update_note_content(&title_note.id, "Nebula Engine Notes\nFresh topic body")
            .unwrap();
        let after_update_old = store.search_notes("quantum compiler", false).unwrap();
        assert_eq!(after_update_old.len(), 1);
        assert_eq!(after_update_old[0].id, body_note.id);
        let after_update_new = store.search_notes("nebula", false).unwrap();
        assert_eq!(after_update_new.len(), 1);
        assert_eq!(after_update_new[0].id, title_note.id);

        // Trigger sync on DELETE to void & RESTORE from void
        assert!(store.delete_to_void(&title_note.id).unwrap());
        assert!(store.search_notes("nebula", false).unwrap().is_empty());

        store.restore_from_void(&title_note.id).unwrap().unwrap();
        let after_restore = store.search_notes("nebula", false).unwrap();
        assert_eq!(after_restore.len(), 1);
        assert_eq!(after_restore[0].id, title_note.id);
    }

    #[test]
    fn search_notes_midword_like_fallback_and_title_ranking() {
        let store = NoteStore::open_in_memory().unwrap();
        let body_match = store
            .create_ephemeral("Weekly Notes\nDiscussing rust compiler architecture and 50%_gain")
            .unwrap();
        let title_match = store
            .create_ephemeral("Quantum Compiler Deep Dive\nPerformance checklist")
            .unwrap();
        let _unrelated = store
            .create_ephemeral("Groceries\nApples and oats")
            .unwrap();

        // Mid-word substring ("piler") finds "compiler" and ranks title match above body match
        let hits = store.search_notes("piler", false).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].id, title_match.id);
        assert_eq!(hits[1].id, body_match.id);

        // Multi-token query mixing normal word + mid-word substring
        let multi = store.search_notes("rust piler", false).unwrap();
        assert_eq!(multi.len(), 1);
        assert_eq!(multi[0].id, body_match.id);

        // Escaped LIKE wildcards (`%`, `_`) match literally instead of wildcarding
        let esc = store.search_notes("50%_gain", false).unwrap();
        assert_eq!(esc.len(), 1);
        assert_eq!(esc[0].id, body_match.id);
        assert!(store.search_notes("50X_gain", false).unwrap().is_empty());

        // Slotted note mid-word fallback works too
        let slotted = store.list_slotted().unwrap();
        store
            .update_note_content(&slotted[0].id, "Zeus\nMicrocompiler notes")
            .unwrap();
        let slot_hits = store.search_notes("piler", true).unwrap();
        assert_eq!(slot_hits.len(), 1);
        assert_eq!(slot_hits[0].id, slotted[0].id);
    }

    #[test]
    fn fts5_backfills_legacy_database_without_fts_table() {
        let dir =
            std::env::temp_dir().join(format!("rustnotes-fts-legacy-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("notes.db");

        // Create a v0.2.0-style database without notes_fts or triggers.
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE notes (
                    id TEXT PRIMARY KEY,
                    slot_index INTEGER UNIQUE,
                    content TEXT NOT NULL,
                    stack_order INTEGER NOT NULL,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE the_void (
                    id TEXT PRIMARY KEY,
                    content TEXT NOT NULL,
                    original_stack_order INTEGER NOT NULL,
                    deleted_at TEXT NOT NULL,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE settings (
                    id INTEGER PRIMARY KEY CHECK (id = 1),
                    json TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE currency_rates (
                    code TEXT PRIMARY KEY,
                    usd_rate REAL NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE meta (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );
                CREATE TABLE sync_state (
                    id TEXT PRIMARY KEY,
                    dirty INTEGER NOT NULL DEFAULT 1,
                    base_hash TEXT,
                    server_seq INTEGER NOT NULL DEFAULT 0,
                    tombstone_at TEXT
                );",
            )
            .unwrap();
            let ts = format_ts(Utc::now());
            conn.execute(
                "INSERT INTO notes (id, slot_index, content, stack_order, created_at, updated_at)
                 VALUES ('legacy-1', NULL, 'Legacy Quantum Title\nWith archived details', 1, ?1, ?1)",
                params![&ts],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO notes (id, slot_index, content, stack_order, created_at, updated_at)
                 VALUES ('legacy-2', NULL, 'Other Note\nMentions quantum in body only', 2, ?1, ?1)",
                params![&ts],
            )
            .unwrap();
        }

        let store = NoteStore::open(&db_path).unwrap();
        let hits = store.search_notes("quantum", false).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].id.as_str(), "legacy-1");
        assert_eq!(hits[1].id.as_str(), "legacy-2");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_sync_count_matches_collect_dirty_sync_records_across_states() {
        let mut store = NoteStore::open_in_memory().unwrap();
        assert_eq!(
            store.pending_sync_count().unwrap(),
            store.collect_dirty_sync_records().unwrap().len()
        );
        assert_eq!(store.pending_sync_count().unwrap(), 0);

        // Active dirty notes + empty note + modified slot
        let n1 = store.create_ephemeral("Active dirty note 1").unwrap();
        let n2 = store.create_ephemeral("Active dirty note 2").unwrap();
        let _empty = store.create_ephemeral("   \n\t ").unwrap();
        let slotted = store.list_slotted().unwrap();
        store
            .update_note_content(&slotted[0].id, "Modified Zeus")
            .unwrap();
        assert_eq!(
            store.pending_sync_count().unwrap(),
            store.collect_dirty_sync_records().unwrap().len()
        );
        assert_eq!(store.pending_sync_count().unwrap(), 3);

        // Raw-SQL untracked rows (no sync_state entry)
        let ts = format_ts(Utc::now());
        store
            .conn
            .execute(
                "INSERT INTO notes (id, slot_index, content, stack_order, created_at, updated_at)
                 VALUES ('untracked-nonempty', NULL, 'Raw SQL note', 100, ?1, ?1)",
                params![&ts],
            )
            .unwrap();
        store
            .conn
            .execute(
                "INSERT INTO notes (id, slot_index, content, stack_order, created_at, updated_at)
                 VALUES ('untracked-empty', NULL, '  \n ', 101, ?1, ?1)",
                params![&ts],
            )
            .unwrap();
        assert_eq!(
            store.pending_sync_count().unwrap(),
            store.collect_dirty_sync_records().unwrap().len()
        );
        assert_eq!(store.pending_sync_count().unwrap(), 4);

        // Void note + purged tombstone
        store.delete_to_void(&n1.id).unwrap();
        store.delete_to_void(&n2.id).unwrap();
        store.destroy_from_void(&n2.id).unwrap();
        assert_eq!(
            store.pending_sync_count().unwrap(),
            store.collect_dirty_sync_records().unwrap().len()
        );

        // Mark all currently dirty records synced cleanly
        let dirty_records = store.collect_dirty_sync_records().unwrap();
        let mut pushed = HashMap::new();
        let mut accepted = Vec::new();
        for (idx, rec) in dirty_records.iter().enumerate() {
            pushed.insert(
                rec.id.as_str().to_owned(),
                (rec.status, rec.content_hash.clone()),
            );
            accepted.push((rec.id.as_str().to_owned(), (idx + 1) as i64));
        }
        store
            .apply_sync_outcome("https://sync.example.com", &pushed, &accepted, &[], 10)
            .unwrap();
        assert_eq!(store.collect_dirty_sync_records().unwrap().len(), 0);
        assert_eq!(store.pending_sync_count().unwrap(), 0);
    }

    #[test]
    fn expire_and_purge_handle_non_utc_offsets_and_z_timestamps() {
        let mut store = NoteStore::open_in_memory().unwrap();
        let n_expired_offset = store.create_ephemeral("expired offset").unwrap();
        let n_kept_offset = store.create_ephemeral("kept offset").unwrap();

        // cutoff is 2026-06-15T12:00:00Z
        let cutoff = parse_ts("2026-06-15T12:00:00Z").unwrap();
        // 2026-06-15T15:00:00+05:00 == 2026-06-15T10:00:00Z (< cutoff, even though wall clock > 12:00!)
        // 2026-06-15T09:00:00-05:00 == 2026-06-15T14:00:00Z (> cutoff, even though wall clock < 12:00!)
        store
            .conn
            .execute(
                "UPDATE notes SET updated_at = ?1 WHERE id = ?2",
                params!["2026-06-15T15:00:00+05:00", n_expired_offset.id.as_str()],
            )
            .unwrap();
        store
            .conn
            .execute(
                "UPDATE notes SET updated_at = ?1 WHERE id = ?2",
                params!["2026-06-15T09:00:00-05:00", n_kept_offset.id.as_str()],
            )
            .unwrap();

        let expired = store.expire_unmodified_before(cutoff).unwrap();
        assert_eq!(expired, 1);
        assert!(store.get_note(&n_expired_offset.id).unwrap().is_none());
        assert!(store.get_note(&n_kept_offset.id).unwrap().is_some());

        // Set void deleted_at with non-UTC offset before cutoff and verify purge_void_before
        store
            .conn
            .execute(
                "UPDATE the_void SET deleted_at = ?1 WHERE id = ?2",
                params!["2026-06-15T15:00:00+05:00", n_expired_offset.id.as_str()],
            )
            .unwrap();
        assert_eq!(store.purge_void_before(cutoff).unwrap(), 1);
        assert!(store.list_void().unwrap().is_empty());
    }

    #[test]
    fn active_vs_remote_void_preserves_local_offline_edit_as_conflict_copy() {
        let mut store = NoteStore::open_in_memory().unwrap();
        let note = store.create_ephemeral("Shared base content").unwrap();
        let base_hash = sha256_hex(b"Shared base content");

        // Mark initial note synced at server_seq = 1
        let mut pushed = HashMap::new();
        pushed.insert(
            note.id.as_str().to_owned(),
            (SyncRecordStatus::Active, base_hash.clone()),
        );
        store
            .apply_sync_outcome(
                "https://sync.example.com",
                &pushed,
                &[(note.id.as_str().to_owned(), 1)],
                &[],
                1,
            )
            .unwrap();

        // User edits note offline
        store
            .update_note_content(&note.id, "Offline local edit that must survive")
            .unwrap();

        // Remote device deleted the base version to The Void at a newer timestamp
        let future = Utc::now() + chrono::Duration::seconds(60);
        let remote = SyncRemoteRecord {
            id: note.id.clone(),
            space: NoteSpace::Ephemeral,
            status: SyncRecordStatus::Void,
            content: "Shared base content".to_owned(),
            content_hash: base_hash,
            stack_order: note.stack_order,
            created_at: note.created_at,
            updated_at: future,
            deleted_at: Some(future),
            server_seq: 2,
        };

        let stats = store
            .apply_sync_outcome(
                "https://sync.example.com",
                &HashMap::new(),
                &[],
                &[remote],
                2,
            )
            .unwrap();

        assert_eq!(stats.conflicts, 1);
        assert!(store.get_note(&note.id).unwrap().is_none());
        assert_eq!(store.list_void().unwrap().len(), 1);
        assert_eq!(store.list_void().unwrap()[0].id, note.id);

        let active_contents: Vec<String> = store
            .list_ephemeral()
            .unwrap()
            .into_iter()
            .map(|n| n.content)
            .collect();
        assert!(active_contents.iter().any(|c| {
            c.contains("Conflict copy (local") && c.contains("Offline local edit that must survive")
        }));
    }

    #[test]
    fn active_vs_remote_purged_preserves_local_offline_edit_as_conflict_copy() {
        let mut store = NoteStore::open_in_memory().unwrap();
        let note = store.create_ephemeral("Shared base content").unwrap();
        let base_hash = sha256_hex(b"Shared base content");

        let mut pushed = HashMap::new();
        pushed.insert(
            note.id.as_str().to_owned(),
            (SyncRecordStatus::Active, base_hash),
        );
        store
            .apply_sync_outcome(
                "https://sync.example.com",
                &pushed,
                &[(note.id.as_str().to_owned(), 1)],
                &[],
                1,
            )
            .unwrap();

        store
            .update_note_content(&note.id, "Offline edit vs purge")
            .unwrap();

        let future = Utc::now() + chrono::Duration::seconds(60);
        let remote = SyncRemoteRecord {
            id: note.id.clone(),
            space: NoteSpace::Ephemeral,
            status: SyncRecordStatus::Purged,
            content: String::new(),
            content_hash: sha256_hex(b""),
            stack_order: note.stack_order,
            created_at: note.created_at,
            updated_at: future,
            deleted_at: Some(future),
            server_seq: 2,
        };

        let stats = store
            .apply_sync_outcome(
                "https://sync.example.com",
                &HashMap::new(),
                &[],
                &[remote],
                2,
            )
            .unwrap();

        assert_eq!(stats.conflicts, 1);
        assert!(store.get_note(&note.id).unwrap().is_none());
        assert!(store.list_void().unwrap().is_empty());

        let active_contents: Vec<String> = store
            .list_ephemeral()
            .unwrap()
            .into_iter()
            .map(|n| n.content)
            .collect();
        assert!(active_contents.iter().any(|c| {
            c.contains("Conflict copy (local") && c.contains("Offline edit vs purge")
        }));
    }

    #[test]
    fn local_void_or_purged_newer_vs_remote_active_preserves_remote_edit_as_conflict_copy() {
        for purge_locally in [false, true] {
            let mut store = NoteStore::open_in_memory().unwrap();
            let note = store.create_ephemeral("Shared base content").unwrap();
            let base_hash = sha256_hex(b"Shared base content");

            let mut pushed = HashMap::new();
            pushed.insert(
                note.id.as_str().to_owned(),
                (SyncRecordStatus::Active, base_hash),
            );
            store
                .apply_sync_outcome(
                    "https://sync.example.com",
                    &pushed,
                    &[(note.id.as_str().to_owned(), 1)],
                    &[],
                    1,
                )
                .unwrap();

            // Local device moves note to Void (or permanently purges it) with a newer timestamp
            store.delete_to_void(&note.id).unwrap();
            if purge_locally {
                store.destroy_from_void(&note.id).unwrap();
            }

            // Remote device edited the note earlier than local deletion
            let earlier = Utc::now() - chrono::Duration::seconds(60);
            let remote_content = "Remote active edit that must survive";
            let remote = SyncRemoteRecord {
                id: note.id.clone(),
                space: NoteSpace::Ephemeral,
                status: SyncRecordStatus::Active,
                content: remote_content.to_owned(),
                content_hash: sha256_hex(remote_content.as_bytes()),
                stack_order: note.stack_order,
                created_at: note.created_at,
                updated_at: earlier,
                deleted_at: None,
                server_seq: 2,
            };

            let stats = store
                .apply_sync_outcome(
                    "https://sync.example.com",
                    &HashMap::new(),
                    &[],
                    &[remote],
                    2,
                )
                .unwrap();

            assert_eq!(stats.conflicts, 1);
            assert_eq!(stats.pulled, 1);
            assert!(store.get_note(&note.id).unwrap().is_none());
            if purge_locally {
                assert!(store.list_void().unwrap().is_empty());
            } else {
                assert_eq!(store.list_void().unwrap().len(), 1);
                assert_eq!(store.list_void().unwrap()[0].id, note.id);
            }

            let active_contents: Vec<String> = store
                .list_ephemeral()
                .unwrap()
                .into_iter()
                .map(|n| n.content)
                .collect();
            assert!(active_contents.iter().any(|c| {
                c.contains("Conflict copy (remote") && c.contains(remote_content)
            }));

            // Original record stays dirty with rebased base_server_seq = 2 so next push succeeds
            let dirty = store.collect_dirty_sync_records().unwrap();
            let orig_dirty = dirty
                .iter()
                .find(|r| r.id == note.id)
                .expect("original record stays dirty");
            assert_eq!(orig_dirty.base_server_seq, 2);
            assert_eq!(
                orig_dirty.status,
                if purge_locally {
                    SyncRecordStatus::Purged
                } else {
                    SyncRecordStatus::Void
                }
            );
        }
    }
}
