export interface Env {
  DB: D1Database;
  /** Optional R2 bucket for syncing inline screenshots & images. */
  IMAGES?: R2Bucket;
  /** Single-user Bearer token (set via `wrangler secret put SYNC_TOKEN`). */
  SYNC_TOKEN?: string;
  /** Optional JSON map of `{"token":"user_id"}` for sharing one Worker across multiple users. */
  SYNC_USERS_JSON?: string;
}

type SyncStatus = "active" | "void" | "purged";
type SyncSpace = "ephemeral" | "slotted";

interface SyncPushItem {
  id: string;
  space: SyncSpace;
  slot_index: number | null;
  status: SyncStatus;
  content: string;
  content_hash: string;
  stack_order: number;
  created_at: string;
  updated_at: string;
  deleted_at: string | null;
  base_server_seq: number;
  encryption?: string;
}

interface SyncRequest {
  device_id: string;
  cursor: number;
  limit?: number;
  changes?: SyncPushItem[];
}

interface SyncWireRecord {
  id: string;
  space: SyncSpace;
  slot_index: number | null;
  status: SyncStatus;
  content: string;
  content_hash: string;
  stack_order: number;
  created_at: string;
  updated_at: string;
  deleted_at: string | null;
  server_seq: number;
  encryption: string;
}

interface DbNoteRow extends SyncWireRecord {
  last_device_id: string;
}

const PROTOCOL_VERSION = 1;
const MAX_IMAGE_BYTES = 32 * 1024 * 1024;
const MAX_PULL_LIMIT = 500;
const DEFAULT_PULL_LIMIT = 200;
const IMAGE_FILENAME_RE =
  /^img-\d{8}-\d{6}-[a-f0-9]{8}\.(png|jpg|jpeg|gif|webp|bmp|svg)$/i;

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {
      "Content-Type": "application/json; charset=utf-8",
      "Cache-Control": "no-store",
    },
  });
}

async function sha256Hex(input: string): Promise<string> {
  const bytes = new TextEncoder().encode(input);
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  return Array.from(new Uint8Array(digest))
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
}

function timingSafeEqual(a: string, b: string): boolean {
  const enc = new TextEncoder();
  const ab = enc.encode(a);
  const bb = enc.encode(b);
  if (ab.byteLength !== bb.byteLength) return false;
  let diff = 0;
  for (let i = 0; i < ab.byteLength; i++) {
    diff |= ab[i] ^ bb[i];
  }
  return diff === 0;
}

async function authenticate(request: Request, env: Env): Promise<string | null> {
  const header = request.headers.get("Authorization") ?? "";
  if (!header.startsWith("Bearer ")) return null;
  const token = header.slice("Bearer ".length).trim();
  if (!token) return null;

  // 1. Single-user secret (`wrangler secret put SYNC_TOKEN`)
  if (env.SYNC_TOKEN && timingSafeEqual(token, env.SYNC_TOKEN.trim())) {
    return "default";
  }

  // 2. Optional multi-user JSON secret (`{"token":"user_id"}`)
  if (env.SYNC_USERS_JSON) {
    try {
      const mapping = JSON.parse(env.SYNC_USERS_JSON) as Record<string, string>;
      for (const [candidate, userId] of Object.entries(mapping)) {
        if (candidate && userId && timingSafeEqual(token, candidate)) {
          return userId;
        }
      }
    } catch {
      // Ignore malformed SYNC_USERS_JSON
    }
  }

  // 3. Optional D1 `api_tokens` table (for multi-tenant / hosted deployments)
  const tokenHash = await sha256Hex(token);
  const row = await env.DB.prepare(
    "SELECT user_id FROM api_tokens WHERE token_hash = ?1 AND revoked_at IS NULL"
  )
    .bind(tokenHash)
    .first<{ user_id: string }>();
  return row?.user_id ?? null;
}

async function nextUserSeq(db: D1Database, userId: string, nowIso: string): Promise<number> {
  const row = await db
    .prepare(
      `INSERT INTO user_sync_state (user_id, last_seq, updated_at)
       VALUES (?1, 1, ?2)
       ON CONFLICT(user_id) DO UPDATE SET
         last_seq = user_sync_state.last_seq + 1,
         updated_at = excluded.updated_at
       RETURNING last_seq`
    )
    .bind(userId, nowIso)
    .first<{ last_seq: number }>();
  return row?.last_seq ?? 1;
}

async function currentUserSeq(db: D1Database, userId: string): Promise<number> {
  const row = await db
    .prepare("SELECT last_seq FROM user_sync_state WHERE user_id = ?1")
    .bind(userId)
    .first<{ last_seq: number }>();
  return row?.last_seq ?? 0;
}

