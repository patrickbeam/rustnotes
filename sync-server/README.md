# RustNotes Cloud Sync Server (Cloudflare Worker + D1 + R2)

Self-hostable sync backend for syncing **RustNotes** across macOS and Linux machines using Cloudflare's free tier (**Workers** + **D1** SQLite + optional **R2** for inline images).

## What Syncs

- All **ephemeral notes** (content, creation/update timestamps, ordering)
- All **9 permanent slotted notes** (Mercury–Pluto)
- **The Void** (soft-deleted notes, restores, and permanent purges via tombstones)
- **Inline screenshots & images** (`images/img-*.png`, etc.) when Cloudflare R2 is enabled
- **Conflict safety:** If two offline machines edit the same note before syncing, the newest edit wins and the other version is preserved as a `// Conflict copy (...)` ephemeral note so nothing is lost.

## Free-Tier Setup (~5 Minutes)

Prerequisites: a free [Cloudflare account](https://dash.cloudflare.com/) and **Node.js 18+**.

### 1. Install dependencies and sign in to Cloudflare

```bash
cd sync-server
npm install
npx wrangler login
```

### 2. Create the D1 database

```bash
npx wrangler d1 create rustnotes-sync
```

Copy the `database_id` printed by Wrangler and replace `REPLACE_WITH_YOUR_D1_DATABASE_ID` in `sync-server/wrangler.toml`.

### 3. Apply the D1 schema migration

```bash
npm run db:migrate:remote
```

### 4. (Optional) Enable R2 for inline images

Skip this step if you only need text note syncing—the Worker gracefully skips image transfers when R2 is not bound.

```bash
npx wrangler r2 bucket create rustnotes-images
```

Then uncomment the `[[r2_buckets]]` block in `sync-server/wrangler.toml`.

### 5. Set your sync auth token

Generate a strong random token (for example with `openssl rand -hex 32`) and save it as a Worker secret:

```bash
openssl rand -hex 32
npx wrangler secret put SYNC_TOKEN
```

Paste the generated token when prompted, and keep a copy handy to paste into RustNotes on each machine.

### 6. Deploy the Worker

```bash
npm run deploy
```

Wrangler prints your live Worker URL, e.g.:

```text
https://rustnotes-sync.<your-subdomain>.workers.dev
```

---

## Connect Your macOS & Linux Machines

Repeat these steps on each machine running RustNotes:

1. Open **Settings** (`Cmd+,` on macOS, `Ctrl+,` on Linux) and go to the **Sync** tab.
2. Paste your **Server URL** (`https://rustnotes-sync.<your-subdomain>.workers.dev`).
3. Paste your **Auth Token** (the `SYNC_TOKEN` from step 5).
4. Click **Test Connection** — you should see `Connected (v1, user 'default', R2 images enabled)`.
5. Turn on **Enable Cloud Sync**.

RustNotes will sync automatically on startup, ~3 seconds after local edits, and on your chosen auto-sync interval (default 30s). You can also trigger a manual sync anytime via **Sync Now** in Settings, **RustNotes → Sync Notes Now** in the macOS menu bar, or from the CLI:

```bash
rustnotes --sync
```

Environment variable overrides are also supported for headless/CLI sync:

```bash
RUSTNOTES_SYNC_URL="https://rustnotes-sync.<your-subdomain>.workers.dev" \
RUSTNOTES_SYNC_TOKEN="<your-token>" \
rustnotes --sync
```

---

## Local Development

Run the Worker locally against a local D1 + R2 emulator before deploying:

```bash
cd sync-server
npm run db:migrate:local
echo "SYNC_TOKEN=dev-local-token" > .dev.vars
npm run dev
```

Then point RustNotes (or `rustnotes --data-dir /tmp/test-sync --sync`) at `http://127.0.0.1:8787` with token `dev-local-token`.

---

## Multi-User & Future Hosted Service Notes

The D1 schema and Worker auth are already multi-tenant by design (every `sync_notes` row and R2 object key is isolated by `user_id`):

- **Small group / family:** Set a JSON map secret instead of a single token:
  ```bash
  npx wrangler secret put SYNC_USERS_JSON
  # Value: {"token-for-alice":"alice","token-for-bob":"bob"}
  ```
- **Hosted / paid service:** Insert SHA-256 hashed Bearer tokens into the `api_tokens` table in D1 (`token_hash`, `user_id`, `label`, `created_at`). The Worker checks `api_tokens` automatically with no client changes required.

## API Reference (`v1`)

All `/v1/*` routes require `Authorization: Bearer <token>`.

| Endpoint | Method | Purpose |
| :--- | :--- | :--- |
| `/v1/health` | `GET` | Verifies auth, D1 connectivity, protocol version, and R2 status |
| `/v1/sync` | `POST` | Pushes local changes (with `base_server_seq` conflict checks) and pulls changes after `cursor` |
| `/v1/images/:filename` | `HEAD` / `PUT` / `GET` | Checks, uploads, or downloads managed inline images in R2 (returns `501` if R2 is disabled) |
