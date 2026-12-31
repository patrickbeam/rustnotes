import { beforeEach, describe, expect, it, vi } from "vitest";
import { env, exports } from "cloudflare:workers";
import worker, { type Env } from "../src/index";

const baseEnv = env as unknown as Env;

const SINGLE_TOKEN = "test-single-user-token";
const ALICE_TOKEN = "alice-token";
const BOB_TOKEN = "bob-token";
const MAX_IMAGE_BYTES = 32 * 1024 * 1024;

function authHeaders(token = SINGLE_TOKEN, extra: Record<string, string> = {}): HeadersInit {
  return {
    Authorization: `Bearer ${token}`,
    ...extra,
  };
}

async function sha256Hex(input: string): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(input));
  return Array.from(new Uint8Array(digest))
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
}

function makeNote(overrides: Record<string, unknown> = {}) {
  const content = typeof overrides.content === "string" ? overrides.content : "hello world";
  return {
    id: "note-1",
    space: "ephemeral",
    slot_index: null,
    status: "active",
    content,
    content_hash: `hash-${content.slice(0, 16)}`,
    stack_order: 1,
    created_at: "2026-01-01T00:00:00.000Z",
    updated_at: "2026-01-01T00:00:00.000Z",
    deleted_at: null,
    base_server_seq: 0,
    encryption: "none",
    ...overrides,
  };
}

async function postSync(
  payload: unknown,
  token = SINGLE_TOKEN,
  customEnv?: Env
): Promise<Response> {
  const req = new Request("https://sync.example.test/v1/sync", {
    method: "POST",
    headers: authHeaders(token, { "Content-Type": "application/json" }),
    body: JSON.stringify(payload),
  });
  return customEnv ? worker.fetch(req, customEnv) : exports.default.fetch(req);
}

beforeEach(async () => {
  await baseEnv.DB.batch([
    baseEnv.DB.prepare("DELETE FROM sync_notes"),
    baseEnv.DB.prepare("DELETE FROM user_sync_state"),
    baseEnv.DB.prepare("DELETE FROM api_tokens"),
  ]);
  if (baseEnv.IMAGES) {
    const listed = await baseEnv.IMAGES.list();
    if (listed.objects.length > 0) {
      await baseEnv.IMAGES.delete(listed.objects.map((o) => o.key));
    }
  }
});

describe("auth and health", () => {
  it("serves root status without auth and rejects unauthorized requests with 401", async () => {
    const rootRes = await exports.default.fetch("https://sync.example.test/");
    expect(rootRes.status).toBe(200);
    expect(await rootRes.json()).toEqual({
      service: "rustnotes-sync",
      version: 1,
      status: "ok",
    });

    const noAuth = await exports.default.fetch("https://sync.example.test/v1/health");
    expect(noAuth.status).toBe(401);
    expect(await noAuth.json()).toEqual({ error: "unauthorized" });

    const badToken = await exports.default.fetch("https://sync.example.test/v1/health", {
      headers: authHeaders("wrong-token"),
    });
    expect(badToken.status).toBe(401);
  });

  it("authenticates SYNC_TOKEN, SYNC_USERS_JSON, and active vs revoked D1 api_tokens", async () => {
    const singleRes = await exports.default.fetch("https://sync.example.test/v1/health", {
      headers: authHeaders(SINGLE_TOKEN),
    });
    expect(singleRes.status).toBe(200);
    expect(await singleRes.json()).toMatchObject({
      ok: true,
      version: 1,
      r2_enabled: true,
      user_id: "default",
    });

    const aliceRes = await exports.default.fetch("https://sync.example.test/v1/health", {
      headers: authHeaders(ALICE_TOKEN),
    });
    expect(aliceRes.status).toBe(200);
    expect(await aliceRes.json()).toMatchObject({ ok: true, user_id: "alice" });

    const activeToken = "db-active-secret-token";
    const revokedToken = "db-revoked-secret-token";
    await baseEnv.DB.batch([
      baseEnv.DB.prepare(
        "INSERT INTO api_tokens (token_hash, user_id, label, created_at, revoked_at) VALUES (?1, ?2, ?3, ?4, NULL)"
      ).bind(await sha256Hex(activeToken), "carol", "laptop", "2026-01-01T00:00:00Z"),
      baseEnv.DB.prepare(
        "INSERT INTO api_tokens (token_hash, user_id, label, created_at, revoked_at) VALUES (?1, ?2, ?3, ?4, ?5)"
      ).bind(
        await sha256Hex(revokedToken),
        "dave",
        "old-laptop",
        "2026-01-01T00:00:00Z",
        "2026-01-02T00:00:00Z"
      ),
    ]);

    const carolRes = await exports.default.fetch("https://sync.example.test/v1/health", {
      headers: authHeaders(activeToken),
    });
    expect(carolRes.status).toBe(200);
    expect(await carolRes.json()).toMatchObject({ ok: true, user_id: "carol" });

    const daveRes = await exports.default.fetch("https://sync.example.test/v1/health", {
      headers: authHeaders(revokedToken),
    });
    expect(daveRes.status).toBe(401);
  });
});

