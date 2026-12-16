import assert from "node:assert/strict";
import test from "node:test";
import { commentCountLabel, formatCommentDate, initInteractions, likeLabel } from "../public/interactions.js";

class FakeNode {
  constructor(tagName) {
    this.tagName = tagName;
    this.attributes = new Map();
    this.children = [];
    this.listeners = new Map();
    this.className = "";
    this.hidden = false;
    this.value = "";
    this._text = "";
  }

  get firstChild() {
    return this.children[0] || null;
  }

  set textContent(value) {
    this._text = String(value);
    this.children = [];
  }

  get textContent() {
    if (this.children.length === 0) return this._text;
    return this.children.map((child) => child.textContent).join("");
  }

  setAttribute(name, value) {
    this.attributes.set(name, String(value));
  }

  getAttribute(name) {
    return this.attributes.has(name) ? this.attributes.get(name) : null;
  }

  appendChild(child) {
    this.children.push(child);
    return child;
  }

  removeChild(child) {
    const index = this.children.indexOf(child);
    if (index >= 0) this.children.splice(index, 1);
  }

  addEventListener(type, fn) {
    if (!this.listeners.has(type)) this.listeners.set(type, []);
    this.listeners.get(type).push(fn);
  }

  async dispatch(type, event = {}) {
    const handlers = this.listeners.get(type) || [];
    for (const fn of handlers) {
      await fn(event);
    }
  }

  findAll(predicate, results = []) {
    if (predicate(this)) results.push(this);
    for (const child of this.children) {
      child.findAll(predicate, results);
    }
    return results;
  }
}

function createFakeDom(postPath = "/writing/first/") {
  const root = new FakeNode("section");
  root.setAttribute("id", "post-interactions");
  root.setAttribute("data-post-path", postPath);
  root.hidden = true;

  const assigned = [];
  const document = {
    readyState: "complete",
    getElementById(id) {
      return id === "post-interactions" ? root : null;
    },
    createElement(tag) {
      return new FakeNode(tag);
    },
    createElementNS(_ns, tag) {
      return new FakeNode(tag);
    },
    createTextNode(text) {
      const node = new FakeNode("#text");
      node.textContent = text;
      return node;
    },
  };
  const window = {
    location: {
      pathname: postPath,
      search: "",
      assign(url) {
        assigned.push(url);
      },
    },
  };
  return { root, document, window, assigned };
}

test("formatters render short dates and interaction labels", () => {
  const now = new Date("2026-12-10T00:00:00.000Z");
  assert.equal(formatCommentDate("2026-12-09T07:30:00.000Z", now), "dec 9");
  assert.equal(formatCommentDate("2025-12-09T07:30:00.000Z", now), "dec 9, 2025");
  assert.equal(likeLabel(0), "0 likes");
  assert.equal(likeLabel(1), "1 like");
  assert.equal(likeLabel(4), "4 likes");
  assert.equal(commentCountLabel(0), "0 comments");
  assert.equal(commentCountLabel(1), "1 comment");
  assert.equal(commentCountLabel(3), "3 comments");
});

test("section stays hidden when API is unavailable", async () => {
  const { root, document, window } = createFakeDom();
  const ok = await initInteractions({
    document,
    window,
    fetch: async () => new Response("Not found", { status: 404 }),
  });
  assert.equal(ok, false);
  assert.equal(root.hidden, true);
});

test("signed-out visitor sees counts and clicking like redirects to Google sign-in", async () => {
  const { root, document, window, assigned } = createFakeDom("/writing/first/");
  const ok = await initInteractions({
    document,
    window,
    fetch: async () =>
      Response.json({
        postPath: "/writing/first/",
        likeCount: 2,
        liked: false,
        user: null,
        comments: [
          { id: "c1", author: "alex", body: "<script>alert(1)</script>", createdAt: "2026-12-09T07:30:00.000Z" },
        ],
      }),
  });
  assert.equal(ok, true);
  assert.equal(root.hidden, false);

  const likeButton = root.findAll((node) => node.className.includes("like-button"))[0];
  assert.equal(likeButton.textContent, "♡2");
  assert.equal(likeButton.getAttribute("aria-label"), "2 likes, like this post");
  const commentPill = root.findAll((node) => node.className.includes("comment-count-pill"))[0];
  assert.equal(commentPill.textContent, "1");
  assert.equal(commentPill.getAttribute("aria-label"), "1 comment");
  assert.equal(root.findAll((node) => node.className === "interactions-auth").length, 0);
  const signInNote = root.findAll((node) => node.className === "comment-signin-note")[0];
  assert.equal(signInNote.textContent, "sign in to like and comment");
  const bylines = root.findAll((node) => node.className === "comment-byline");
  assert.equal(bylines.length, 1);
  assert.match(bylines[0].textContent, /^alex · dec 9/);
  await likeButton.dispatch("click");
  assert.deepEqual(assigned, ["/api/auth/login?returnTo=%2Fwriting%2Ffirst%2F"]);

  const bodies = root.findAll((node) => node.className === "comment-body");
  assert.equal(bodies.length, 1);
  assert.equal(bodies[0].textContent, "<script>alert(1)</script>");
  assert.equal(root.findAll((node) => node.tagName === "form").length, 0);
});

