package main

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/url"
	"strings"
	"sync"
	"time"
)

const devAuthCookie = "pb_dev_user"

type devUser struct {
	Handle  string `json:"handle"`
	IsAdmin bool   `json:"isAdmin"`
}

type devComment struct {
	ID        string  `json:"id"`
	ParentID  *string `json:"parentId"`
	Author    string  `json:"author"`
	Body      string  `json:"body"`
	CreatedAt string  `json:"createdAt"`
	LikeCount int     `json:"likeCount"`
	Liked     bool    `json:"liked"`
	CanDelete bool    `json:"canDelete"`
}

type devPostState struct {
	likedBy        map[string]bool
	comments       []devComment
	commentLikedBy map[string]map[string]bool
}

// devAPI provides an in-memory mock of the Worker interactions API for local dev.
type devAPI struct {
	mu     sync.Mutex
	seed   bool
	nextID int
	posts  map[string]*devPostState
}

func newDevAPI(seed bool) *devAPI {
	return &devAPI{
		seed:  seed,
		posts: make(map[string]*devPostState),
	}
}

func (a *devAPI) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Cache-Control", "no-store")
	switch {
	case r.URL.Path == "/api/dev/role":
		if r.Method != http.MethodGet {
			writeJSON(w, http.StatusMethodNotAllowed, map[string]string{"error": "Method not allowed."})
			return
		}
		role := "out"
		if u := currentDevUser(r); u != nil {
			if u.IsAdmin {
				role = "admin"
			} else {
				role = "reader"
			}
		}
		writeJSON(w, http.StatusOK, map[string]string{"role": role})
	case r.URL.Path == "/api/auth/login":
		if r.Method != http.MethodGet {
			writeJSON(w, http.StatusMethodNotAllowed, map[string]string{"error": "Method not allowed."})
			return
		}
		a.handleLogin(w, r)
	case r.URL.Path == "/api/auth/logout":
		if r.Method != http.MethodPost {
			writeJSON(w, http.StatusMethodNotAllowed, map[string]string{"error": "Method not allowed."})
			return
		}
		http.SetCookie(w, &http.Cookie{
			Name:     devAuthCookie,
			Value:    "",
			Path:     "/",
			MaxAge:   -1,
			HttpOnly: true,
			SameSite: http.SameSiteLaxMode,
		})
		writeJSON(w, http.StatusOK, map[string]bool{"ok": true})
	case r.URL.Path == "/api/posts/interactions":
		if r.Method != http.MethodGet {
			writeJSON(w, http.StatusMethodNotAllowed, map[string]string{"error": "Method not allowed."})
			return
		}
		a.handleGetInteractions(w, r)
	case r.URL.Path == "/api/posts/like":
		if r.Method != http.MethodPost {
			writeJSON(w, http.StatusMethodNotAllowed, map[string]string{"error": "Method not allowed."})
			return
		}
		a.handleToggleLike(w, r)
	case r.URL.Path == "/api/posts/comments":
		if r.Method != http.MethodPost {
			writeJSON(w, http.StatusMethodNotAllowed, map[string]string{"error": "Method not allowed."})
			return
		}
		a.handleCreateComment(w, r)
	case strings.HasPrefix(r.URL.Path, "/api/posts/comments/") && strings.HasSuffix(r.URL.Path, "/like"):
		if r.Method != http.MethodPost {
			writeJSON(w, http.StatusMethodNotAllowed, map[string]string{"error": "Method not allowed."})
			return
		}
		id := strings.TrimSuffix(strings.TrimPrefix(r.URL.Path, "/api/posts/comments/"), "/like")
		if id == "" || strings.Contains(id, "/") {
			writeJSON(w, http.StatusNotFound, map[string]string{"error": "Not found."})
			return
		}
		a.handleToggleCommentLike(w, r, id)
	case strings.HasPrefix(r.URL.Path, "/api/posts/comments/"):
		if r.Method != http.MethodDelete {
			writeJSON(w, http.StatusMethodNotAllowed, map[string]string{"error": "Method not allowed."})
			return
		}
		id := strings.TrimPrefix(r.URL.Path, "/api/posts/comments/")
		if id == "" || strings.Contains(id, "/") {
			writeJSON(w, http.StatusNotFound, map[string]string{"error": "Not found."})
			return
		}
		a.handleDeleteComment(w, r, id)
	default:
		writeJSON(w, http.StatusNotFound, map[string]string{"error": "Not found."})
	}
}