describe("sync push/pull, pagination, and cursor monotonicity", () => {
  it("roundtrips notes across devices with pagination and isolates users", async () => {
    const pushRes = await postSync(
      {
        device_id: "dev-a",
        cursor: 0,
        changes: [
          makeNote({ id: "n1", content: "one", stack_order: 1 }),
          makeNote({ id: "n2", content: "two", stack_order: 2 }),
          makeNote({
            id: "n3",
            space: "slotted",
            slot_index: 2,
            content: "three",
            stack_order: 3,
          }),
        ],
      },
      ALICE_TOKEN
    );
    expect(pushRes.status).toBe(200);
    const pushBody = (await pushRes.json()) as {
      cursor: number;
      has_more: boolean;
      accepted: Array<{ id: string; server_seq: number }>;
      rejected: unknown[];
      changes: unknown[];
    };
    expect(pushBody.accepted).toHaveLength(3);
    expect(pushBody.accepted[0].server_seq).toBeLessThan(pushBody.accepted[1].server_seq);
    expect(pushBody.accepted[1].server_seq).toBeLessThan(pushBody.accepted[2].server_seq);
    expect(pushBody.rejected).toEqual([]);
    expect(pushBody.changes).toEqual([]);
    expect(pushBody.cursor).toBe(pushBody.accepted[2].server_seq);
    expect(pushBody.has_more).toBe(false);

    // Bob sees none of Alice's notes
    const bobRes = await postSync({ device_id: "bob-dev", cursor: 0, changes: [] }, BOB_TOKEN);
    const bobBody = (await bobRes.json()) as { cursor: number; changes: unknown[] };
    expect(bobBody.cursor).toBe(0);
    expect(bobBody.changes).toEqual([]);

    // Device B pulls Alice's notes in pages of 2
    const page1Res = await postSync(
      { device_id: "dev-b", cursor: 0, limit: 2, changes: [] },
      ALICE_TOKEN
    );
    const page1 = (await page1Res.json()) as {
      cursor: number;
      has_more: boolean;
      changes: Array<{ id: string; server_seq: number }>;
    };
    expect(page1.has_more).toBe(true);
    expect(page1.changes.map((c) => c.id)).toEqual(["n1", "n2"]);
    expect(page1.cursor).toBe(page1.changes[1].server_seq);

    const page2Res = await postSync(
      { device_id: "dev-b", cursor: page1.cursor, limit: 2, changes: [] },
      ALICE_TOKEN
    );
    const page2 = (await page2Res.json()) as {
      cursor: number;
      has_more: boolean;
      changes: Array<{ id: string; server_seq: number }>;
    };
    expect(page2.has_more).toBe(false);
    expect(page2.changes.map((c) => c.id)).toEqual(["n3"]);
    expect(page2.cursor).toBe(page2.changes[0].server_seq);
    expect(page2.cursor).toBeGreaterThan(page1.cursor);
  });

  it("derives cursor strictly from committed sync_notes rows even when user_sync_state advances ahead", async () => {
    const first = await postSync({
      device_id: "dev-a",
      cursor: 0,
      changes: [makeNote({ id: "n1", content: "v1" })],
    });
    const firstBody = (await first.json()) as { accepted: Array<{ server_seq: number }> };
    const seq1 = firstBody.accepted[0].server_seq;

    // Simulate user_sync_state.last_seq being ahead of committed rows (e.g., after a conflict or concurrent increment)
    await baseEnv.DB.prepare("UPDATE user_sync_state SET last_seq = ?1 WHERE user_id = 'default'")
      .bind(seq1 + 50)
      .run();

    const pullRes = await postSync({ device_id: "dev-b", cursor: 0, changes: [] });
    const pullBody = (await pullRes.json()) as { cursor: number; changes: Array<{ server_seq: number }> };
    expect(pullBody.changes).toHaveLength(1);
    expect(pullBody.cursor).toBe(seq1);
  });
});

