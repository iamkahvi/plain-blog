import assert from "node:assert/strict";
import fs from "node:fs";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import { deriveHandle, isAdminEmail, sanitizeReturnTo } from "../worker/auth.js";
import { createWorker, isValidPostPath } from "../worker/index.js";

const migrationFiles = fs
  .readdirSync("migrations")
  .filter((name) => name.endsWith(".sql"))
  .sort();
const migrationSql = migrationFiles.map((name) => fs.readFileSync(`migrations/${name}`, "utf8")).join("\n");

function createTestD1() {
  const db = new DatabaseSync(":memory:");
  db.exec("PRAGMA foreign_keys = ON;");
  db.exec(migrationSql);

  function statement(sql, params = []) {
    const stmt = db.prepare(sql);
    return {
      bind(...nextParams) {
        return statement(sql, nextParams);
      },
      async first() {
        return stmt.get(...params) ?? null;
      },
      async all() {
        return { results: stmt.all(...params) };
      },
      async run() {
        const result = stmt.run(...params);
        return { meta: { changes: Number(result.changes || 0) } };
      },
    };
  }

  return {
    db,
    d1: {
      prepare(sql) {
        return statement(sql);
      },
    },
  };
}

function createAssets(pages) {
  return {
    async fetch(request) {
      const url = new URL(request.url);
      if (Object.hasOwn(pages, url.pathname)) {
        return new Response(pages[url.pathname], {
          status: 200,
          headers: { "Content-Type": "text/html; charset=utf-8" },
        });
      }
      return new Response("Not found", { status: 404 });
    },
  };
}

function extractCookie(response, name) {
  const cookies = response.headers.getSetCookie ? response.headers.getSetCookie() : [response.headers.get("Set-Cookie")].filter(Boolean);
  for (const raw of cookies) {
    const first = raw.split(";")[0];
    const index = first.indexOf("=");
    if (first.slice(0, index) === name) {
      return { raw, value: first.slice(index + 1) };
    }
  }
  return null;
}

function makeEnv({ d1, pages = { "/writing/first/": '<section id="post-interactions" data-post-path="/writing/first/"></section>', "/writing/substack-post/": "<article>Substack</article>" } } = {}) {
  return {
    DB: d1,
    ASSETS: createAssets(pages),
    GOOGLE_CLIENT_ID: "test-client-id.apps.googleusercontent.com",
    GOOGLE_CLIENT_SECRET: "test-client-secret",
    SESSION_SECRET: "0123456789abcdef0123456789abcdef",
    ADMIN_EMAIL: "admin@example.com",
  };
}

async function signInAs(worker, env, { sub, email, returnTo = "/writing/first/" }) {
  const loginReq = new Request(`https://kahvipatel.com/api/auth/login?returnTo=${encodeURIComponent(returnTo)}`);
  const loginRes = await worker.fetch(loginReq, env);
  assert.equal(loginRes.status, 302);
  const location = new URL(loginRes.headers.get("Location"));
  assert.equal(location.origin, "https://accounts.google.com");
  assert.equal(location.searchParams.get("scope"), "openid email");
  assert.equal(location.searchParams.get("code_challenge_method"), "S256");

  const oauthCookie = extractCookie(loginRes, "pb_oauth");
  assert.ok(oauthCookie);
  const state = location.searchParams.get("state");

  const idTokenPayload = Buffer.from(
    JSON.stringify({ iss: "https://accounts.google.com", aud: env.GOOGLE_CLIENT_ID, sub }),
  ).toString("base64url");

  const mockWorker = createWorker({
    fetcher: async (targetUrl, init) => {
      if (targetUrl === "https://oauth2.googleapis.com/token") {
        const body = new URLSearchParams(init.body);
        assert.equal(body.get("code"), "auth-code-123");
        assert.ok(body.get("code_verifier"));
        return Response.json({
          access_token: "google-access-token",
          id_token: `header.${idTokenPayload}.sig`,
        });
      }
      if (targetUrl === "https://openidconnect.googleapis.com/v1/userinfo") {
        assert.equal(init.headers.Authorization, "Bearer google-access-token");
        return Response.json({ sub, email, email_verified: true });
      }
      throw new Error(`Unexpected fetch to ${targetUrl}`);
    },
  });

  const cbReq = new Request(`https://kahvipatel.com/api/auth/callback?code=auth-code-123&state=${encodeURIComponent(state)}`, {
    headers: { Cookie: `pb_oauth=${oauthCookie.value}` },
  });
  const cbRes = await mockWorker.fetch(cbReq, env);
  assert.equal(cbRes.status, 302);
  assert.equal(cbRes.headers.get("Location"), `${returnTo}#post-interactions`);

  const sessionCookie = extractCookie(cbRes, "pb_session");
  assert.ok(sessionCookie);
  assert.match(sessionCookie.raw, /HttpOnly/);
  assert.match(sessionCookie.raw, /Secure/);
  assert.match(sessionCookie.raw, /SameSite=Lax/);
  return `pb_session=${sessionCookie.value}`;
}

