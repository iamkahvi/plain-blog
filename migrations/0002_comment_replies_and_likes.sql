ALTER TABLE comments
  ADD COLUMN parent_id TEXT REFERENCES comments(id) ON DELETE CASCADE;

CREATE INDEX idx_comments_parent_id
  ON comments(parent_id, created_at ASC)
  WHERE deleted_at IS NULL AND parent_id IS NOT NULL;

CREATE TABLE comment_likes (
  comment_id TEXT NOT NULL,
  user_id TEXT NOT NULL,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  PRIMARY KEY (comment_id, user_id),
  FOREIGN KEY (comment_id) REFERENCES comments(id) ON DELETE CASCADE,
  FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
);

CREATE INDEX idx_comment_likes_comment_id ON comment_likes(comment_id);