function rowToWire(row: DbNoteRow): SyncWireRecord {
  return {
    id: row.id,
    space: row.space,
    slot_index: row.slot_index,
    status: row.status,
    content: row.content,
    content_hash: row.content_hash,
    stack_order: row.stack_order,
    created_at: row.created_at,
    updated_at: row.updated_at,
    deleted_at: row.deleted_at,
    server_seq: row.server_seq,
    encryption: row.encryption || "none",
  };
}

function validatePushItem(item: SyncPushItem): string | null {
  if (!item || typeof item.id !== "string" || item.id.trim().length === 0 || item.id.length > 128) {
    return "invalid id";
  }
  if (item.space !== "ephemeral" && item.space !== "slotted") {
    return "invalid space";
  }
  if (item.space === "slotted") {
    if (
      typeof item.slot_index !== "number" ||
      !Number.isInteger(item.slot_index) ||
      item.slot_index < 0 ||
      item.slot_index > 8
    ) {
      return "invalid slot_index";
    }
    if (item.status !== "active") {
      return "slotted notes must remain active";
    }
  }
  if (item.status !== "active" && item.status !== "void" && item.status !== "purged") {
    return "invalid status";
  }
  if (typeof item.content !== "string" || typeof item.content_hash !== "string") {
    return "invalid content";
  }
  if (typeof item.created_at !== "string" || typeof item.updated_at !== "string") {
    return "invalid timestamps";
  }
  return null;
}

async function handleSync(request: Request, env: Env, userId: string): Promise<Response> {
  let body: SyncRequest;
  try {
    body = (await request.json()) as SyncRequest;
  } catch {
    return jsonResponse({ error: "invalid_json" }, 400);
  }

  const deviceId =
    (typeof body.device_id === "string" && body.device_id.trim()) ||
    request.headers.get("X-RustNotes-Device-Id") ||
    "unknown-device";
  const cursor = typeof body.cursor === "number" && body.cursor >= 0 ? Math.floor(body.cursor) : 0;
  const limit = Math.min(
    MAX_PULL_LIMIT,
    Math.max(1, typeof body.limit === "number" ? Math.floor(body.limit) : DEFAULT_PULL_LIMIT)
  );
  const incoming = Array.isArray(body.changes) ? body.changes : [];

  const nowIso = new Date().toISOString();
  const accepted: Array<{ id: string; server_seq: number }> = [];
  const rejected: Array<{ id: string; reason: string; server_record?: SyncWireRecord }> = [];
  const skipInPull = new Set<string>();

  for (const item of incoming) {
    const validationErr = validatePushItem(item);
    if (validationErr) {
      rejected.push({ id: item?.id ?? "", reason: validationErr });
      continue;
    }

    const existing = await env.DB.prepare(
      `SELECT id, space, slot_index, status, content, content_hash, stack_order,
              created_at, updated_at, deleted_at, server_seq, last_device_id, encryption
       FROM sync_notes
       WHERE user_id = ?1 AND id = ?2`
    )
      .bind(userId, item.id)
      .first<DbNoteRow>();

    // Optimistic concurrency check: if another device updated this note since the client's base_server_seq,
    // reject with the latest server_record so the client resolves LWW + conflict copy without data loss.
    if (
      existing &&
      existing.server_seq > (item.base_server_seq ?? 0) &&
      (existing.content_hash !== item.content_hash || existing.status !== item.status) &&
      existing.last_device_id !== deviceId
    ) {
      rejected.push({
        id: item.id,
        reason: "conflict",
        server_record: rowToWire(existing),
      });
      skipInPull.add(item.id);
      continue;
    }

    const seq = await nextUserSeq(env.DB, userId, nowIso);
    const encryption = typeof item.encryption === "string" && item.encryption ? item.encryption : "none";

    await env.DB.prepare(
      `INSERT INTO sync_notes (
         user_id, id, space, slot_index, status, content, content_hash,
         stack_order, created_at, updated_at, deleted_at, server_seq, last_device_id, encryption
       ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
       ON CONFLICT(user_id, id) DO UPDATE SET
         space = excluded.space,
         slot_index = excluded.slot_index,
         status = excluded.status,
         content = excluded.content,
         content_hash = excluded.content_hash,
         stack_order = excluded.stack_order,
         created_at = excluded.created_at,
         updated_at = excluded.updated_at,
         deleted_at = excluded.deleted_at,
         server_seq = excluded.server_seq,
         last_device_id = excluded.last_device_id,
         encryption = excluded.encryption`
    )
      .bind(
        userId,
        item.id,
        item.space,
        item.space === "slotted" ? item.slot_index : null,
        item.status,
        item.content,
        item.content_hash,
        item.stack_order,
        item.created_at,
        item.updated_at,
        item.deleted_at ?? null,
        seq,
        deviceId,
        encryption
      )
      .run();

    accepted.push({ id: item.id, server_seq: seq });
    skipInPull.add(item.id);
  }

  // Pull changes strictly after the client's cursor (paginated)
  const pulledRes = await env.DB.prepare(
    `SELECT id, space, slot_index, status, content, content_hash, stack_order,
            created_at, updated_at, deleted_at, server_seq, last_device_id, encryption
     FROM sync_notes
     WHERE user_id = ?1 AND server_seq > ?2
     ORDER BY server_seq ASC
     LIMIT ?3`
  )
    .bind(userId, cursor, limit + 1)
    .all<DbNoteRow>();

  const rows = pulledRes.results ?? [];
  const hasMore = rows.length > limit;
  const pageRows = hasMore ? rows.slice(0, limit) : rows;

  const changes: SyncWireRecord[] = [];
  let maxPageSeq = cursor;
  for (const row of pageRows) {
    if (row.server_seq > maxPageSeq) maxPageSeq = row.server_seq;
    if (!skipInPull.has(row.id)) {
      changes.push(rowToWire(row));
    }
  }

  const latestSeq = hasMore ? maxPageSeq : Math.max(maxPageSeq, await currentUserSeq(env.DB, userId));

  return jsonResponse({
    server_time: nowIso,
    cursor: latestSeq,
    has_more: hasMore,
    accepted,
    rejected,
    changes,
  });
}

