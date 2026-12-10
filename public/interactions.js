const MONTHS = [
  "january", "february", "march", "april", "may", "june",
  "july", "august", "september", "october", "november", "december",
];

export function formatCommentDate(iso) {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return "";
  return `${MONTHS[date.getUTCMonth()]} ${date.getUTCDate()}, ${date.getUTCFullYear()}`;
}

export function likeLabel(count, liked) {
  const icon = liked ? "♥" : "♡";
  const noun = count === 1 ? "like" : "likes";
  return `${icon} ${count} ${noun}`;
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
    comments: Array.isArray(initial.comments) ? initial.comments : [],
    status: "",
    draft: "",
    pendingLike: false,
    pendingComment: false,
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
    state.confirmDeleteId = null;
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
        state.comments = [...state.comments, data.comment];
        state.draft = "";
      }
    } catch {
      state.status = "Could not post comment.";
    } finally {
      state.pendingComment = false;
      render();
    }
  }

  async function onDeleteComment(commentId) {
    if (!state.user?.isAdmin || state.pendingDeleteId) return;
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
        state.comments = state.comments.filter((item) => item.id !== commentId);
        state.confirmDeleteId = null;
      }
    } catch {
      state.status = "Could not delete comment.";
    } finally {
      state.pendingDeleteId = null;
      render();
    }
  }

  function render() {
    while (root.firstChild) {
      root.removeChild(root.firstChild);
    }

    const likeButton = el(document, "button", {
      type: "button",
      className: "like-button",
      "aria-pressed": state.liked ? "true" : "false",
      disabled: state.pendingLike ? "" : undefined,
      textContent: likeLabel(state.likeCount, state.liked),
      onClick: onToggleLike,
    });

    const authControls = state.user
      ? el(document, "span", { className: "interactions-auth" }, [
          `signed in as ${state.user.handle} · `,
          el(document, "button", {
            type: "button",
            className: "link-button",
            textContent: "sign out",
            onClick: onLogout,
          }),
        ])
      : el(document, "span", { className: "interactions-auth" }, [
          el(document, "a", {
            href: loginHref(window.location),
            textContent: "sign in with google",
          }),
        ]);

    root.appendChild(el(document, "div", { className: "interactions-bar" }, [likeButton, authControls]));

    const headingText = state.comments.length > 0 ? `comments (${state.comments.length})` : "comments";
    root.appendChild(el(document, "h2", { className: "comments-heading", textContent: headingText }));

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

    if (state.comments.length === 0) {
      root.appendChild(el(document, "p", { className: "comments-empty", textContent: "no comments yet." }));
    } else {
      const list = el(
        document,
        "ol",
        { className: "comment-list" },
        state.comments.map((comment) => {
          const metaChildren = [
            el(document, "span", { className: "comment-author", textContent: comment.author }),
            " · ",
            el(document, "time", {
              datetime: comment.createdAt,
              textContent: formatCommentDate(comment.createdAt),
            }),
          ];

          if (state.user?.isAdmin) {
            if (state.confirmDeleteId === comment.id) {
              metaChildren.push(
                " · ",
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
              );
            } else {
              metaChildren.push(
                " · ",
                el(document, "button", {
                  type: "button",
                  className: "link-button comment-delete",
                  textContent: "delete",
                  onClick: () => {
                    state.confirmDeleteId = comment.id;
                    render();
                  },
                }),
              );
            }
          }

          return el(document, "li", { className: "comment-item", "data-comment-id": comment.id }, [
            el(document, "header", { className: "comment-meta" }, metaChildren),
            el(document, "p", { className: "comment-body", textContent: comment.body }),
          ]);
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
            textContent: "sign in with google",
          }),
          " to like or comment.",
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