test("helpers validate paths, return URLs, handles, and admin emails", () => {
  assert.equal(sanitizeReturnTo("/writing/first/?font=times"), "/writing/first/?font=times");
  assert.equal(sanitizeReturnTo("https://evil.example/"), "/");
  assert.equal(sanitizeReturnTo("//evil.example/"), "/");
  assert.equal(sanitizeReturnTo("/\\evil.example"), "/");

  assert.equal(deriveHandle("Alex.Smith@Example.com"), "Alex.Smith");
  assert.equal(deriveHandle("@example.com"), "@example.com");

  assert.equal(isAdminEmail("ADMIN@example.com", "admin@example.com, other@example.com"), true);
  assert.equal(isAdminEmail("reader@example.com", "admin@example.com"), false);

  assert.equal(isValidPostPath("/writing/first/"), true);
  assert.equal(isValidPostPath("/writing/../secret/"), false);
  assert.equal(isValidPostPath("writing/first/"), false);
});

test("OAuth callback rejects mismatched state", async () => {
  const { d1 } = createTestD1();
  const env = makeEnv({ d1 });
  const worker = createWorker();

  const loginRes = await worker.fetch(new Request("https://kahvipatel.com/api/auth/login?returnTo=/writing/first/"), env);
  const oauthCookie = extractCookie(loginRes, "pb_oauth");

  const cbRes = await worker.fetch(
    new Request("https://kahvipatel.com/api/auth/callback?code=abc&state=wrong-state", {
      headers: { Cookie: `pb_oauth=${oauthCookie.value}` },
    }),
    env,
  );
  assert.equal(cbRes.status, 400);
});

