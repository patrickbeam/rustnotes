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
            let mut stmt = self
                .conn
                .prepare("SELECT slot_index FROM notes WHERE slot_index IS NOT NULL")?;
            let rows = stmt.query_map([], |r| r.get::<_, i64>(0))?;
            for row in rows {
                let slot_raw = row?;
                if u8::try_from(slot_raw).ok().and_then(SlotIndex::new).is_some() {
                    valid_slots += 1;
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
        }

        if ephemeral_count == 0 {
            let id = NoteId::new();
            tx.execute(
                "INSERT INTO notes (id, slot_index, content, stack_order, created_at, updated_at)
                 VALUES (?1, NULL, '', 1, ?2, ?3)",
                params![id.as_str(), &now, &now],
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
            for id in &ids_to_purge {
                purged += self
                    .conn
                    .execute("DELETE FROM the_void WHERE id = ?1", params![id])?;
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
}