test("signed-in admin can like posts/comments, post replies, and cascade-delete", async () => {
  const { root, document, window } = createFakeDom("/writing/first/");
  const calls = [];
  const ok = await initInteractions({
    document,
    window,
    fetch: async (url, options = {}) => {
      calls.push({ url, method: options.method || "GET", body: options.body });
      if (url.startsWith("/api/posts/interactions")) {
        return Response.json({
          postPath: "/writing/first/",
          likeCount: 0,
          liked: false,
          user: { handle: "iamkahvi", isAdmin: true },
          comments: [],
        });
      }
      if (url === "/api/posts/like") {
        return Response.json({ liked: true, likeCount: 1 });
      }
      if (url === "/api/posts/comments") {
        const parsed = JSON.parse(options.body);
        if (parsed.parentId) {
          return Response.json(
            {
              comment: {
                id: "c-reply",
                parentId: parsed.parentId,
                author: "iamkahvi",
                body: parsed.body,
                createdAt: "2026-12-09T08:05:00.000Z",
                likeCount: 0,
                liked: false,
                canDelete: true,
              },
            },
            { status: 201 },
          );
        }
        return Response.json(
          {
            comment: {
              id: "c-new",
              parentId: null,
              author: "iamkahvi",
              body: parsed.body,
              createdAt: "2026-12-09T08:00:00.000Z",
              likeCount: 0,
              liked: false,
              canDelete: true,
            },
          },
          { status: 201 },
        );
      }
      if (url === "/api/posts/comments/c-new/like" && options.method === "POST") {
        return Response.json({ id: "c-new", liked: true, likeCount: 1 });
      }
      if (url === "/api/posts/comments/c-new" && options.method === "DELETE") {
        return Response.json({ ok: true, id: "c-new" });
      }
      throw new Error(`Unexpected request ${url}`);
    },
  });
  assert.equal(ok, true);

  // Toggle post like.
  const likeButton = root.findAll((node) => node.className.includes("like-button"))[0];
  await likeButton.dispatch("click");
  assert.equal(root.findAll((node) => node.className.includes("like-button"))[0].textContent, "♥1");

  // Submit top-level comment.
  const textarea = root.findAll((node) => node.tagName === "textarea")[0];
  await textarea.dispatch("input", { target: { value: "First comment" } });
  const form = root.findAll((node) => node.tagName === "form")[0];
  await form.dispatch("submit", { preventDefault() {} });
  assert.equal(root.findAll((node) => node.className === "comment-item").length, 1);

  // Like the comment.
  const commentLikeBtn = root.findAll((node) => node.className.includes("comment-like-button"))[0];
  assert.equal(commentLikeBtn.textContent, "♡0");
  await commentLikeBtn.dispatch("click");
  assert.equal(root.findAll((node) => node.className.includes("comment-like-button"))[0].textContent, "♥1");

  // Open inline reply form and post a reply.
  const replyButton = root.findAll((node) => node.className.includes("comment-reply-button"))[0];
  assert.equal(replyButton.textContent, "0");
  await replyButton.dispatch("click");
  const replyForm = root.findAll((node) => node.className.includes("reply-form"))[0];
  const replyTextarea = replyForm.findAll((node) => node.tagName === "textarea")[0];
  await replyTextarea.dispatch("input", { target: { value: "A reply" } });
  await replyForm.dispatch("submit", { preventDefault() {} });

  const replyItems = root.findAll((node) => node.className === "comment-reply-item");
  assert.equal(replyItems.length, 1);
  assert.equal(root.findAll((node) => node.className.includes("comment-reply-button"))[0].textContent, "1");
  // Replies do not render a reply button (1-level limit).
  assert.equal(replyItems[0].findAll((node) => node.className.includes("comment-reply-button")).length, 0);

  // Two-step admin delete on parent removes both parent and child reply.
  const deleteButton = root.findAll((node) => node.className.includes("comment-delete"))[0];
  assert.equal(deleteButton.textContent, "delete");
  await deleteButton.dispatch("click");

  const confirmButton = root.findAll((node) => node.className.includes("comment-delete"))[0];
  assert.equal(confirmButton.textContent, "confirm delete");
  await confirmButton.dispatch("click");

  assert.equal(root.findAll((node) => node.className === "comment-item").length, 0);
  assert.equal(root.findAll((node) => node.className === "comment-reply-item").length, 0);
  assert.ok(calls.some((call) => call.url === "/api/posts/comments/c-new" && call.method === "DELETE"));
});
