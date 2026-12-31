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
  device_id?: unknown;
  cursor?: unknown;
  limit?: unknown;
  changes?: unknown;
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
const MAX_IMAGE_FILENAME_LENGTH = 255;
const MAX_NOTE_CONTENT_BYTES = 1_000_000;
const MAX_PUSH_ITEMS = 200;
const MAX_PULL_LIMIT = 500;
const DEFAULT_PULL_LIMIT = 200;
const IMAGE_FILENAME_RE =
  /^[A-Za-z0-9][A-Za-z0-9._ ()-]{0,249}\.(png|jpg|jpeg|gif|webp|bmp|svg)$/i;
const TEXT_ENCODER = new TextEncoder();

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {
      "Content-Type": "application/json; charset=utf-8",
      "Cache-Control": "no-store",
    },
  });
}

async function sha256Bytes(input: string): Promise<ArrayBuffer> {
  return crypto.subtle.digest("SHA-256", TEXT_ENCODER.encode(input));
}

async function sha256Hex(input: string): Promise<string> {
  const digest = await sha256Bytes(input);
  return Array.from(new Uint8Array(digest))
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
}

async function timingSafeEqual(a: string, b: string): Promise<boolean> {
  const [ha, hb] = await Promise.all([sha256Bytes(a), sha256Bytes(b)]);
  return crypto.subtle.timingSafeEqual(ha, hb);
}

async function authenticate(request: Request, env: Env): Promise<string | null> {
  const header = request.headers.get("Authorization") ?? "";
  if (!header.startsWith("Bearer ")) return null;
  const token = header.slice("Bearer ".length).trim();
  if (!token) return null;

  if (env.SYNC_TOKEN && (await timingSafeEqual(token, env.SYNC_TOKEN.trim()))) {
    return "default";
  }

  if (env.SYNC_USERS_JSON) {
    try {
      const mapping = JSON.parse(env.SYNC_USERS_JSON) as Record<string, string>;
      for (const [candidate, userId] of Object.entries(mapping)) {
        if (candidate && userId && (await timingSafeEqual(token, candidate))) {
          return userId;
        }
      }
    } catch {
      // Ignore malformed SYNC_USERS_JSON
    }
  }

  const tokenHash = await sha256Hex(token);
  const row = await env.DB.prepare(
    "SELECT user_id FROM api_tokens WHERE token_hash = ?1 AND revoked_at IS NULL"
  )
    .bind(tokenHash)
    .first<{ user_id: string }>();
  return row?.user_id ?? null;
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

function isValidTimestamp(value: unknown): value is string {
  return (
    typeof value === "string" &&
    value.trim().length > 0 &&
    value.length <= 64 &&
    !Number.isNaN(Date.parse(value))
  );
}

function isValidImageFilename(filename: string): boolean {
  return (
    filename.length > 0 &&
    filename.length <= MAX_IMAGE_FILENAME_LENGTH &&
    !filename.includes("..") &&
    IMAGE_FILENAME_RE.test(filename)
  );
}

function validatePushItem(raw: unknown): string | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return "invalid item";
  }
  const item = raw as Partial<SyncPushItem>;

  if (typeof item.id !== "string" || item.id.trim().length === 0 || item.id.length > 128) {
    return "invalid id";
  }
  if (item.space !== "ephemeral" && item.space !== "slotted") {
    return "invalid space";
  }
  if (item.status !== "active" && item.status !== "void" && item.status !== "purged") {
    return "invalid status";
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
  } else if (item.slot_index !== null && item.slot_index !== undefined) {
    return "invalid slot_index";
  }

  if (typeof item.content !== "string") {
    return "invalid content";
  }
  if (
    item.content.length > MAX_NOTE_CONTENT_BYTES ||
    TEXT_ENCODER.encode(item.content).byteLength > MAX_NOTE_CONTENT_BYTES
  ) {
    return "content too large";
  }
  if (
    typeof item.content_hash !== "string" ||
    item.content_hash.trim().length === 0 ||
    item.content_hash.length > 128
  ) {
    return "invalid content_hash";
  }
  if (typeof item.stack_order !== "number" || !Number.isSafeInteger(item.stack_order)) {
    return "invalid stack_order";
  }
  if (
    typeof item.base_server_seq !== "number" ||
    !Number.isSafeInteger(item.base_server_seq) ||
    item.base_server_seq < 0
  ) {
    return "invalid base_server_seq";
  }
  if (!isValidTimestamp(item.created_at) || !isValidTimestamp(item.updated_at)) {
    return "invalid timestamps";
  }
  if (item.deleted_at !== null && item.deleted_at !== undefined && !isValidTimestamp(item.deleted_at)) {
    return "invalid deleted_at";
  }
  if (
    item.encryption !== undefined &&
    (typeof item.encryption !== "string" || item.encryption.length > 32)
  ) {
    return "invalid encryption";
  }
  return null;
}