describe("atomic conflict detection and idempotency", () => {
  it("rejects stale cross-device edits with server_record and allows same-device or matching-hash re-push", async () => {
    const firstRes = await postSync({
      device_id: "dev-a",
      cursor: 0,
      changes: [makeNote({ id: "doc-1", content: "from-a", content_hash: "h-a", base_server_seq: 0 })],
    });
    const first = (await firstRes.json()) as {
      accepted: Array<{ id: string; server_seq: number }>;
    };
    const seqA = first.accepted[0].server_seq;

    // Device B pushes conflicting change with stale base_server_seq: 0
    const conflictRes = await postSync({
      device_id: "dev-b",
      cursor: 0,
      changes: [makeNote({ id: "doc-1", content: "from-b", content_hash: "h-b", base_server_seq: 0 })],
    });
    const conflict = (await conflictRes.json()) as {
      accepted: unknown[];
      rejected: Array<{
        id: string;
        reason: string;
        server_record?: { id: string; content: string; server_seq: number };
      }>;
      changes: unknown[];
      cursor: number;
    };
    expect(conflict.accepted).toEqual([]);
    expect(conflict.rejected).toHaveLength(1);
    expect(conflict.rejected[0].id).toBe("doc-1");
    expect(conflict.rejected[0].reason).toBe("conflict");
    expect(conflict.rejected[0].server_record).toMatchObject({
      id: "doc-1",
      content: "from-a",
      server_seq: seqA,
    });
    // Cursor must not skip ahead past seqA even though user_sync_state incremented
    expect(conflict.cursor).toBe(seqA);

    // Same device (dev-a) re-pushing with stale base_server_seq succeeds
    const sameDeviceRes = await postSync({
      device_id: "dev-a",
      cursor: seqA,
      changes: [
        makeNote({ id: "doc-1", content: "from-a-v2", content_hash: "h-a2", base_server_seq: 0 }),
      ],
    });
    const sameDevice = (await sameDeviceRes.json()) as {
      accepted: Array<{ id: string; server_seq: number }>;
      rejected: unknown[];
    };
    expect(sameDevice.rejected).toEqual([]);
    expect(sameDevice.accepted).toHaveLength(1);
    const seqA2 = sameDevice.accepted[0].server_seq;
    expect(seqA2).toBeGreaterThan(seqA);

    // Device B pushing identical content_hash + status with stale base_server_seq is accepted idempotently
    const sameHashRes = await postSync({
      device_id: "dev-b",
      cursor: 0,
      changes: [
        makeNote({ id: "doc-1", content: "from-a-v2", content_hash: "h-a2", base_server_seq: 0 }),
      ],
    });
    const sameHash = (await sameHashRes.json()) as {
      accepted: Array<{ id: string; server_seq: number }>;
      rejected: unknown[];
    };
    expect(sameHash.rejected).toEqual([]);
    expect(sameHash.accepted).toHaveLength(1);
    const seqIdem = sameHash.accepted[0].server_seq;

    // Device A pushing with up-to-date base_server_seq succeeds
    const freshBaseRes = await postSync({
      device_id: "dev-a",
      cursor: seqIdem,
      changes: [
        makeNote({
          id: "doc-1",
          content: "from-a-v3",
          content_hash: "h-a3",
          base_server_seq: seqIdem,
        }),
      ],
    });
    const freshBase = (await freshBaseRes.json()) as {
      accepted: Array<{ id: string; server_seq: number }>;
      rejected: unknown[];
    };
    expect(freshBase.rejected).toEqual([]);
    expect(freshBase.accepted).toHaveLength(1);
  });
});

