import {
  getSessionUser,
  handleCallback,
  handleLogin,
  handleLogout,
  isSameOriginRequest,
} from "./auth.js";

const MAX_POST_PATH_LENGTH = 256;
const MAX_COMMENT_LENGTH = 2000;
const COMMENT_COOLDOWN_MS = 10_000;

function json(data, status = 200) {
  return Response.json(data, {
    status,
    headers: { "Cache-Control": "no-store" },
  });
}

export function isValidPostPath(value) {
  if (typeof value !== "string") return false;
  if (value.length < 3 || value.length > MAX_POST_PATH_LENGTH) return false;
  if (!value.startsWith("/") || value.startsWith("//") || !value.endsWith("/")) return false;
  if (/[\x00-\x1f\x7f\\?#%]/.test(value)) return false;
  if (value.includes("//") || value.includes("/./") || value.includes("/../")) return false;
  return true;
}

async function isInteractiveLocalPost(postPath, url, env) {
  if (!env.ASSETS || typeof env.ASSETS.fetch !== "function") {
    return true;
  }
  const assetResponse = await env.ASSETS.fetch(new Request(new URL(postPath, url.origin), { method: "GET" }));
  if (!assetResponse.ok) return false;
  const contentType = assetResponse.headers.get("Content-Type") || "";
  if (!contentType.includes("text/html")) return false;
  const html = await assetResponse.text();
  return html.includes(`data-post-path="${postPath}"`);
}

async function readJsonBody(request) {
  try {
    const body = await request.json();
    return body && typeof body === "object" ? body : null;
  } catch {
    return null;
  }
}

async function handleGetInteractions(request, env, url) {
  if (!env.DB) return json({ error: "Database is not configured." }, 500);
  const postPath = url.searchParams.get("path");
  if (!isValidPostPath(postPath)) {
    return json({ error: "Invalid post path." }, 400);
  }

  const user = await getSessionUser(request, env);
  const countRow = await env.DB.prepare("SELECT COUNT(*) AS count FROM likes WHERE post_path = ?1")
    .bind(postPath)
    .first();

  let liked = false;
  if (user) {
    const likedRow = await env.DB.prepare("SELECT 1 AS liked FROM likes WHERE post_path = ?1 AND user_id = ?2")
      .bind(postPath, user.id)
      .first();
    liked = Boolean(likedRow);
  }

  const commentsResult = await env.DB.prepare(
    `SELECT c.id, u.handle AS author, c.body, c.created_at AS createdAt
     FROM comments c
     JOIN users u ON u.id = c.user_id
     WHERE c.post_path = ?1 AND c.deleted_at IS NULL
     ORDER BY c.created_at ASC, c.rowid ASC`,
  )
    .bind(postPath)
    .all();

  return json({
    postPath,
    likeCount: Number(countRow?.count ?? 0),
    liked,
    user: user ? { handle: user.handle, isAdmin: user.isAdmin } : null,
    comments: (commentsResult?.results || []).map((row) => ({
      id: row.id,
      author: row.author,
      body: row.body,
      createdAt: row.createdAt,
    })),
  });
}

async function handleToggleLike(request, env, url) {
  if (!env.DB) return json({ error: "Database is not configured." }, 500);
  if (!isSameOriginRequest(request, url.origin)) {
    return json({ error: "Cross-origin request rejected." }, 403);
  }
  const user = await getSessionUser(request, env);
  if (!user) return json({ error: "Sign in to like this post." }, 401);

  const payload = await readJsonBody(request);
  const postPath = payload?.path;
  if (!isValidPostPath(postPath)) {
    return json({ error: "Invalid post path." }, 400);
  }
  if (!(await isInteractiveLocalPost(postPath, url, env))) {
    return json({ error: "Post not found." }, 404);
  }

  const deleted = await env.DB.prepare("DELETE FROM likes WHERE post_path = ?1 AND user_id = ?2")
    .bind(postPath, user.id)
    .run();

  let liked;
  if ((deleted?.meta?.changes ?? 0) > 0) {
    liked = false;
  } else {
    await env.DB.prepare("INSERT OR IGNORE INTO likes (post_path, user_id) VALUES (?1, ?2)")
      .bind(postPath, user.id)
      .run();
    liked = true;
  }

  const countRow = await env.DB.prepare("SELECT COUNT(*) AS count FROM likes WHERE post_path = ?1")
    .bind(postPath)
    .first();

  return json({
    liked,
    likeCount: Number(countRow?.count ?? 0),
  });
}

async function handleCreateComment(request, env, url) {
  if (!env.DB) return json({ error: "Database is not configured." }, 500);
  if (!isSameOriginRequest(request, url.origin)) {
    return json({ error: "Cross-origin request rejected." }, 403);
  }
  const user = await getSessionUser(request, env);
  if (!user) return json({ error: "Sign in to post a comment." }, 401);

  const payload = await readJsonBody(request);
  const postPath = payload?.path;
  if (!isValidPostPath(postPath)) {
    return json({ error: "Invalid post path." }, 400);
  }
  if (typeof payload?.body !== "string") {
    return json({ error: "Comment must be 1 to 2000 characters." }, 400);
  }

  const body = payload.body.replace(/\r\n?/g, "\n").trim();
  if (body.length < 1 || body.length > MAX_COMMENT_LENGTH) {
    return json({ error: "Comment must be 1 to 2000 characters." }, 400);
  }
  if (!(await isInteractiveLocalPost(postPath, url, env))) {
    return json({ error: "Post not found." }, 404);
  }

  if (!user.isAdmin) {
    const recent = await env.DB.prepare(
      "SELECT created_at FROM comments WHERE user_id = ?1 ORDER BY created_at DESC LIMIT 1",
    )
      .bind(user.id)
      .first();
    if (recent?.created_at) {
      const elapsed = Date.now() - Date.parse(recent.created_at);
      if (Number.isFinite(elapsed) && elapsed >= 0 && elapsed < COMMENT_COOLDOWN_MS) {
        return json({ error: "Wait a few seconds before you post again." }, 429);
      }
    }
  }

  const id = crypto.randomUUID();
  const createdAt = new Date().toISOString();
  await env.DB.prepare(
    "INSERT INTO comments (id, post_path, user_id, body, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
  )
    .bind(id, postPath, user.id, body, createdAt)
    .run();

  return json(
    {
      comment: {
        id,
        author: user.handle,
        body,
        createdAt,
      },
    },
    201,
  );
}

async function handleDeleteComment(request, env, url, commentId) {
  if (!env.DB) return json({ error: "Database is not configured." }, 500);
  if (!isSameOriginRequest(request, url.origin)) {
    return json({ error: "Cross-origin request rejected." }, 403);
  }
  const user = await getSessionUser(request, env);
  if (!user) return json({ error: "Sign in required." }, 401);
  if (!user.isAdmin) return json({ error: "Admin access required." }, 403);
  if (!commentId || commentId.length > 64) {
    return json({ error: "Invalid comment ID." }, 400);
  }

  const result = await env.DB.prepare(
    "UPDATE comments SET deleted_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?1 AND deleted_at IS NULL",
  )
    .bind(commentId)
    .run();

  if ((result?.meta?.changes ?? 0) === 0) {
    return json({ error: "Comment not found." }, 404);
  }
  return json({ ok: true, id: commentId });
}

export function createWorker({ fetcher = fetch } = {}) {
  return {
    async fetch(request, env) {
      const url = new URL(request.url);
      const { pathname } = url;

      if (pathname === "/api/auth/login") {
        if (request.method !== "GET") return json({ error: "Method not allowed." }, 405);
        return handleLogin(request, env);
      }
      if (pathname === "/api/auth/callback") {
        if (request.method !== "GET") return json({ error: "Method not allowed." }, 405);
        return handleCallback(request, env, fetcher);
      }
      if (pathname === "/api/auth/logout") {
        if (request.method !== "POST") return json({ error: "Method not allowed." }, 405);
        return handleLogout(request);
      }
      if (pathname === "/api/posts/interactions") {
        if (request.method !== "GET") return json({ error: "Method not allowed." }, 405);
        return handleGetInteractions(request, env, url);
      }
      if (pathname === "/api/posts/like") {
        if (request.method !== "POST") return json({ error: "Method not allowed." }, 405);
        return handleToggleLike(request, env, url);
      }
      if (pathname === "/api/posts/comments") {
        if (request.method !== "POST") return json({ error: "Method not allowed." }, 405);
        return handleCreateComment(request, env, url);
      }

      const deleteMatch = pathname.match(/^\/api\/posts\/comments\/([^/]+)$/);
      if (deleteMatch) {
        if (request.method !== "DELETE") return json({ error: "Method not allowed." }, 405);
        return handleDeleteComment(request, env, url, decodeURIComponent(deleteMatch[1]));
      }

      if (pathname.startsWith("/api/")) {
        return json({ error: "Not found." }, 404);
      }

      if (env.ASSETS && typeof env.ASSETS.fetch === "function") {
        return env.ASSETS.fetch(request);
      }
      return new Response("Not found.", { status: 404 });
    },
  };
}

export default createWorker();