async function handleSync(request: Request, env: Env, userId: string): Promise<Response> {
  let body: SyncRequest;
  try {
    const parsed = await request.json();
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return jsonResponse({ error: "invalid_json" }, 400);
    }
    body = parsed as SyncRequest;
  } catch {
    return jsonResponse({ error: "invalid_json" }, 400);
  }

  const deviceId =
    (typeof body.device_id === "string" && body.device_id.trim()) ||
    request.headers.get("X-RustNotes-Device-Id") ||
    "unknown-device";
  const cursor =
    typeof body.cursor === "number" && Number.isFinite(body.cursor) && body.cursor >= 0
      ? Math.floor(body.cursor)
      : 0;
  const limit = Math.min(
    MAX_PULL_LIMIT,
    Math.max(
      1,
      typeof body.limit === "number" && Number.isFinite(body.limit)
        ? Math.floor(body.limit)
        : DEFAULT_PULL_LIMIT
    )
  );
  const incoming = Array.isArray(body.changes) ? body.changes : [];
  if (incoming.length > MAX_PUSH_ITEMS) {
    return jsonResponse({ error: "too_many_changes" }, 400);
  }

  const nowIso = new Date().toISOString();
  const accepted: Array<{ id: string; server_seq: number }> = [];
  const rejected: Array<{ id: string; reason: string; server_record?: SyncWireRecord }> = [];
  const skipInPull = new Set<string>();

  for (const rawItem of incoming) {
    const validationErr = validatePushItem(rawItem);
    if (validationErr) {
      const id =
        rawItem && typeof rawItem === "object" && typeof (rawItem as { id?: unknown }).id === "string"
          ? (rawItem as { id: string }).id
          : "";
      rejected.push({ id, reason: validationErr });
      continue;
    }

    const item = rawItem as SyncPushItem;
    const encryption = item.encryption && item.encryption.length > 0 ? item.encryption : "none";

    const [, upsertResult, selectResult] = await env.DB.batch([
      env.DB.prepare(
        `INSERT INTO user_sync_state (user_id, last_seq, updated_at)
         VALUES (?1, 1, ?2)
         ON CONFLICT(user_id) DO UPDATE SET
           last_seq = user_sync_state.last_seq + 1,
           updated_at = excluded.updated_at`
      ).bind(userId, nowIso),
      env.DB.prepare(
        `INSERT INTO sync_notes (
           user_id, id, space, slot_index, status, content, content_hash,
           stack_order, created_at, updated_at, deleted_at, server_seq, last_device_id, encryption
         ) VALUES (
           ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11,
           (SELECT last_seq FROM user_sync_state WHERE user_id = ?1),
           ?12, ?13
         )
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
           encryption = excluded.encryption
         WHERE sync_notes.server_seq <= ?14
            OR sync_notes.last_device_id = excluded.last_device_id
            OR (sync_notes.content_hash = excluded.content_hash AND sync_notes.status = excluded.status)`
      ).bind(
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
        deviceId,
        encryption,
        item.base_server_seq
      ),
      env.DB.prepare(
        `SELECT id, space, slot_index, status, content, content_hash, stack_order,
                created_at, updated_at, deleted_at, server_seq, last_device_id, encryption
         FROM sync_notes
         WHERE user_id = ?1 AND id = ?2`
      ).bind(userId, item.id),
    ]);

    const currentRow = (selectResult.results as DbNoteRow[] | undefined)?.[0];
    if (!currentRow) {
      throw new Error(`sync_notes row missing after atomic upsert for ${item.id}`);
    }

    if ((upsertResult.meta?.changes ?? 0) > 0) {
      accepted.push({ id: item.id, server_seq: currentRow.server_seq });
    } else {
      rejected.push({
        id: item.id,
        reason: "conflict",
        server_record: rowToWire(currentRow),
      });
    }
    skipInPull.add(item.id);
  }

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

  return jsonResponse({
    server_time: nowIso,
    cursor: maxPageSeq,
    has_more: hasMore,
    accepted,
    rejected,
    changes,
  });
}

async function putImageWithKnownLength(
  bucket: R2Bucket,
  key: string,
  body: ReadableStream<Uint8Array>,
  declaredLength: number,
  contentType: string,
  filename: string
): Promise<Response> {
  let totalBytes = 0;
  let streamErrorCode: "image_too_large" | "content_length_mismatch" | null = null;

  const counter = new TransformStream<Uint8Array, Uint8Array>({
    transform(chunk, controller) {
      const prevBytes = totalBytes;
      totalBytes += chunk.byteLength;
      if (totalBytes > MAX_IMAGE_BYTES) {
        streamErrorCode = "image_too_large";
      } else if (totalBytes > declaredLength && streamErrorCode === null) {
        streamErrorCode = "content_length_mismatch";
      }
      if (totalBytes > declaredLength) {
        const overflowSliceLen = Math.max(1, declaredLength - prevBytes + 1);
        controller.enqueue(chunk.subarray(0, Math.min(chunk.byteLength, overflowSliceLen)));
        return;
      }
      controller.enqueue(chunk);
    },
  });

  const fixed = new FixedLengthStream(declaredLength);
  const ingestPromise = body.pipeTo(counter.writable);
  const forwardPromise = counter.readable.pipeTo(fixed.writable);
  const putPromise = bucket.put(key, fixed.readable, {
    httpMetadata: { contentType },
  });

  const [ingestOutcome, forwardOutcome, putOutcome] = await Promise.allSettled([
    ingestPromise,
    forwardPromise,
    putPromise,
  ]);
  if (
    ingestOutcome.status === "rejected" ||
    forwardOutcome.status === "rejected" ||
    putOutcome.status === "rejected"
  ) {
    if (streamErrorCode === "image_too_large" || totalBytes > MAX_IMAGE_BYTES) {
      return jsonResponse({ error: "image_too_large" }, 413);
    }
    if (totalBytes === 0) {
      return jsonResponse({ error: "empty_image" }, 400);
    }
    if (streamErrorCode === "content_length_mismatch" || totalBytes !== declaredLength) {
      return jsonResponse({ error: "content_length_mismatch" }, 400);
    }
    if (ingestOutcome.status === "rejected") {
      throw ingestOutcome.reason;
    }
    if (forwardOutcome.status === "rejected") {
      throw forwardOutcome.reason;
    }
    if (putOutcome.status === "rejected") {
      throw putOutcome.reason;
    }
  }

  return jsonResponse({ ok: true, filename, size: totalBytes }, 201);
}

