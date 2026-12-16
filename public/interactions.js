const MONTHS = [
  "jan", "feb", "mar", "apr", "may", "jun",
  "jul", "aug", "sep", "oct", "nov", "dec",
];

export function formatCommentDate(iso, now = new Date()) {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return "";
  const base = `${MONTHS[date.getUTCMonth()]} ${date.getUTCDate()}`;
  return date.getUTCFullYear() === now.getUTCFullYear()
    ? base
    : `${base}, ${date.getUTCFullYear()}`;
}

export function likeLabel(count) {
  return `${count} ${count === 1 ? "like" : "likes"}`;
}

export function commentCountLabel(count) {
  return `${count} ${count === 1 ? "comment" : "comments"}`;
}

export function replyCountLabel(count) {
  return `${count} ${count === 1 ? "reply" : "replies"}`;
}

const SVG_NS = "http://www.w3.org/2000/svg";

function commentIcon(document) {
  const create = (tag, attrs) => {
    const node = document.createElementNS ? document.createElementNS(SVG_NS, tag) : document.createElement(tag);
    for (const [key, value] of Object.entries(attrs)) {
      node.setAttribute(key, value);
    }
    return node;
  };
  const svg = create("svg", {
    class: "comment-icon",
    viewBox: "0 0 24 24",
    "aria-hidden": "true",
  });
  svg.appendChild(
    create("path", {
      d: "M21 11.5a8.38 8.38 0 0 1-.9 3.8 8.5 8.5 0 0 1-7.6 4.7 8.38 8.38 0 0 1-3.8-.9L3 21l1.9-5.7a8.38 8.38 0 0 1-.9-3.8 8.5 8.5 0 0 1 4.7-7.6 8.38 8.38 0 0 1 3.8-.9h.5a8.48 8.48 0 0 1 8 8v.5z",
    }),
  );
  return svg;
}

function loginHref(location) {
  const returnTo = `${location.pathname || "/"}${location.search || ""}`;
  return `/api/auth/login?returnTo=${encodeURIComponent(returnTo)}`;
}

function el(document, tag, props = {}, children = []) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(props)) {
    if (value === undefined || value === null) continue;
    if (key === "className") {
      node.className = value;
    } else if (key === "textContent") {
      node.textContent = value;
    } else if (key.startsWith("on") && typeof value === "function") {
      node.addEventListener(key.slice(2).toLowerCase(), value);
    } else {
      node.setAttribute(key, String(value));
    }
  }
  for (const child of children) {
    if (child === null || child === undefined || child === false) continue;
    node.appendChild(typeof child === "string" ? document.createTextNode(child) : child);
  }
  return node;
}

function normalizeComment(comment) {
  return {
    id: comment.id,
    parentId: comment.parentId ?? null,
    author: comment.author,
    body: comment.body,
    createdAt: comment.createdAt,
    likeCount: Number(comment.likeCount || 0),
    liked: Boolean(comment.liked),
    canDelete: Boolean(comment.canDelete),
  };
}