test("likes, comments, privacy, CSRF checks, and admin delete work end-to-end", async () => {
  const { d1, db } = createTestD1();
  const env = makeEnv({ d1 });
  const worker = createWorker();

  // Signed-out fetch returns empty counts and no user.
  const initialRes = await worker.fetch(
    new Request("https://kahvipatel.com/api/posts/interactions?path=%2Fwriting%2Ffirst%2F"),
    env,
  );
  assert.equal(initialRes.status, 200);
  const initialData = await initialRes.json();
  assert.deepEqual(initialData, {
    postPath: "/writing/first/",
    likeCount: 0,
    liked: false,
    user: null,
    comments: [],
  });

  // Signed-out write fails with 401.
  const unauthLike = await worker.fetch(
    new Request("https://kahvipatel.com/api/posts/like", {
      method: "POST",
      headers: { Origin: "https://kahvipatel.com", "Content-Type": "application/json" },
      body: JSON.stringify({ path: "/writing/first/" }),
    }),
    env,
  );
  assert.equal(unauthLike.status, 401);

  const readerCookie = await signInAs(worker, env, { sub: "google-reader-1", email: "reader.one@example.com" });
  const adminCookie = await signInAs(worker, env, { sub: "google-admin-1", email: "admin@example.com" });

  // Cross-origin POST is rejected.
  const csrfRes = await worker.fetch(
    new Request("https://kahvipatel.com/api/posts/like", {
      method: "POST",
      headers: {
        Origin: "https://attacker.example",
        Cookie: readerCookie,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ path: "/writing/first/" }),
    }),
    env,
  );
  assert.equal(csrfRes.status, 403);

  // Substack or nonexistent post cannot receive likes.
  const substackLike = await worker.fetch(
    new Request("https://kahvipatel.com/api/posts/like", {
      method: "POST",
      headers: {
        Origin: "https://kahvipatel.com",
        Cookie: readerCookie,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ path: "/writing/substack-post/" }),
    }),
    env,
  );
  assert.equal(substackLike.status, 404);

  // Reader likes post, then unlikes it, then likes again.
  const like1 = await worker.fetch(
    new Request("https://kahvipatel.com/api/posts/like", {
      method: "POST",
      headers: { Origin: "https://kahvipatel.com", Cookie: readerCookie, "Content-Type": "application/json" },
      body: JSON.stringify({ path: "/writing/first/" }),
    }),
    env,
  );
  assert.equal(like1.status, 200);
  assert.deepEqual(await like1.json(), { liked: true, likeCount: 1 });

  const like2 = await worker.fetch(
    new Request("https://kahvipatel.com/api/posts/like", {
      method: "POST",
      headers: { Origin: "https://kahvipatel.com", Cookie: readerCookie, "Content-Type": "application/json" },
      body: JSON.stringify({ path: "/writing/first/" }),
    }),
    env,
  );
  assert.deepEqual(await like2.json(), { liked: false, likeCount: 0 });

  await worker.fetch(
    new Request("https://kahvipatel.com/api/posts/like", {
      method: "POST",
      headers: { Origin: "https://kahvipatel.com", Cookie: readerCookie, "Content-Type": "application/json" },
      body: JSON.stringify({ path: "/writing/first/" }),
    }),
    env,
  );

  // Reader posts a comment.
  const commentRes = await worker.fetch(
    new Request("https://kahvipatel.com/api/posts/comments", {
      method: "POST",
      headers: { Origin: "https://kahvipatel.com", Cookie: readerCookie, "Content-Type": "application/json" },
      body: JSON.stringify({ path: "/writing/first/", body: "  Hello <b>world</b>  " }),
    }),
    env,
  );
  assert.equal(commentRes.status, 201);
  const { comment } = await commentRes.json();
  assert.equal(comment.author, "reader.one");
  assert.equal(comment.body, "Hello <b>world</b>");

  // Rapid second comment hits cooldown for non-admin.
  const rapidRes = await worker.fetch(
    new Request("https://kahvipatel.com/api/posts/comments", {
      method: "POST",
      headers: { Origin: "https://kahvipatel.com", Cookie: readerCookie, "Content-Type": "application/json" },
      body: JSON.stringify({ path: "/writing/first/", body: "Second message" }),
    }),
    env,
  );
  assert.equal(rapidRes.status, 429);

  // Admin posts a reply to the reader's comment.
  const replyRes = await worker.fetch(
    new Request("https://kahvipatel.com/api/posts/comments", {
      method: "POST",
      headers: { Origin: "https://kahvipatel.com", Cookie: adminCookie, "Content-Type": "application/json" },
      body: JSON.stringify({ path: "/writing/first/", parentId: comment.id, body: "Thanks for reading!" }),
    }),
    env,
  );
  assert.equal(replyRes.status, 201);
  const { comment: reply } = await replyRes.json();
  assert.equal(reply.parentId, comment.id);
  assert.equal(reply.likeCount, 0);
  assert.equal(reply.liked, false);

  // Nested reply to a reply is rejected.
  const nestedReplyRes = await worker.fetch(
    new Request("https://kahvipatel.com/api/posts/comments", {
      method: "POST",
      headers: { Origin: "https://kahvipatel.com", Cookie: adminCookie, "Content-Type": "application/json" },
      body: JSON.stringify({ path: "/writing/first/", parentId: reply.id, body: "Too deep" }),
    }),
    env,
  );
  assert.equal(nestedReplyRes.status, 400);

  // Reader toggles a comment like on and off, then likes again.
  const cLike1 = await worker.fetch(
    new Request(`https://kahvipatel.com/api/posts/comments/${reply.id}/like`, {
      method: "POST",
      headers: { Origin: "https://kahvipatel.com", Cookie: readerCookie },
    }),
    env,
  );
  assert.equal(cLike1.status, 200);
  assert.deepEqual(await cLike1.json(), { id: reply.id, liked: true, likeCount: 1 });

  const cLike2 = await worker.fetch(
    new Request(`https://kahvipatel.com/api/posts/comments/${reply.id}/like`, {
      method: "POST",
      headers: { Origin: "https://kahvipatel.com", Cookie: readerCookie },
    }),
    env,
  );
  assert.deepEqual(await cLike2.json(), { id: reply.id, liked: false, likeCount: 0 });

  await worker.fetch(
    new Request(`https://kahvipatel.com/api/posts/comments/${reply.id}/like`, {
      method: "POST",
      headers: { Origin: "https://kahvipatel.com", Cookie: readerCookie },
    }),
    env,
  );

  // Public response never leaks user email addresses and includes reply + comment like count.
  const publicRes = await worker.fetch(
    new Request("https://kahvipatel.com/api/posts/interactions?path=%2Fwriting%2Ffirst%2F"),
    env,
  );
  const publicText = await publicRes.text();
  assert.ok(!publicText.includes("reader.one@example.com"));
  assert.ok(!publicText.includes("admin@example.com"));
  const publicData = JSON.parse(publicText);
  assert.equal(publicData.likeCount, 1);
  assert.equal(publicData.comments.length, 2);
  assert.equal(publicData.comments[0].author, "reader.one");
  assert.equal(publicData.comments[1].parentId, comment.id);
  assert.equal(publicData.comments[1].likeCount, 1);
  assert.equal(publicData.comments[1].liked, false);

  // Reader cannot delete someone else's comment (admin's reply), but can delete their own comment.
  const otherReaderCookie = await signInAs(worker, env, { sub: "google-reader-2", email: "other@example.com" });
  const otherDelete = await worker.fetch(
    new Request(`https://kahvipatel.com/api/posts/comments/${comment.id}`, {
      method: "DELETE",
      headers: { Origin: "https://kahvipatel.com", Cookie: otherReaderCookie },
    }),
    env,
  );
  assert.equal(otherDelete.status, 403);

  // Reader sees canDelete=true on their own comment and false on admin's reply.
  const readerViewRes = await worker.fetch(
    new Request("https://kahvipatel.com/api/posts/interactions?path=%2Fwriting%2Ffirst%2F", {
      headers: { Cookie: readerCookie },
    }),
    env,
  );
  const readerView = await readerViewRes.json();
  assert.equal(readerView.comments[0].canDelete, true);
  assert.equal(readerView.comments[1].canDelete, false);

  // Other reader posts a comment and deletes their own comment.
  const ownCommentRes = await worker.fetch(
    new Request("https://kahvipatel.com/api/posts/comments", {
      method: "POST",
      headers: { Origin: "https://kahvipatel.com", Cookie: otherReaderCookie, "Content-Type": "application/json" },
      body: JSON.stringify({ path: "/writing/first/", body: "Self-deleted comment" }),
    }),
    env,
  );
  assert.equal(ownCommentRes.status, 201);
  const { comment: ownComment } = await ownCommentRes.json();
  assert.equal(ownComment.canDelete, true);

  const ownDelete = await worker.fetch(
    new Request(`https://kahvipatel.com/api/posts/comments/${ownComment.id}`, {
      method: "DELETE",
      headers: { Origin: "https://kahvipatel.com", Cookie: otherReaderCookie },
    }),
    env,
  );
  assert.equal(ownDelete.status, 200);

  // Admin deletes the parent comment, soft-deleting parent and child reply.
  const adminDelete = await worker.fetch(
    new Request(`https://kahvipatel.com/api/posts/comments/${comment.id}`, {
      method: "DELETE",
      headers: { Origin: "https://kahvipatel.com", Cookie: adminCookie },
    }),
    env,
  );
  assert.equal(adminDelete.status, 200);

  // Deleted parent and reply are hidden from API and soft-deleted in DB.
  const afterDeleteRes = await worker.fetch(
    new Request("https://kahvipatel.com/api/posts/interactions?path=%2Fwriting%2Ffirst%2F", {
      headers: { Cookie: adminCookie },
    }),
    env,
  );
  const afterDelete = await afterDeleteRes.json();
  assert.equal(afterDelete.user.isAdmin, true);
  assert.equal(afterDelete.comments.length, 0);

  const parentRow = db.prepare("SELECT deleted_at FROM comments WHERE id = ?").get(comment.id);
  const replyRow = db.prepare("SELECT deleted_at FROM comments WHERE id = ?").get(reply.id);
  assert.ok(parentRow.deleted_at);
  assert.ok(replyRow.deleted_at);

  // Logout clears session cookie.
  const logoutRes = await worker.fetch(
    new Request("https://kahvipatel.com/api/auth/logout", {
      method: "POST",
      headers: { Origin: "https://kahvipatel.com", Cookie: adminCookie },
    }),
    env,
  );
  assert.equal(logoutRes.status, 200);
  const cleared = extractCookie(logoutRes, "pb_session");
  assert.ok(cleared);
  assert.match(cleared.raw, /Max-Age=0/);
});