async function handleImage(
  request: Request,
  env: Env,
  userId: string,
  filename: string
): Promise<Response> {
  if (!env.IMAGES) {
    return jsonResponse({ error: "r2_disabled" }, 501);
  }
  if (!IMAGE_FILENAME_RE.test(filename)) {
    return jsonResponse({ error: "invalid_image_filename" }, 400);
  }

  const key = `${userId}/${filename}`;

  if (request.method === "HEAD") {
    const obj = await env.IMAGES.head(key);
    if (!obj) return new Response(null, { status: 404 });
    return new Response(null, {
      status: 200,
      headers: {
        "Content-Length": String(obj.size),
        "Content-Type": obj.httpMetadata?.contentType ?? "application/octet-stream",
      },
    });
  }

  if (request.method === "GET") {
    const obj = await env.IMAGES.get(key);
    if (!obj) return jsonResponse({ error: "not_found" }, 404);
    const headers = new Headers();
    obj.writeHttpMetadata(headers);
    headers.set("ETag", obj.httpEtag);
    headers.set("Cache-Control", "private, max-age=31536000, immutable");
    return new Response(obj.body, { status: 200, headers });
  }

  if (request.method === "PUT") {
    const lenHeader = request.headers.get("Content-Length");
    if (lenHeader && Number(lenHeader) > MAX_IMAGE_BYTES) {
      return jsonResponse({ error: "image_too_large" }, 413);
    }
    const bytes = await request.arrayBuffer();
    if (bytes.byteLength === 0) {
      return jsonResponse({ error: "empty_image" }, 400);
    }
    if (bytes.byteLength > MAX_IMAGE_BYTES) {
      return jsonResponse({ error: "image_too_large" }, 413);
    }
    const contentType = request.headers.get("Content-Type") || "application/octet-stream";
    await env.IMAGES.put(key, bytes, {
      httpMetadata: { contentType },
    });
    return jsonResponse({ ok: true, filename, size: bytes.byteLength }, 201);
  }

  return jsonResponse({ error: "method_not_allowed" }, 405);
}

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const url = new URL(request.url);
    const path = url.pathname;

    if (path === "/" && request.method === "GET") {
      return jsonResponse({
        service: "rustnotes-sync",
        version: PROTOCOL_VERSION,
        status: "ok",
      });
    }

    const userId = await authenticate(request, env);
    if (!userId) {
      return jsonResponse({ error: "unauthorized" }, 401);
    }

    if (path === "/v1/health" && request.method === "GET") {
      // Quick D1 sanity check
      await env.DB.prepare("SELECT 1").first();
      return jsonResponse({
        ok: true,
        version: PROTOCOL_VERSION,
        r2_enabled: Boolean(env.IMAGES),
        user_id: userId,
      });
    }

    if (path === "/v1/sync" && request.method === "POST") {
      return handleSync(request, env, userId);
    }

    if (path.startsWith("/v1/images/")) {
      const filename = decodeURIComponent(path.slice("/v1/images/".length));
      return handleImage(request, env, userId, filename);
    }

    return jsonResponse({ error: "not_found" }, 404);
  },
};