describe("input validation", () => {
  it("rejects batches exceeding MAX_PUSH_ITEMS (200) with 400 too_many_changes", async () => {
    const changes = Array.from({ length: 201 }, (_, i) => makeNote({ id: `n-${i}` }));
    const res = await postSync({ device_id: "dev-a", cursor: 0, changes });
    expect(res.status).toBe(400);
    expect(await res.json()).toEqual({ error: "too_many_changes" });
  });

  it("rejects malformed push item fields individually", async () => {
    const oversizedAscii = "x".repeat(1_000_001);
    // 400,000 euro signs = 400,000 UTF-16 code units, 1,200,000 UTF-8 bytes (> 1,000,000)
    const oversizedUtf8 = "\u20ac".repeat(400_000);

    const res = await postSync({
      device_id: "dev-a",
      cursor: 0,
      changes: [
        makeNote({ id: "bad-stack-float", stack_order: 1.5 }),
        makeNote({ id: "bad-stack-str", stack_order: "1" }),
        makeNote({ id: "bad-base-neg", base_server_seq: -1 }),
        makeNote({ id: "bad-base-float", base_server_seq: 0.5 }),
        makeNote({ id: "bad-created", created_at: "not-a-timestamp" }),
        makeNote({ id: "bad-updated", updated_at: "" }),
        makeNote({ id: "bad-deleted", deleted_at: "invalid-date" }),
        makeNote({ id: "bad-long-ts", created_at: `${" ".repeat(50)}2026-01-01T00:00:00Z` }),
        makeNote({ id: "bad-content-ascii", content: oversizedAscii }),
        makeNote({ id: "bad-content-utf8", content: oversizedUtf8 }),
        makeNote({ id: "bad-hash-empty", content_hash: "   " }),
        makeNote({ id: "bad-hash-long", content_hash: "a".repeat(129) }),
        makeNote({ id: "bad-enc-long", encryption: "e".repeat(33) }),
        makeNote({ id: "bad-ephemeral-slot", space: "ephemeral", slot_index: 0 }),
        makeNote({ id: "bad-slotted-range", space: "slotted", slot_index: 9 }),
        makeNote({ id: "bad-slotted-status", space: "slotted", slot_index: 1, status: "void" }),
        makeNote({ id: "good-note", content: "valid" }),
      ],
    });
    expect(res.status).toBe(200);
    const body = (await res.json()) as {
      accepted: Array<{ id: string }>;
      rejected: Array<{ id: string; reason: string }>;
    };
    expect(body.accepted.map((a) => a.id)).toEqual(["good-note"]);
    const reasons = Object.fromEntries(body.rejected.map((r) => [r.id, r.reason]));
    expect(reasons["bad-stack-float"]).toBe("invalid stack_order");
    expect(reasons["bad-stack-str"]).toBe("invalid stack_order");
    expect(reasons["bad-base-neg"]).toBe("invalid base_server_seq");
    expect(reasons["bad-base-float"]).toBe("invalid base_server_seq");
    expect(reasons["bad-created"]).toBe("invalid timestamps");
    expect(reasons["bad-updated"]).toBe("invalid timestamps");
    expect(reasons["bad-deleted"]).toBe("invalid deleted_at");
    expect(reasons["bad-long-ts"]).toBe("invalid timestamps");
    expect(reasons["bad-content-ascii"]).toBe("content too large");
    expect(reasons["bad-content-utf8"]).toBe("content too large");
    expect(reasons["bad-hash-empty"]).toBe("invalid content_hash");
    expect(reasons["bad-hash-long"]).toBe("invalid content_hash");
    expect(reasons["bad-enc-long"]).toBe("invalid encryption");
    expect(reasons["bad-ephemeral-slot"]).toBe("invalid slot_index");
    expect(reasons["bad-slotted-range"]).toBe("invalid slot_index");
    expect(reasons["bad-slotted-status"]).toBe("slotted notes must remain active");
  });
});

