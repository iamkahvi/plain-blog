import assert from "node:assert/strict";
import test from "node:test";
import { formatCommentDate, initInteractions, likeLabel } from "../public/interactions.js";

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

test("formatters render lowercase dates and like labels", () => {
  assert.equal(formatCommentDate("2026-12-09T07:30:00.000Z"), "december 9, 2026");
  assert.equal(likeLabel(0, false), "♡ 0 likes");
  assert.equal(likeLabel(1, true), "♥ 1 like");
  assert.equal(likeLabel(4, true), "♥ 4 likes");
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

  const likeButton = root.findAll((node) => node.className === "like-button")[0];
  assert.equal(likeButton.textContent, "♡ 2 likes");
  await likeButton.dispatch("click");
  assert.deepEqual(assigned, ["/api/auth/login?returnTo=%2Fwriting%2Ffirst%2F"]);

  const bodies = root.findAll((node) => node.className === "comment-body");
  assert.equal(bodies.length, 1);
  assert.equal(bodies[0].textContent, "<script>alert(1)</script>");
  assert.equal(root.findAll((node) => node.tagName === "form").length, 0);
});

test("signed-in admin can like, post a comment, and delete with confirmation", async () => {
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
        return Response.json(
          {
            comment: {
              id: "c-new",
              author: "iamkahvi",
              body: "First comment",
              createdAt: "2026-12-09T08:00:00.000Z",
            },
          },
          { status: 201 },
        );
      }
      if (url === "/api/posts/comments/c-new" && options.method === "DELETE") {
        return Response.json({ ok: true, id: "c-new" });
      }
      throw new Error(`Unexpected request ${url}`);
    },
  });
  assert.equal(ok, true);

  // Toggle like.
  const likeButton = root.findAll((node) => node.className === "like-button")[0];
  await likeButton.dispatch("click");
  assert.equal(root.findAll((node) => node.className === "like-button")[0].textContent, "♥ 1 like");

  // Submit comment.
  const textarea = root.findAll((node) => node.tagName === "textarea")[0];
  await textarea.dispatch("input", { target: { value: "First comment" } });
  const form = root.findAll((node) => node.tagName === "form")[0];
  await form.dispatch("submit", { preventDefault() {} });
  assert.equal(root.findAll((node) => node.className === "comment-item").length, 1);

  // Two-step admin delete.
  const deleteButton = root.findAll((node) => node.className.includes("comment-delete"))[0];
  assert.equal(deleteButton.textContent, "delete");
  await deleteButton.dispatch("click");

  const confirmButton = root.findAll((node) => node.className.includes("comment-delete"))[0];
  assert.equal(confirmButton.textContent, "confirm delete");
  await confirmButton.dispatch("click");

  assert.equal(root.findAll((node) => node.className === "comment-item").length, 0);
  assert.ok(calls.some((call) => call.url === "/api/posts/comments/c-new" && call.method === "DELETE"));
});