export async function initInteractions({
  document = globalThis.document,
  window = globalThis.window,
  fetch = globalThis.fetch,
} = {}) {
  if (!document || !window || typeof fetch !== "function") return false;
  const root = document.getElementById("post-interactions");
  if (!root) return false;
  const postPath = root.getAttribute("data-post-path");
  if (!postPath) return false;

  let initial;
  try {
    const response = await fetch(`/api/posts/interactions?path=${encodeURIComponent(postPath)}`, {
      credentials: "same-origin",
      cache: "no-store",
    });
    if (!response.ok) return false;
    initial = await response.json();
  } catch {
    return false;
  }

  const state = {
    likeCount: Number(initial.likeCount || 0),
    liked: Boolean(initial.liked),
    user: initial.user || null,
    comments: Array.isArray(initial.comments) ? initial.comments.map(normalizeComment) : [],
    status: "",
    draft: "",
    replyToId: null,
    replyDraft: "",
    pendingLike: false,
    pendingComment: false,
    pendingReply: false,
    pendingCommentLikeId: null,
    confirmDeleteId: null,
    pendingDeleteId: null,
  };

  async function onToggleLike() {
    if (!state.user) {
      window.location.assign(loginHref(window.location));
      return;
    }
    if (state.pendingLike) return;
    state.pendingLike = true;
    state.status = "";
    render();
    try {
      const response = await fetch("/api/posts/like", {
        method: "POST",
        credentials: "same-origin",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ path: postPath }),
      });
      const data = await response.json().catch(() => ({}));
      if (response.status === 401) {
        state.user = null;
        state.status = "Sign in with Google to like this post.";
      } else if (!response.ok) {
        state.status = data.error || "Could not update like.";
      } else {
        state.liked = Boolean(data.liked);
        state.likeCount = Number(data.likeCount || 0);
      }
    } catch {
      state.status = "Could not update like.";
    } finally {
      state.pendingLike = false;
      render();
    }
  }

  async function onToggleCommentLike(commentId) {
    if (!state.user) {
      window.location.assign(loginHref(window.location));
      return;
    }
    if (state.pendingCommentLikeId) return;
    state.pendingCommentLikeId = commentId;
    state.status = "";
    render();
    try {
      const response = await fetch(`/api/posts/comments/${encodeURIComponent(commentId)}/like`, {
        method: "POST",
        credentials: "same-origin",
      });
      const data = await response.json().catch(() => ({}));
      if (response.status === 401) {
        state.user = null;
        state.status = "Sign in with Google to like a comment.";
      } else if (!response.ok) {
        state.status = data.error || "Could not update comment like.";
      } else {
        state.comments = state.comments.map((item) =>
          item.id === commentId
            ? { ...item, liked: Boolean(data.liked), likeCount: Number(data.likeCount || 0) }
            : item,
        );
      }
    } catch {
      state.status = "Could not update comment like.";
    } finally {
      state.pendingCommentLikeId = null;
      render();
    }
  }

  async function onLogout() {
    state.status = "";
    try {
      await fetch("/api/auth/logout", {
        method: "POST",
        credentials: "same-origin",
      });
    } catch {
      state.status = "Could not sign out.";
      render();
      return;
    }
    state.user = null;
    state.liked = false;
    state.replyToId = null;
    state.replyDraft = "";
    state.confirmDeleteId = null;
    state.comments = state.comments.map((item) => ({ ...item, liked: false, canDelete: false }));
    render();
  }

  async function onSubmitComment(event) {
    event.preventDefault();
    if (!state.user || state.pendingComment) return;
    const body = state.draft.trim();
    if (!body) {
      state.status = "Comment must be 1 to 2000 characters.";
      render();
      return;
    }
    state.pendingComment = true;
    state.status = "";
    render();
    try {
      const response = await fetch("/api/posts/comments", {
        method: "POST",
        credentials: "same-origin",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ path: postPath, body }),
      });
      const data = await response.json().catch(() => ({}));
      if (response.status === 401) {
        state.user = null;
        state.status = "Sign in with Google to post a comment.";
      } else if (!response.ok) {
        state.status = data.error || "Could not post comment.";
      } else if (data.comment) {
        state.comments = [...state.comments, normalizeComment(data.comment)];
        state.draft = "";
      }
    } catch {
      state.status = "Could not post comment.";
    } finally {
      state.pendingComment = false;
      render();
    }
  }

  async function onSubmitReply(event, parentId) {
    event.preventDefault();
    if (!state.user || state.pendingReply) return;
    const body = state.replyDraft.trim();
    if (!body) {
      state.status = "Comment must be 1 to 2000 characters.";
      render();
      return;
    }
    state.pendingReply = true;
    state.status = "";
    render();
    try {
      const response = await fetch("/api/posts/comments", {
        method: "POST",
        credentials: "same-origin",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ path: postPath, parentId, body }),
      });
      const data = await response.json().catch(() => ({}));
      if (response.status === 401) {
        state.user = null;
        state.status = "Sign in with Google to post a reply.";
      } else if (!response.ok) {
        state.status = data.error || "Could not post reply.";
      } else if (data.comment) {
        state.comments = [...state.comments, normalizeComment(data.comment)];
        state.replyToId = null;
        state.replyDraft = "";
      }
    } catch {
      state.status = "Could not post reply.";
    } finally {
      state.pendingReply = false;
      render();
    }
  }

  async function onDeleteComment(commentId) {
    if (!state.user || state.pendingDeleteId) return;
    state.pendingDeleteId = commentId;
    state.status = "";
    render();
    try {
      const response = await fetch(`/api/posts/comments/${encodeURIComponent(commentId)}`, {
        method: "DELETE",
        credentials: "same-origin",
      });
      const data = await response.json().catch(() => ({}));
      if (!response.ok) {
        state.status = data.error || "Could not delete comment.";
      } else {
        state.comments = state.comments.filter((item) => item.id !== commentId && item.parentId !== commentId);
        if (state.replyToId === commentId) {
          state.replyToId = null;
          state.replyDraft = "";
        }
        state.confirmDeleteId = null;
      }
    } catch {
      state.status = "Could not delete comment.";
    } finally {
      state.pendingDeleteId = null;
      render();
    }
  }

  function renderCommentCard(comment, { allowReply, replyCount = 0 }) {
    const byline = el(document, "span", { className: "comment-byline" }, [
      el(document, "span", { className: "comment-author", textContent: comment.author }),
      " · ",
      el(document, "time", {
        datetime: comment.createdAt,
        textContent: formatCommentDate(comment.createdAt),
      }),
    ]);
    const metaChildren = [byline];

    if (comment.canDelete) {
      const adminActions =
        state.confirmDeleteId === comment.id
          ? [
              el(document, "button", {
                type: "button",
                className: "link-button comment-delete",
                disabled: state.pendingDeleteId === comment.id ? "" : undefined,
                textContent: "confirm delete",
                onClick: () => onDeleteComment(comment.id),
              }),
              " · ",
              el(document, "button", {
                type: "button",
                className: "link-button",
                textContent: "cancel",
                onClick: () => {
                  state.confirmDeleteId = null;
                  render();
                },
              }),
            ]
          : [
              el(document, "button", {
                type: "button",
                className: "link-button comment-delete",
                textContent: "delete",
                onClick: () => {
                  state.confirmDeleteId = comment.id;
                  render();
                },
              }),
            ];
      metaChildren.push(el(document, "span", { className: "comment-actions" }, adminActions));
    }

    const footerActions = [
      el(
        document,
        "button",
        {
          type: "button",
          className: "interaction-pill interaction-pill-sm like-button comment-like-button",
          "aria-pressed": comment.liked ? "true" : "false",
          "aria-label": `${likeLabel(comment.likeCount)}, ${comment.liked ? "remove comment like" : "like this comment"}`,
          disabled: state.pendingCommentLikeId === comment.id ? "" : undefined,
          onClick: () => onToggleCommentLike(comment.id),
        },
        [
          el(document, "span", {
            className: "like-icon",
            "aria-hidden": "true",
            textContent: comment.liked ? "♥" : "♡",
          }),
          el(document, "span", {
            className: "interaction-count",
            textContent: String(comment.likeCount),
          }),
        ],
      ),
    ];

    if (allowReply) {
      const replying = state.replyToId === comment.id;
      footerActions.push(
        el(
          document,
          "button",
          {
            type: "button",
            className: "interaction-pill interaction-pill-sm comment-reply-button",
            "aria-expanded": replying ? "true" : "false",
            "aria-label": replying
              ? `${replyCountLabel(replyCount)}, cancel reply to ${comment.author}`
              : `${replyCountLabel(replyCount)}, reply to ${comment.author}`,
            onClick: () => {
              if (!state.user) {
                window.location.assign(loginHref(window.location));
                return;
              }
              if (state.replyToId === comment.id) {
                state.replyToId = null;
                state.replyDraft = "";
              } else {
                state.replyToId = comment.id;
                state.replyDraft = "";
              }
              state.status = "";
              render();
            },
          },
          [
            commentIcon(document),
            el(document, "span", {
              className: "interaction-count",
              textContent: String(replyCount),
            }),
          ],
        ),
      );
    }

    const cardChildren = [
      el(document, "header", { className: "comment-meta" }, metaChildren),
      el(document, "p", { className: "comment-body", textContent: comment.body }),
      el(document, "div", { className: "comment-item-actions" }, footerActions),
    ];

    if (allowReply && state.user && state.replyToId === comment.id) {
      const replyInput = el(document, "textarea", {
        id: `reply-body-${comment.id}`,
        name: "body",
        rows: "2",
        maxlength: "2000",
        required: "",
        placeholder: `reply to ${comment.author}`,
        onInput: (event) => {
          state.replyDraft = event.target.value;
        },
      });
      replyInput.value = state.replyDraft;

      cardChildren.push(
        el(
          document,
          "form",
          {
            className: "comment-form reply-form",
            onSubmit: (event) => onSubmitReply(event, comment.id),
          },
          [
            el(document, "label", {
              for: `reply-body-${comment.id}`,
              className: "visually-hidden",
              textContent: `reply to ${comment.author}`,
            }),
            replyInput,
            el(document, "div", { className: "comment-form-actions" }, [
              el(document, "button", {
                type: "submit",
                disabled: state.pendingReply ? "" : undefined,
                textContent: "post reply",
              }),
              el(document, "button", {
                type: "button",
                className: "link-button",
                textContent: "cancel",
                onClick: () => {
                  state.replyToId = null;
                  state.replyDraft = "";
                  render();
                },
              }),
            ]),
          ],
        ),
      );
    }

    return el(document, "div", { className: "comment-card" }, cardChildren);
  }

  function render() {
    while (root.firstChild) {
      root.removeChild(root.firstChild);
    }

    const likeButton = el(
      document,
      "button",
      {
        type: "button",
        className: "interaction-pill like-button",
        "aria-pressed": state.liked ? "true" : "false",
        "aria-label": `${likeLabel(state.likeCount)}, ${state.liked ? "remove like" : "like this post"}`,
        disabled: state.pendingLike ? "" : undefined,
        onClick: onToggleLike,
      },
      [
        el(document, "span", {
          className: "like-icon",
          "aria-hidden": "true",
          textContent: state.liked ? "♥" : "♡",
        }),
        el(document, "span", {
          className: "interaction-count",
          textContent: String(state.likeCount),
        }),
      ],
    );

    const commentPill = el(
      document,
      "a",
      {
        href: "#comments",
        className: "interaction-pill comment-count-pill",
        "aria-label": commentCountLabel(state.comments.length),
      },
      [
        commentIcon(document),
        el(document, "span", {
          className: "interaction-count",
          textContent: String(state.comments.length),
        }),
      ],
    );

    const barChildren = [el(document, "div", { className: "interactions-counts" }, [likeButton, commentPill])];
    if (state.user) {
      barChildren.push(
        el(document, "span", { className: "interactions-auth" }, [
          `signed in as ${state.user.handle} · `,
          el(document, "button", {
            type: "button",
            className: "link-button",
            textContent: "sign out",
            onClick: onLogout,
          }),
        ]),
      );
    }

    root.appendChild(el(document, "div", { className: "interactions-bar" }, barChildren));

    const headingText = state.comments.length > 0 ? `comments (${state.comments.length})` : "comments";
    root.appendChild(el(document, "h2", { id: "comments", className: "comments-heading", textContent: headingText }));

    if (state.status) {
      root.appendChild(
        el(document, "p", {
          className: "interactions-status",
          role: "status",
          "aria-live": "polite",
          textContent: state.status,
        }),
      );
    }

    const topLevel = state.comments.filter((item) => !item.parentId);
    const repliesByParent = new Map();
    for (const item of state.comments) {
      if (!item.parentId) continue;
      if (!repliesByParent.has(item.parentId)) repliesByParent.set(item.parentId, []);
      repliesByParent.get(item.parentId).push(item);
    }

    if (topLevel.length === 0) {
      root.appendChild(el(document, "p", { className: "comments-empty", textContent: "no comments yet." }));
    } else {
      const list = el(
        document,
        "ol",
        { className: "comment-list" },
        topLevel.map((comment) => {
          const replies = repliesByParent.get(comment.id) || [];
          const threadChildren = [renderCommentCard(comment, { allowReply: true, replyCount: replies.length })];
          if (replies.length > 0) {
            threadChildren.push(
              el(
                document,
                "ol",
                { className: "comment-replies" },
                replies.map((reply) =>
                  el(
                    document,
                    "li",
                    { className: "comment-reply-item", "data-comment-id": reply.id },
                    [renderCommentCard(reply, { allowReply: false })],
                  ),
                ),
              ),
            );
          }
          return el(document, "li", { className: "comment-item", "data-comment-id": comment.id }, threadChildren);
        }),
      );
      root.appendChild(list);
    }

    if (state.user) {
      const textarea = el(document, "textarea", {
        id: "comment-body",
        name: "body",
        rows: "3",
        maxlength: "2000",
        required: "",
        placeholder: "write a comment",
        onInput: (event) => {
          state.draft = event.target.value;
        },
      });
      textarea.value = state.draft;

      const form = el(document, "form", { className: "comment-form", onSubmit: onSubmitComment }, [
        el(document, "label", {
          for: "comment-body",
          className: "visually-hidden",
          textContent: "write a comment",
        }),
        textarea,
        el(document, "div", { className: "comment-form-actions" }, [
          el(document, "button", {
            type: "submit",
            disabled: state.pendingComment ? "" : undefined,
            textContent: "post comment",
          }),
        ]),
      ]);
      root.appendChild(form);
    } else {
      root.appendChild(
        el(document, "p", { className: "comment-signin-note" }, [
          el(document, "a", {
            href: loginHref(window.location),
            textContent: "sign in",
          }),
          " to like and comment",
        ]),
      );
    }
  }

  root.hidden = false;
  render();
  return true;
}

if (typeof document !== "undefined" && typeof window !== "undefined") {
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", () => {
      initInteractions();
    }, { once: true });
  } else {
    initInteractions();
  }
}