func (a *devAPI) handleLogin(w http.ResponseWriter, r *http.Request) {
	role := "reader"
	if r.URL.Query().Get("as") == "admin" {
		role = "admin"
	}
	http.SetCookie(w, &http.Cookie{
		Name:     devAuthCookie,
		Value:    role,
		Path:     "/",
		MaxAge:   60 * 60 * 24,
		HttpOnly: true,
		SameSite: http.SameSiteLaxMode,
	})
	returnTo := sanitizeDevReturnTo(r.URL.Query().Get("returnTo"))
	http.Redirect(w, r, returnTo+"#post-interactions", http.StatusFound)
}

func (a *devAPI) handleGetInteractions(w http.ResponseWriter, r *http.Request) {
	postPath := r.URL.Query().Get("path")
	if !validPermalink(postPath) {
		writeJSON(w, http.StatusBadRequest, map[string]string{"error": "Invalid post path."})
		return
	}
	user := currentDevUser(r)

	a.mu.Lock()
	post := a.postLocked(postPath)
	likeCount := len(post.likedBy)
	liked := user != nil && post.likedBy[user.Handle]
	comments := make([]devComment, len(post.comments))
	for i, c := range post.comments {
		likes := post.commentLikedBy[c.ID]
		c.LikeCount = len(likes)
		c.Liked = user != nil && likes[user.Handle]
		c.CanDelete = user != nil && (user.IsAdmin || c.Author == user.Handle)
		comments[i] = c
	}
	a.mu.Unlock()

	writeJSON(w, http.StatusOK, map[string]any{
		"postPath":  postPath,
		"likeCount": likeCount,
		"liked":     liked,
		"user":      user,
		"comments":  comments,
	})
}

func (a *devAPI) handleToggleLike(w http.ResponseWriter, r *http.Request) {
	user := currentDevUser(r)
	if user == nil {
		writeJSON(w, http.StatusUnauthorized, map[string]string{"error": "Sign in to like this post."})
		return
	}
	var payload struct {
		Path string `json:"path"`
	}
	if err := json.NewDecoder(r.Body).Decode(&payload); err != nil || !validPermalink(payload.Path) {
		writeJSON(w, http.StatusBadRequest, map[string]string{"error": "Invalid post path."})
		return
	}

	a.mu.Lock()
	post := a.postLocked(payload.Path)
	liked := false
	if post.likedBy[user.Handle] {
		delete(post.likedBy, user.Handle)
	} else {
		post.likedBy[user.Handle] = true
		liked = true
	}
	likeCount := len(post.likedBy)
	a.mu.Unlock()

	writeJSON(w, http.StatusOK, map[string]any{
		"liked":     liked,
		"likeCount": likeCount,
	})
}

func (a *devAPI) handleCreateComment(w http.ResponseWriter, r *http.Request) {
	user := currentDevUser(r)
	if user == nil {
		writeJSON(w, http.StatusUnauthorized, map[string]string{"error": "Sign in to post a comment."})
		return
	}
	var payload struct {
		Path     string  `json:"path"`
		Body     string  `json:"body"`
		ParentID *string `json:"parentId"`
	}
	if err := json.NewDecoder(r.Body).Decode(&payload); err != nil || !validPermalink(payload.Path) {
		writeJSON(w, http.StatusBadRequest, map[string]string{"error": "Invalid post path."})
		return
	}
	body := strings.TrimSpace(strings.ReplaceAll(payload.Body, "\r\n", "\n"))
	if len(body) < 1 || len(body) > 2000 {
		writeJSON(w, http.StatusBadRequest, map[string]string{"error": "Comment must be 1 to 2000 characters."})
		return
	}

	a.mu.Lock()
	post := a.postLocked(payload.Path)
	var parentID *string
	if payload.ParentID != nil && *payload.ParentID != "" {
		foundParent := false
		for _, existing := range post.comments {
			if existing.ID == *payload.ParentID {
				if existing.ParentID != nil {
					a.mu.Unlock()
					writeJSON(w, http.StatusBadRequest, map[string]string{"error": "Replies can only target top-level comments."})
					return
				}
				idCopy := existing.ID
				parentID = &idCopy
				foundParent = true
				break
			}
		}
		if !foundParent {
			a.mu.Unlock()
			writeJSON(w, http.StatusNotFound, map[string]string{"error": "Parent comment not found."})
			return
		}
	}

	a.nextID++
	comment := devComment{
		ID:        fmt.Sprintf("dev-%d", a.nextID),
		ParentID:  parentID,
		Author:    user.Handle,
		Body:      body,
		CreatedAt: time.Now().UTC().Format(time.RFC3339),
		LikeCount: 0,
		Liked:     false,
		CanDelete: true,
	}
	post.comments = append(post.comments, comment)
	a.mu.Unlock()

	writeJSON(w, http.StatusCreated, map[string]any{"comment": comment})
}