describe("images PUT/HEAD/GET streaming and validation", () => {
  it("uploads, heads, and downloads arbitrary valid filenames including percent-encoded spaces", async () => {
    const payload = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 1, 2, 3, 4]);
    const names = ["diagram.png", "My Diagram (1).PNG"];

    for (const name of names) {
      const encoded = encodeURIComponent(name);
      const putRes = await exports.default.fetch(`https://sync.example.test/v1/images/${encoded}`, {
        method: "PUT",
        headers: authHeaders(SINGLE_TOKEN, {
          "Content-Type": "image/png",
          "Content-Length": String(payload.byteLength),
        }),
        body: payload,
      });
      expect(putRes.status).toBe(201);
      expect(await putRes.json()).toEqual({
        ok: true,
        filename: name,
        size: payload.byteLength,
      });

      const headRes = await exports.default.fetch(`https://sync.example.test/v1/images/${encoded}`, {
        method: "HEAD",
        headers: authHeaders(),
      });
      expect(headRes.status).toBe(200);
      expect(headRes.headers.get("Content-Length")).toBe(String(payload.byteLength));
      expect(headRes.headers.get("Content-Type")).toBe("image/png");

      const getRes = await exports.default.fetch(`https://sync.example.test/v1/images/${encoded}`, {
        method: "GET",
        headers: authHeaders(),
      });
      expect(getRes.status).toBe(200);
      const got = new Uint8Array(await getRes.arrayBuffer());
      expect(got).toEqual(payload);
    }
  });

  it("streams chunked uploads without Content-Length cleanly into R2", async () => {
    const chunks = [new Uint8Array([1, 2, 3, 4]), new Uint8Array([5, 6, 7])];
    const stream = new ReadableStream<Uint8Array>({
      start(controller) {
        for (const chunk of chunks) {
          controller.enqueue(chunk);
        }
        controller.close();
      },
    });

    const req = new Request("https://sync.example.test/v1/images/chunked-upload.webp", {
      method: "PUT",
      headers: authHeaders(SINGLE_TOKEN, { "Content-Type": "image/webp" }),
      body: stream,
    });
    const putRes = await worker.fetch(req, baseEnv);
    expect(putRes.status).toBe(201);
    expect(await putRes.json()).toEqual({
      ok: true,
      filename: "chunked-upload.webp",
      size: 7,
    });

    const getRes = await exports.default.fetch(
      "https://sync.example.test/v1/images/chunked-upload.webp",
      { headers: authHeaders() }
    );
    expect(getRes.status).toBe(200);
    expect(new Uint8Array(await getRes.arrayBuffer())).toEqual(new Uint8Array([1, 2, 3, 4, 5, 6, 7]));
  });

  it("rejects malformed URI escapes and unsafe image filenames with 400", async () => {
    const badRawPaths = [
      "/v1/images/%ZZ.png",
      "/v1/images/..%2Fsecret.png",
      "/v1/images/foo..bar.png",
      "/v1/images/.hidden.png",
      "/v1/images/sub/dir.png",
      "/v1/images/notes.txt",
      `/v1/images/${"a".repeat(252)}.png`,
    ];

    for (const rawPath of badRawPaths) {
      const res = await exports.default.fetch(`https://sync.example.test${rawPath}`, {
        method: "GET",
        headers: authHeaders(),
      });
      expect(res.status, `expected 400 for ${rawPath}`).toBe(400);
      expect(await res.json()).toEqual({ error: "invalid_image_filename" });
    }
  });

  it("rejects empty bodies and invalid Content-Length headers with 400", async () => {
    const invalidLen = await worker.fetch(
      new Request("https://sync.example.test/v1/images/test.png", {
        method: "PUT",
        headers: authHeaders(SINGLE_TOKEN, { "Content-Length": "-5" }),
        body: new Uint8Array([1, 2]),
      }),
      baseEnv
    );
    expect(invalidLen.status).toBe(400);
    expect(await invalidLen.json()).toEqual({ error: "invalid_content_length" });

    const zeroLen = await worker.fetch(
      new Request("https://sync.example.test/v1/images/test.png", {
        method: "PUT",
        headers: authHeaders(SINGLE_TOKEN, { "Content-Length": "0" }),
      }),
      baseEnv
    );
    expect(zeroLen.status).toBe(400);
    expect(await zeroLen.json()).toEqual({ error: "empty_image" });

    const noBody = await worker.fetch(
      new Request("https://sync.example.test/v1/images/test.png", {
        method: "PUT",
        headers: authHeaders(),
      }),
      baseEnv
    );
    expect(noBody.status).toBe(400);
    expect(await noBody.json()).toEqual({ error: "empty_image" });

    const emptyChunked = await worker.fetch(
      new Request("https://sync.example.test/v1/images/test.png", {
        method: "PUT",
        headers: authHeaders(),
        body: new ReadableStream({
          start(controller) {
            controller.close();
          },
        }),
      }),
      baseEnv
    );
    expect(emptyChunked.status).toBe(400);
    expect(await emptyChunked.json()).toEqual({ error: "empty_image" });

    const mismatchStream = new ReadableStream<Uint8Array>({
      start(controller) {
        controller.enqueue(new Uint8Array([1, 2, 3]));
        controller.close();
      },
    });
    const mismatchRes = await worker.fetch(
      new Request("https://sync.example.test/v1/images/mismatch.png", {
        method: "PUT",
        headers: authHeaders(SINGLE_TOKEN, { "Content-Length": "10" }),
        body: mismatchStream,
      }),
      baseEnv
    );
    expect(mismatchRes.status).toBe(400);
    expect(await mismatchRes.json()).toEqual({ error: "content_length_mismatch" });
    expect(await baseEnv.IMAGES?.head("default/mismatch.png")).toBeNull();

    const overflowStream = new ReadableStream<Uint8Array>({
      start(controller) {
        controller.enqueue(new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8, 9, 10]));
        controller.close();
      },
    });
    const overflowRes = await worker.fetch(
      new Request("https://sync.example.test/v1/images/overflow.png", {
        method: "PUT",
        headers: authHeaders(SINGLE_TOKEN, { "Content-Length": "5" }),
        body: overflowStream,
      }),
      baseEnv
    );
    expect(overflowRes.status).toBe(400);
    expect(await overflowRes.json()).toEqual({ error: "content_length_mismatch" });
    expect(await baseEnv.IMAGES?.head("default/overflow.png")).toBeNull();
  });

  it("rejects oversized uploads with 413 both with Content-Length and chunked without Content-Length", async () => {
    const declaredTooLarge = await worker.fetch(
      new Request("https://sync.example.test/v1/images/huge.png", {
        method: "PUT",
        headers: authHeaders(SINGLE_TOKEN, { "Content-Length": String(MAX_IMAGE_BYTES + 1) }),
        body: new Uint8Array([1]),
      }),
      baseEnv
    );
    expect(declaredTooLarge.status).toBe(413);
    expect(await declaredTooLarge.json()).toEqual({ error: "image_too_large" });

    // Chunked stream without Content-Length: 1 MiB chunks up to 64 MiB — must abort at 33 chunks
    const oneMiB = new Uint8Array(1024 * 1024);
    let pulled = 0;
    let cancelled = false;
    const oversizedStream = new ReadableStream<Uint8Array>({
      pull(controller) {
        if (pulled >= 64) {
          controller.close();
          return;
        }
        pulled += 1;
        controller.enqueue(oneMiB);
      },
      cancel() {
        cancelled = true;
      },
    });

    const chunkedTooLarge = await worker.fetch(
      new Request("https://sync.example.test/v1/images/huge-chunked.png", {
        method: "PUT",
        headers: authHeaders(SINGLE_TOKEN, { "Content-Type": "image/png" }),
        body: oversizedStream,
      }),
      baseEnv
    );
    expect(chunkedTooLarge.status).toBe(413);
    expect(await chunkedTooLarge.json()).toEqual({ error: "image_too_large" });
    expect(cancelled).toBe(true);
    expect(pulled).toBeLessThanOrEqual(33);
    expect(await baseEnv.IMAGES?.head("default/huge-chunked.png")).toBeNull();
  });

  it("returns 501 when R2 IMAGES binding is not configured", async () => {
    const noR2Env: Env = { ...baseEnv, IMAGES: undefined };
    const res = await worker.fetch(
      new Request("https://sync.example.test/v1/images/diagram.png", {
        method: "GET",
        headers: authHeaders(),
      }),
      noR2Env
    );
    expect(res.status).toBe(501);
    expect(await res.json()).toEqual({ error: "r2_disabled" });
  });
});

describe("top-level error handling", () => {
  it("logs structured JSON and returns 500 internal_error when an unexpected exception occurs", async () => {
    const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      const brokenDb = {
        prepare() {
          throw new Error("d1_simulated_failure");
        },
      } as unknown as D1Database;

      const res = await worker.fetch(
        new Request("https://sync.example.test/v1/health", {
          method: "GET",
          headers: authHeaders(),
        }),
        { ...baseEnv, DB: brokenDb }
      );

      expect(res.status).toBe(500);
      expect(await res.json()).toEqual({ error: "internal_error" });
      expect(errorSpy).toHaveBeenCalledTimes(1);
      const logged = JSON.parse(String(errorSpy.mock.calls[0][0])) as Record<string, unknown>;
      expect(logged).toMatchObject({
        level: "error",
        message: "unhandled_worker_error",
        method: "GET",
        path: "/v1/health",
        error: "d1_simulated_failure",
      });
    } finally {
      errorSpy.mockRestore();
    }
  });
});