async function putImageChunked(
  bucket: R2Bucket,
  key: string,
  body: ReadableStream<Uint8Array>,
  contentType: string,
  filename: string
): Promise<Response> {
  const chunks: Uint8Array[] = [];
  let totalBytes = 0;
  const reader = body.getReader();
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      if (!value || value.byteLength === 0) continue;
      totalBytes += value.byteLength;
      if (totalBytes > MAX_IMAGE_BYTES) {
        await reader.cancel();
        return jsonResponse({ error: "image_too_large" }, 413);
      }
      chunks.push(value);
    }
  } finally {
    reader.releaseLock();
  }

  if (totalBytes === 0) {
    return jsonResponse({ error: "empty_image" }, 400);
  }

  const fixed = new FixedLengthStream(totalBytes);
  const writer = fixed.writable.getWriter();
  const writePromise = (async () => {
    try {
      for (const chunk of chunks) {
        await writer.write(chunk);
      }
      await writer.close();
    } catch (err) {
      await writer.abort(err).catch(() => {});
      throw err;
    }
  })();
  const putPromise = bucket.put(key, fixed.readable, {
    httpMetadata: { contentType },
  });

  const [writeOutcome, putOutcome] = await Promise.allSettled([writePromise, putPromise]);
  if (writeOutcome.status === "rejected") {
    throw writeOutcome.reason;
  }
  if (putOutcome.status === "rejected") {
    throw putOutcome.reason;
  }

  return jsonResponse({ ok: true, filename, size: totalBytes }, 201);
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
  if (!isValidImageFilename(filename)) {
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
    let declaredLength: number | null = null;
    if (lenHeader !== null) {
      const trimmed = lenHeader.trim();
      if (!/^\d+$/.test(trimmed)) {
        return jsonResponse({ error: "invalid_content_length" }, 400);
      }
      const parsed = Number(trimmed);
      if (!Number.isSafeInteger(parsed)) {
        return jsonResponse({ error: "invalid_content_length" }, 400);
      }
      if (parsed === 0) {
        return jsonResponse({ error: "empty_image" }, 400);
      }
      if (parsed > MAX_IMAGE_BYTES) {
        return jsonResponse({ error: "image_too_large" }, 413);
      }
      declaredLength = parsed;
    }

    if (!request.body) {
      return jsonResponse({ error: "empty_image" }, 400);
    }

    const contentType = request.headers.get("Content-Type") || "application/octet-stream";
    if (declaredLength !== null) {
      return putImageWithKnownLength(
        env.IMAGES,
        key,
        request.body,
        declaredLength,
        contentType,
        filename
      );
    }
    return putImageChunked(env.IMAGES, key, request.body, contentType, filename);
  }

  return jsonResponse({ error: "method_not_allowed" }, 405);
}

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    let path = "";
    try {
      const url = new URL(request.url);
      path = url.pathname;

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
        await env.DB.prepare("SELECT 1").first();
        return jsonResponse({
          ok: true,
          version: PROTOCOL_VERSION,
          r2_enabled: Boolean(env.IMAGES),
          user_id: userId,
        });
      }

      if (path === "/v1/sync" && request.method === "POST") {
        return await handleSync(request, env, userId);
      }

      if (path.startsWith("/v1/images/")) {
        let filename: string;
        try {
          filename = decodeURIComponent(path.slice("/v1/images/".length));
        } catch {
          return jsonResponse({ error: "invalid_image_filename" }, 400);
        }
        return await handleImage(request, env, userId, filename);
      }

      return jsonResponse({ error: "not_found" }, 404);
    } catch (err) {
      console.error(
        JSON.stringify({
          level: "error",
          message: "unhandled_worker_error",
          method: request.method,
          path,
          error: err instanceof Error ? err.message : String(err),
        })
      );
      return jsonResponse({ error: "internal_error" }, 500);
    }
  },
} satisfies ExportedHandler<Env>;
