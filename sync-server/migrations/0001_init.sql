-- RustNotes Sync D1 Schema (v1)
-- Multi-tenant ready: every row is scoped by `user_id`.

CREATE TABLE IF NOT EXISTS user_sync_state (
    user_id TEXT PRIMARY KEY,
    last_seq INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS sync_notes (
    user_id TEXT NOT NULL,
    id TEXT NOT NULL,
    space TEXT NOT NULL CHECK (space IN ('ephemeral', 'slotted')),
    slot_index INTEGER,
    status TEXT NOT NULL CHECK (status IN ('active', 'void', 'purged')),
    content TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    stack_order INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT,
    server_seq INTEGER NOT NULL,
    last_device_id TEXT NOT NULL,
    encryption TEXT NOT NULL DEFAULT 'none',
    PRIMARY KEY (user_id, id)
);

CREATE INDEX IF NOT EXISTS idx_sync_notes_user_seq
    ON sync_notes (user_id, server_seq ASC);

-- Optional multi-user API token table (for hosted/multi-tenant deployments).
-- Tokens are stored as lowercase hex SHA-256 hashes.
CREATE TABLE IF NOT EXISTS api_tokens (
    token_hash TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    label TEXT,
    created_at TEXT NOT NULL,
    revoked_at TEXT
);
