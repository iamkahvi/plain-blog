package main

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func TestDirectoryRedirect(t *testing.T) {
	for _, tc := range []struct {
		request string
		want    string
	}{
		{"/pronounce", "/pronounce/"},
		{"/pronounce?font=geist&x=a%2Fb", "/pronounce/?font=geist&x=a%2Fb"},
	} {
		recorder := httptest.NewRecorder()
		request := httptest.NewRequest(http.MethodGet, tc.request, nil)
		redirectDirectory(recorder, request, "/pronounce")
		if recorder.Code != http.StatusMovedPermanently || recorder.Header().Get("Location") != tc.want {
			t.Errorf("redirect %s = %d %q, want %d %q", tc.request, recorder.Code, recorder.Header().Get("Location"), http.StatusMovedPermanently, tc.want)
		}
	}
}

func TestInjectDevScripts(t *testing.T) {
	html := []byte("<html><body><main>hi</main></body></html>")
	withAll := string(injectDevScripts(html, 3, true, true, true))
	if !strings.Contains(withAll, "/__reload") || !strings.Contains(withAll, "__agentation-root") || !strings.Contains(withAll, "__dev-block-badge") || !strings.Contains(withAll, "__dev-auth-switcher") {
		t.Fatalf("missing dev scripts: %s", withAll)
	}
	withoutOptional := string(injectDevScripts(html, 3, false, false, false))
	if !strings.Contains(withoutOptional, "/__reload") || strings.Contains(withoutOptional, "__agentation-root") || strings.Contains(withoutOptional, "__dev-block-badge") || strings.Contains(withoutOptional, "__dev-auth-switcher") {
		t.Fatalf("unexpected optional dev scripts: %s", withoutOptional)
	}
}