func (a *devAPI) handleToggleCommentLike(w http.ResponseWriter, r *http.Request, id string) {
	user := currentDevUser(r)
	if user == nil {
		writeJSON(w, http.StatusUnauthorized, map[string]string{"error": "Sign in to like this comment."})
		return
	}

	a.mu.Lock()
	var targetPost *devPostState
	for _, post := range a.posts {
		for _, c := range post.comments {
			if c.ID == id {
				targetPost = post
				break
			}
		}
		if targetPost != nil {
			break
		}
	}
	if targetPost == nil {
		a.mu.Unlock()
		writeJSON(w, http.StatusNotFound, map[string]string{"error": "Comment not found."})
		return
	}
	likes := targetPost.commentLikedBy[id]
	if likes == nil {
		likes = make(map[string]bool)
		targetPost.commentLikedBy[id] = likes
	}
	liked := false
	if likes[user.Handle] {
		delete(likes, user.Handle)
	} else {
		likes[user.Handle] = true
		liked = true
	}
	likeCount := len(likes)
	a.mu.Unlock()

	writeJSON(w, http.StatusOK, map[string]any{
		"id":        id,
		"liked":     liked,
		"likeCount": likeCount,
	})
}

func (a *devAPI) handleDeleteComment(w http.ResponseWriter, r *http.Request, id string) {
	user := currentDevUser(r)
	if user == nil {
		writeJSON(w, http.StatusUnauthorized, map[string]string{"error": "Sign in required."})
		return
	}

	a.mu.Lock()
	var targetPost *devPostState
	var targetComment *devComment
	for _, post := range a.posts {
		for i := range post.comments {
			if post.comments[i].ID == id {
				targetPost = post
				targetComment = &post.comments[i]
				break
			}
		}
		if targetComment != nil {
			break
		}
	}
	if targetComment == nil {
		a.mu.Unlock()
		writeJSON(w, http.StatusNotFound, map[string]string{"error": "Comment not found."})
		return
	}
	if !user.IsAdmin && targetComment.Author != user.Handle {
		a.mu.Unlock()
		writeJSON(w, http.StatusForbidden, map[string]string{"error": "You can only delete your own comments."})
		return
	}

	kept := targetPost.comments[:0]
	for _, c := range targetPost.comments {
		if c.ID == id || (c.ParentID != nil && *c.ParentID == id) {
			delete(targetPost.commentLikedBy, c.ID)
			continue
		}
		kept = append(kept, c)
	}
	targetPost.comments = kept
	a.mu.Unlock()

	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "id": id})
}

func (a *devAPI) postLocked(postPath string) *devPostState {
	post, ok := a.posts[postPath]
	if ok {
		return post
	}
	post = &devPostState{
		likedBy:        make(map[string]bool),
		commentLikedBy: make(map[string]map[string]bool),
	}
	if a.seed {
		post.likedBy["alex"] = true
		post.likedBy["sam"] = true
		parentID := "seed-1"
		post.comments = []devComment{
			{
				ID:        "seed-1",
				Author:    "alex",
				Body:      "This is a sample comment for local UI iteration.",
				CreatedAt: "2026-12-08T18:30:00Z",
			},
			{
				ID:        "seed-1-reply",
				ParentID:  &parentID,
				Author:    "jordan",
				Body:      "Sample reply under the first comment.",
				CreatedAt: "2026-12-08T20:10:00Z",
			},
			{
				ID:        "seed-2",
				Author:    "sam",
				Body:      "Second sample comment with two lines.\nUseful for spacing and dark mode checks.",
				CreatedAt: "2026-12-09T09:15:00Z",
			},
		}
		post.commentLikedBy["seed-1"] = map[string]bool{"sam": true}
	}
	a.posts[postPath] = post
	return post
}

func currentDevUser(r *http.Request) *devUser {
	cookie, err := r.Cookie(devAuthCookie)
	if err != nil {
		return nil
	}
	switch cookie.Value {
	case "admin":
		return &devUser{Handle: "kahvi", IsAdmin: true}
	case "reader":
		return &devUser{Handle: "reader", IsAdmin: false}
	default:
		return nil
	}
}

func sanitizeDevReturnTo(value string) string {
	if !strings.HasPrefix(value, "/") || strings.HasPrefix(value, "//") || strings.ContainsAny(value, "\\\x00\r\n") {
		return "/"
	}
	parsed, err := url.Parse(value)
	if err != nil || parsed.Scheme != "" || parsed.Host != "" {
		return "/"
	}
	if parsed.RawQuery != "" {
		return parsed.Path + "?" + parsed.RawQuery
	}
	return parsed.Path
}

func writeJSON(w http.ResponseWriter, status int, value any) {
	w.Header().Set("Content-Type", "application/json; charset=utf-8")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(value)
}
