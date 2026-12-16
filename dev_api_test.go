package main

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func TestDevAPILifecycle(t *testing.T) {
	api := newDevAPI(true)

	// Seeded signed-out state returns 2 likes and 3 comments (2 top-level + 1 reply).
	rec := httptest.NewRecorder()
	api.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/api/posts/interactions?path=/writing/first/", nil))
	if rec.Code != http.StatusOK {
		t.Fatalf("GET interactions = %d", rec.Code)
	}
	var state struct {
		LikeCount int          `json:"likeCount"`
		Liked     bool         `json:"liked"`
		User      *devUser     `json:"user"`
		Comments  []devComment `json:"comments"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &state); err != nil {
		t.Fatal(err)
	}
	if state.LikeCount != 2 || state.Liked || state.User != nil || len(state.Comments) != 3 {
		t.Fatalf("unexpected seeded state: %+v", state)
	}
	if state.Comments[0].LikeCount != 1 || state.Comments[1].ParentID == nil || *state.Comments[1].ParentID != "seed-1" {
		t.Fatalf("unexpected seeded reply/like: %+v", state.Comments)
	}

	// Default login signs in as reader.
	rec = httptest.NewRecorder()
	api.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/api/auth/login?returnTo=//evil.example", nil))
	if rec.Header().Get("Location") != "/#post-interactions" {
		t.Fatalf("unsafe returnTo not sanitized: %q", rec.Header().Get("Location"))
	}
	readerCookie := rec.Result().Cookies()[0]

	// Role endpoint reports current dev role.
	req := httptest.NewRequest(http.MethodGet, "/api/dev/role", nil)
	req.AddCookie(readerCookie)
	rec = httptest.NewRecorder()
	api.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), `"role":"reader"`) {
		t.Fatalf("dev role = %d %s", rec.Code, rec.Body.String())
	}

	// Admin login requires ?as=admin.
	rec = httptest.NewRecorder()
	api.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/api/auth/login?as=admin&returnTo=/writing/first/", nil))
	if rec.Code != http.StatusFound || rec.Header().Get("Location") != "/writing/first/#post-interactions" {
		t.Fatalf("login redirect = %d %q", rec.Code, rec.Header().Get("Location"))
	}
	adminCookie := rec.Result().Cookies()[0]

	// Admin toggles post like on.
	req = httptest.NewRequest(http.MethodPost, "/api/posts/like", strings.NewReader(`{"path":"/writing/first/"}`))
	req.AddCookie(adminCookie)
	rec = httptest.NewRecorder()
	api.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), `"liked":true`) || !strings.Contains(rec.Body.String(), `"likeCount":3`) {
		t.Fatalf("like on = %d %s", rec.Code, rec.Body.String())
	}

	// Admin posts a top-level comment.
	req = httptest.NewRequest(http.MethodPost, "/api/posts/comments", strings.NewReader(`{"path":"/writing/first/","body":"Hello dev"}`))
	req.AddCookie(adminCookie)
	rec = httptest.NewRecorder()
	api.ServeHTTP(rec, req)
	if rec.Code != http.StatusCreated {
		t.Fatalf("create comment = %d %s", rec.Code, rec.Body.String())
	}
	var created struct {
		Comment devComment `json:"comment"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &created); err != nil {
		t.Fatal(err)
	}
	if created.Comment.Author != "kahvi" || created.Comment.Body != "Hello dev" || created.Comment.ParentID != nil {
		t.Fatalf("unexpected comment: %+v", created.Comment)
	}

	// Admin replies to the comment.
	req = httptest.NewRequest(http.MethodPost, "/api/posts/comments", strings.NewReader(`{"path":"/writing/first/","parentId":"`+created.Comment.ID+`","body":"Child reply"}`))
	req.AddCookie(adminCookie)
	rec = httptest.NewRecorder()
	api.ServeHTTP(rec, req)
	if rec.Code != http.StatusCreated {
		t.Fatalf("create reply = %d %s", rec.Code, rec.Body.String())
	}
	var createdReply struct {
		Comment devComment `json:"comment"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &createdReply); err != nil {
		t.Fatal(err)
	}
	if createdReply.Comment.ParentID == nil || *createdReply.Comment.ParentID != created.Comment.ID {
		t.Fatalf("unexpected reply: %+v", createdReply.Comment)
	}

	// Nested reply to a reply is rejected.
	req = httptest.NewRequest(http.MethodPost, "/api/posts/comments", strings.NewReader(`{"path":"/writing/first/","parentId":"`+createdReply.Comment.ID+`","body":"Too deep"}`))
	req.AddCookie(adminCookie)
	rec = httptest.NewRecorder()
	api.ServeHTTP(rec, req)
	if rec.Code != http.StatusBadRequest {
		t.Fatalf("nested reply = %d, want 400", rec.Code)
	}

	// Admin likes and unlikes the reply.
	req = httptest.NewRequest(http.MethodPost, "/api/posts/comments/"+createdReply.Comment.ID+"/like", nil)
	req.AddCookie(adminCookie)
	rec = httptest.NewRecorder()
	api.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), `"liked":true`) || !strings.Contains(rec.Body.String(), `"likeCount":1`) {
		t.Fatalf("comment like on = %d %s", rec.Code, rec.Body.String())
	}

	// Reader cannot delete someone else's comment, but can delete their own.
	req = httptest.NewRequest(http.MethodDelete, "/api/posts/comments/"+created.Comment.ID, nil)
	req.AddCookie(readerCookie)
	rec = httptest.NewRecorder()
	api.ServeHTTP(rec, req)
	if rec.Code != http.StatusForbidden {
		t.Fatalf("reader delete other = %d, want 403", rec.Code)
	}

	req = httptest.NewRequest(http.MethodPost, "/api/posts/comments", strings.NewReader(`{"path":"/writing/first/","body":"Reader own comment"}`))
	req.AddCookie(readerCookie)
	rec = httptest.NewRecorder()
	api.ServeHTTP(rec, req)
	if rec.Code != http.StatusCreated {
		t.Fatalf("reader create comment = %d", rec.Code)
	}
	var readerCreated struct {
		Comment devComment `json:"comment"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &readerCreated); err != nil {
		t.Fatal(err)
	}
	if !readerCreated.Comment.CanDelete {
		t.Fatalf("expected canDelete=true on own comment")
	}
	req = httptest.NewRequest(http.MethodDelete, "/api/posts/comments/"+readerCreated.Comment.ID, nil)
	req.AddCookie(readerCookie)
	rec = httptest.NewRecorder()
	api.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("reader delete own = %d %s", rec.Code, rec.Body.String())
	}

	// Admin deletes parent comment, removing parent and child reply.
	req = httptest.NewRequest(http.MethodDelete, "/api/posts/comments/"+created.Comment.ID, nil)
	req.AddCookie(adminCookie)
	rec = httptest.NewRecorder()
	api.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("admin delete = %d %s", rec.Code, rec.Body.String())
	}

	rec = httptest.NewRecorder()
	api.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/api/posts/interactions?path=/writing/first/", nil))
	if strings.Contains(rec.Body.String(), "Hello dev") || strings.Contains(rec.Body.String(), "Child reply") {
		t.Fatalf("deleted parent or child still returned: %s", rec.Body.String())
	}

	// Logout clears cookie.
	req = httptest.NewRequest(http.MethodPost, "/api/auth/logout", nil)
	req.AddCookie(adminCookie)
	rec = httptest.NewRecorder()
	api.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK || rec.Result().Cookies()[0].MaxAge >= 0 {
		t.Fatalf("logout failed: %d %+v", rec.Code, rec.Result().Cookies())
	}
}
