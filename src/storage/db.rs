use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use thiserror::Error;

use crate::domain::{Note, NoteId, NoteSpace, Settings, SlotIndex, VoidNote};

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
             PRAGMA busy_timeout = 5000;",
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
            "CREATE TABLE IF NOT EXISTS notes (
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
            );",
        )?;

        let tx = self.conn.transaction()?;
        let now = format_ts(Utc::now());

        for slot in SlotIndex::ALL {
            let exists: bool = tx
                .query_row(
                    "SELECT 1 FROM notes WHERE slot_index = ?1",
                    params![slot.get() as i64],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false);

            if !exists {
                let id = NoteId::new();
                tx.execute(
                    "INSERT INTO notes (id, slot_index, content, stack_order, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        id.as_str(),
                        slot.get() as i64,
                        slot.default_title(),
                        slot.get() as i64,
                        &now,
                        &now
                    ],
                )?;
            }
        }

        let ephemeral_count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM notes WHERE slot_index IS NULL",
            [],
            |row| row.get(0),
        )?;

        if ephemeral_count == 0 {
            let id = NoteId::new();
            tx.execute(
                "INSERT INTO notes (id, slot_index, content, stack_order, created_at, updated_at)
                 VALUES (?1, NULL, '', 1, ?2, ?3)",
                params![id.as_str(), &now, &now],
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
        self.conn.execute(
            "UPDATE notes SET content = ?1, updated_at = ?2 WHERE id = ?3",
            params![content, &now_str, id.as_str()],
        )?;
        Ok(())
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
        Ok(affected > 0)
    }

    pub fn empty_void(&self) -> Result<usize, StoreError> {
        let affected = self.conn.execute("DELETE FROM the_void", [])?;
        Ok(affected)
    }

    pub fn expire_unmodified_before(&mut self, cutoff: DateTime<Utc>) -> Result<usize, StoreError> {
        let tx = self.conn.transaction()?;
        let expired_ids: Vec<NoteId> = {
            let mut stmt = tx.prepare(
                "SELECT id, updated_at FROM notes WHERE slot_index IS NULL",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (id, updated_str) = row?;
                let updated_at = parse_ts(&updated_str)?;
                if updated_at < cutoff {
                    out.push(NoteId(id));
                }
            }
            out
        };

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
        let ids_to_purge: Vec<String> = {
            let mut stmt = self.conn.prepare("SELECT id, deleted_at FROM the_void")?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (id, deleted_str) = row?;
                let deleted_at = parse_ts(&deleted_str)?;
                if deleted_at < cutoff {
                    out.push(id);
                }
            }
            out
        };

        let mut purged = 0;
        for id in &ids_to_purge {
            purged += self
                .conn
                .execute("DELETE FROM the_void WHERE id = ?1", params![id])?;
        }
        Ok(purged)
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
        let notes = if slotted {
            self.list_slotted()?
        } else {
            self.list_ephemeral()?
        };

        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Ok(notes);
        }

        Ok(notes
            .into_iter()
            .filter(|note| note.content.to_lowercase().contains(&needle))
            .collect())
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
    Ok(true)
}

fn map_note_row(row: &Row<'_>) -> rusqlite::Result<Result<Note, StoreError>> {
    let id = NoteId(row.get(0)?);
    let slot_opt: Option<i64> = row.get(1)?;
    let content: String = row.get(2)?;
    let stack_order: i64 = row.get(3)?;
    let created_str: String = row.get(4)?;
    let updated_str: String = row.get(5)?;

    let space = match slot_opt {
        None => NoteSpace::Ephemeral,
        Some(raw) => match u8::try_from(raw).ok().and_then(SlotIndex::new) {
            Some(slot) => NoteSpace::Slotted(slot),
            None => return Ok(Err(StoreError::InvalidSlot(raw))),
        },
    };

    let created_at = match parse_ts(&created_str) {
        Ok(ts) => ts,
        Err(err) => return Ok(Err(err)),
    };
    let updated_at = match parse_ts(&updated_str) {
        Ok(ts) => ts,
        Err(err) => return Ok(Err(err)),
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
    let deleted_str: String = row.get(3)?;
    let created_str: String = row.get(4)?;
    let updated_str: String = row.get(5)?;

    let deleted_at = match parse_ts(&deleted_str) {
        Ok(ts) => ts,
        Err(err) => return Ok(Err(err)),
    };
    let created_at = match parse_ts(&created_str) {
        Ok(ts) => ts,
        Err(err) => return Ok(Err(err)),
    };
    let updated_at = match parse_ts(&updated_str) {
        Ok(ts) => ts,
        Err(err) => return Ok(Err(err)),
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

fn parse_ts(raw: &str) -> Result<DateTime<Utc>, StoreError> {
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
}
