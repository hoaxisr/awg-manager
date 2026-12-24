package api

import (
	"bytes"
	"context"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/auth"
	"github.com/hoaxisr/awg-manager/internal/cdndispatcher"
	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/proxyutil"
	"github.com/hoaxisr/awg-manager/internal/serveringress"
	"github.com/hoaxisr/awg-manager/internal/testutil"
	"github.com/hoaxisr/awg-manager/internal/tgwebproxy"
	"github.com/hoaxisr/awg-manager/internal/vlessserver"
)

func setupTestTgWebProxyHandler(t *testing.T) (*TgWebProxyHandler, *tgwebproxy.Service, *auth.SessionStore, string, string) {
	t.Helper()
	tempDir := t.TempDir()
	sessionStore := auth.NewSessionStore(nil)
	sessionToken, err := sessionStore.Create("root")
	if err != nil {
		t.Fatalf("create session failed: %v", err)
	}

	svc := tgwebproxy.New(tempDir, nil)
	svc.SetRuntimeDCProbeForTest(func(string) bool { return true })
	handler := NewTgWebProxyHandler(svc, sessionStore)
	t.Cleanup(func() {
		sessionStore.Stop()
		_ = svc.Close()
	})
	return handler, svc, sessionStore, sessionToken, tempDir
}

func getValidCSRFToken(t *testing.T, handler *TgWebProxyHandler, sessionToken string) string {
	t.Helper()
	req := httptest.NewRequest(http.MethodGet, "http://192.168.10.1:2222/api/servers/tgwebproxy/csrf", nil)
	req.Host = "192.168.10.1:2222"
	req.Header.Set("Origin", "http://192.168.10.1:2222")
	req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})

	w := httptest.NewRecorder()
	handler.GetCSRFToken(w, req)
	if w.Code != http.StatusOK {
		t.Fatalf("failed to get CSRF token, code %d: %s", w.Code, w.Body.String())
	}

	var res struct {
		Success bool `json:"success"`
		Data    struct {
			CSRFToken string `json:"csrf_token"`
		} `json:"data"`
		CSRFToken string `json:"csrf_token"`
	}
	if err := json.Unmarshal(w.Body.Bytes(), &res); err != nil {
		t.Fatalf("unmarshal csrf token response: %v", err)
	}
	token := res.CSRFToken
	if token == "" {
		token = res.Data.CSRFToken
	}
	if token == "" {
		t.Fatalf("empty csrf token returned: %s", w.Body.String())
	}
	return token
}

func TestTgWebProxy_CSRF_GetToken(t *testing.T) {
	handler, _, sessionStore, sessionToken, _ := setupTestTgWebProxyHandler(t)

	// 1. POST method to /csrf should be rejected with 405 Method Not Allowed
	reqPost := httptest.NewRequest(http.MethodPost, "http://192.168.10.1:2222/api/servers/tgwebproxy/csrf", nil)
	wPost := httptest.NewRecorder()
	handler.GetCSRFToken(wPost, reqPost)
	if wPost.Code != http.StatusMethodNotAllowed {
		t.Errorf("expected 405 Method Not Allowed for POST /csrf, got %d", wPost.Code)
	}

	// 2. GET without session cookie should be rejected with 401 Unauthorized
	reqNoCookie := httptest.NewRequest(http.MethodGet, "http://192.168.10.1:2222/api/servers/tgwebproxy/csrf", nil)
	reqNoCookie.Host = "192.168.10.1:2222"
	reqNoCookie.Header.Set("Origin", "http://192.168.10.1:2222")
	wNoCookie := httptest.NewRecorder()
	handler.GetCSRFToken(wNoCookie, reqNoCookie)
	if wNoCookie.Code != http.StatusUnauthorized {
		t.Errorf("expected 401 Unauthorized without session cookie, got %d", wNoCookie.Code)
	}

	// 3. GET with invalid/expired session cookie should be rejected with 401
	reqBadCookie := httptest.NewRequest(http.MethodGet, "http://192.168.10.1:2222/api/servers/tgwebproxy/csrf", nil)
	reqBadCookie.Host = "192.168.10.1:2222"
	reqBadCookie.Header.Set("Origin", "http://192.168.10.1:2222")
	reqBadCookie.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: "expired_or_invalid_session"})
	wBadCookie := httptest.NewRecorder()
	handler.GetCSRFToken(wBadCookie, reqBadCookie)
	if wBadCookie.Code != http.StatusUnauthorized {
		t.Errorf("expected 401 Unauthorized for bad session, got %d", wBadCookie.Code)
	}

	// 4. GET with foreign Origin should be rejected with 403 Forbidden
	reqBadOrigin := httptest.NewRequest(http.MethodGet, "http://192.168.10.1:2222/api/servers/tgwebproxy/csrf", nil)
	reqBadOrigin.Host = "192.168.10.1:2222"
	reqBadOrigin.Header.Set("Origin", "http://evil-attacker.com")
	reqBadOrigin.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
	wBadOrigin := httptest.NewRecorder()
	handler.GetCSRFToken(wBadOrigin, reqBadOrigin)
	if wBadOrigin.Code != http.StatusForbidden {
		t.Errorf("expected 403 Forbidden for foreign Origin, got %d", wBadOrigin.Code)
	}

	// 5. GET with valid session returns 200, cache headers, and token
	reqValid := httptest.NewRequest(http.MethodGet, "http://192.168.10.1:2222/api/servers/tgwebproxy/csrf", nil)
	reqValid.Host = "192.168.10.1:2222"
	reqValid.Header.Set("Origin", "http://192.168.10.1:2222")
	reqValid.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
	wValid := httptest.NewRecorder()
	handler.GetCSRFToken(wValid, reqValid)

	if wValid.Code != http.StatusOK {
		t.Errorf("expected 200 OK, got %d", wValid.Code)
	}
	if cc := wValid.Header().Get("Cache-Control"); cc != "no-store, private" {
		t.Errorf("expected Cache-Control 'no-store, private', got %q", cc)
	}
	if pr := wValid.Header().Get("Pragma"); pr != "no-cache" {
		t.Errorf("expected Pragma 'no-cache', got %q", pr)
	}

	var res struct {
		Success bool `json:"success"`
		Data    struct {
			CSRFToken string `json:"csrf_token"`
		} `json:"data"`
		CSRFToken string `json:"csrf_token"`
	}
	if err := json.Unmarshal(wValid.Body.Bytes(), &res); err != nil {
		t.Fatalf("unmarshal error: %v", err)
	}
	token := res.CSRFToken
	if token == "" {
		token = res.Data.CSRFToken
	}
	if len(token) != 64 {
		t.Errorf("expected 64-char hex CSRF token, got %q", token)
	}

	_ = sessionStore
}

func TestTgWebProxy_CSRF_StrictRejectionOfStaticToken(t *testing.T) {
	handler, _, _, sessionToken, _ := setupTestTgWebProxyHandler(t)

	// Sending legacy static token "awgm-tgwebproxy" MUST BE STRICTLY REJECTED WITH 403
	reqBody, _ := json.Marshal(map[string]interface{}{"public_hostname": "test.com"})
	req := httptest.NewRequest(http.MethodPut, "http://192.168.10.1:2222/api/servers/tgwebproxy", bytes.NewReader(reqBody))
	req.Host = "192.168.10.1:2222"
	req.Header.Set("Origin", "http://192.168.10.1:2222")
	req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
	req.Header.Set("X-CSRF-Token", "awgm-tgwebproxy")

	w := httptest.NewRecorder()
	handler.UpdateConfig(w, req)

	if w.Code != http.StatusForbidden {
		t.Errorf("expected 403 Forbidden for static 'awgm-tgwebproxy' token, got %d", w.Code)
	}
}

func TestTgWebProxy_CSRF_CrossSessionRejection(t *testing.T) {
	handler, _, sessionStore, sessionTokenA, _ := setupTestTgWebProxyHandler(t)

	sessionTokenB, err := sessionStore.Create("admin2")
	if err != nil {
		t.Fatalf("create second session: %v", err)
	}

	tokenA := getValidCSRFToken(t, handler, sessionTokenA)

	// Sending token derived for session A together with session B cookie MUST BE REJECTED
	reqBody, _ := json.Marshal(map[string]interface{}{"public_hostname": "test.com"})
	req := httptest.NewRequest(http.MethodPut, "http://192.168.10.1:2222/api/servers/tgwebproxy", bytes.NewReader(reqBody))
	req.Host = "192.168.10.1:2222"
	req.Header.Set("Origin", "http://192.168.10.1:2222")
	req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionTokenB})
	req.Header.Set("X-CSRF-Token", tokenA)

	w := httptest.NewRecorder()
	handler.UpdateConfig(w, req)

	if w.Code != http.StatusForbidden {
		t.Errorf("expected 403 Forbidden when using token from another session, got %d", w.Code)
	}
}

func TestTgWebProxy_CSRF_MissingOriginAndReferer(t *testing.T) {
	handler, _, _, sessionToken, _ := setupTestTgWebProxyHandler(t)
	token := getValidCSRFToken(t, handler, sessionToken)

	reqBody, _ := json.Marshal(map[string]interface{}{"public_hostname": "test.com"})
	req := httptest.NewRequest(http.MethodPut, "http://192.168.10.1:2222/api/servers/tgwebproxy", bytes.NewReader(reqBody))
	req.Host = "192.168.10.1:2222"
	// Neither Origin nor Referer provided
	req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
	req.Header.Set("X-CSRF-Token", token)

	w := httptest.NewRecorder()
	handler.UpdateConfig(w, req)

	if w.Code != http.StatusForbidden {
		t.Errorf("expected 403 Forbidden when neither Origin nor Referer is provided, got %d", w.Code)
	}
}

func TestTgWebProxy_MethodEnforcement(t *testing.T) {
	handler, _, _, sessionToken, _ := setupTestTgWebProxyHandler(t)
	token := getValidCSRFToken(t, handler, sessionToken)

	// 1. UpdateConfig requires PUT (rejects POST and GET)
	reqPost := httptest.NewRequest(http.MethodPost, "http://192.168.10.1:2222/api/servers/tgwebproxy", nil)
	reqPost.Host = "192.168.10.1:2222"
	reqPost.Header.Set("Origin", "http://192.168.10.1:2222")
	reqPost.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
	reqPost.Header.Set("X-CSRF-Token", token)
	wPost := httptest.NewRecorder()
	handler.UpdateConfig(wPost, reqPost)
	if wPost.Code != http.StatusMethodNotAllowed {
		t.Errorf("expected 405 Method Not Allowed for POST to UpdateConfig, got %d", wPost.Code)
	}

	// 2. RevealSecret requires POST (rejects GET)
	reqRevealGet := httptest.NewRequest(http.MethodGet, "http://192.168.10.1:2222/api/servers/tgwebproxy/reveal", nil)
	reqRevealGet.Host = "192.168.10.1:2222"
	reqRevealGet.Header.Set("Origin", "http://192.168.10.1:2222")
	reqRevealGet.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
	reqRevealGet.Header.Set("X-CSRF-Token", token)
	wRevealGet := httptest.NewRecorder()
	handler.RevealSecret(wRevealGet, reqRevealGet)
	if wRevealGet.Code != http.StatusMethodNotAllowed {
		t.Errorf("expected 405 Method Not Allowed for GET to RevealSecret, got %d", wRevealGet.Code)
	}

	// 3. Action requires POST (rejects GET)
	reqActionGet := httptest.NewRequest(http.MethodGet, "http://192.168.10.1:2222/api/servers/tgwebproxy/action", nil)
	reqActionGet.Host = "192.168.10.1:2222"
	reqActionGet.Header.Set("Origin", "http://192.168.10.1:2222")
	reqActionGet.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
	reqActionGet.Header.Set("X-CSRF-Token", token)
	wActionGet := httptest.NewRecorder()
	handler.Action(wActionGet, reqActionGet)
	if wActionGet.Code != http.StatusMethodNotAllowed {
		t.Errorf("expected 405 Method Not Allowed for GET to Action, got %d", wActionGet.Code)
	}

	// 4. GetStatus requires GET (rejects POST)
	reqStatusPost := httptest.NewRequest(http.MethodPost, "http://192.168.10.1:2222/api/servers/tgwebproxy/status", nil)
	wStatusPost := httptest.NewRecorder()
	handler.GetStatus(wStatusPost, reqStatusPost)
	if wStatusPost.Code != http.StatusMethodNotAllowed {
		t.Errorf("expected 405 Method Not Allowed for POST to GetStatus, got %d", wStatusPost.Code)
	}
}

func TestTgWebProxy_RateLimit_SessionKeyed(t *testing.T) {
	handler, _, _, sessionToken, _ := setupTestTgWebProxyHandler(t)
	token := getValidCSRFToken(t, handler, sessionToken)

	req := httptest.NewRequest(http.MethodPost, "http://192.168.10.1:2222/api/servers/tgwebproxy/reveal", nil)
	req.Host = "192.168.10.1:2222"
	req.Header.Set("Origin", "http://192.168.10.1:2222")
	req.Header.Set("X-CSRF-Token", token)
	req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})

	// First reveal request
	w1 := httptest.NewRecorder()
	handler.RevealSecret(w1, req)
	if w1.Code != http.StatusOK {
		t.Fatalf("expected 200 OK on first reveal, got %d: %s", w1.Code, w1.Body.String())
	}

	// Second immediate reveal request with the same session should be rate-limited (HTTP 429)
	w2 := httptest.NewRecorder()
	handler.RevealSecret(w2, req)

	if w2.Code != http.StatusTooManyRequests {
		t.Errorf("expected 429 Too Many Requests on immediate second reveal, got %d", w2.Code)
	}

	// Advance time past rate limit (5 seconds)
	handler.revealMu.Lock()
	for k := range handler.revealLimits {
		handler.revealLimits[k] = time.Now().Add(-6 * time.Second)
	}
	handler.revealMu.Unlock()

	w3 := httptest.NewRecorder()
	handler.RevealSecret(w3, req)
	if w3.Code == http.StatusTooManyRequests {
		t.Errorf("expected rate limit to expire after delay, got 429")
	}
}

func newRevealRequest(t *testing.T, handler *TgWebProxyHandler, sessionToken, userID string) *http.Request {
	t.Helper()
	token := getValidCSRFToken(t, handler, sessionToken)
	target := "http://192.168.10.1:2222/api/servers/tgwebproxy/reveal"
	if userID != "" {
		target += "?user_id=" + userID
	}
	req := httptest.NewRequest(http.MethodPost, target, nil)
	req.Host = "192.168.10.1:2222"
	req.Header.Set("Origin", "http://192.168.10.1:2222")
	req.Header.Set("X-CSRF-Token", token)
	req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
	return req
}

// An explicit user_id used to skip rate limiting entirely; it now shares the
// bucket of the user it resolves to, including the empty (default) reveal.
func TestTgWebProxy_RevealRateLimit_AppliesToExplicitUserID(t *testing.T) {
	handler, _, _, sessionToken, _ := setupTestTgWebProxyHandler(t)

	w1 := httptest.NewRecorder()
	handler.RevealSecret(w1, newRevealRequest(t, handler, sessionToken, "default"))
	if w1.Code != http.StatusOK {
		t.Fatalf("first reveal: got %d: %s", w1.Code, w1.Body.String())
	}
	if cc := w1.Header().Get("Cache-Control"); cc == "" || !bytes.Contains([]byte(cc), []byte("no-store")) {
		t.Errorf("reveal Cache-Control = %q, want no-store", cc)
	}

	w2 := httptest.NewRecorder()
	handler.RevealSecret(w2, newRevealRequest(t, handler, sessionToken, "default"))
	if w2.Code != http.StatusTooManyRequests {
		t.Errorf("immediate repeat with explicit user_id: got %d, want 429", w2.Code)
	}
	if bytes.Contains(w2.Body.Bytes(), []byte(`"secret"`)) || bytes.Contains(w2.Body.Bytes(), []byte("tg://")) {
		t.Errorf("rate-limited response carries secret material: %s", w2.Body.String())
	}

	w3 := httptest.NewRecorder()
	handler.RevealSecret(w3, newRevealRequest(t, handler, sessionToken, ""))
	if w3.Code != http.StatusTooManyRequests {
		t.Errorf("empty user_id resolving to same user: got %d, want 429", w3.Code)
	}
}

func TestTgWebProxy_RevealUnknownUser_NotFoundWithoutSecret(t *testing.T) {
	handler, svc, _, sessionToken, _ := setupTestTgWebProxyHandler(t)
	cfg := svc.GetConfig()
	if len(cfg.Users) == 0 {
		t.Fatalf("expected default user in fresh config")
	}

	w := httptest.NewRecorder()
	handler.RevealSecret(w, newRevealRequest(t, handler, sessionToken, "no-such-user"))
	if w.Code != http.StatusNotFound {
		t.Fatalf("unknown user: got %d, want 404: %s", w.Code, w.Body.String())
	}
	body := w.Body.String()
	for _, marker := range []string{"tg://", "t.me/", "bridge=", `"secret"`} {
		if bytes.Contains([]byte(body), []byte(marker)) {
			t.Errorf("404 body contains %q: %s", marker, body)
		}
	}

	// A failed lookup does not consume the real user's reveal budget.
	wOK := httptest.NewRecorder()
	handler.RevealSecret(wOK, newRevealRequest(t, handler, sessionToken, cfg.Users[0].ID))
	if wOK.Code != http.StatusOK {
		t.Errorf("reveal after 404: got %d, want 200", wOK.Code)
	}
}

func TestTgWebProxy_CSRF_NilSessionStore_FailClosed(t *testing.T) {
	tempDir := t.TempDir()
	svc := tgwebproxy.New(tempDir, nil)
	svc.SetRuntimeDCProbeForTest(func(string) bool { return true })
	t.Cleanup(func() { _ = svc.Close() })
	// Handler constructed with nil sessionStore
	handler := NewTgWebProxyHandler(svc, nil)

	// 1. GetCSRFToken should fail-closed with 503 Service Unavailable
	req := httptest.NewRequest(http.MethodGet, "http://192.168.10.1:2222/api/servers/tgwebproxy/csrf", nil)
	req.Host = "192.168.10.1:2222"
	req.Header.Set("Origin", "http://192.168.10.1:2222")
	req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: "some_session"})

	w := httptest.NewRecorder()
	handler.GetCSRFToken(w, req)
	if w.Code != http.StatusServiceUnavailable {
		t.Errorf("expected 503 Service Unavailable when sessionStore is nil, got %d", w.Code)
	}

	// 2. checkCSRF should fail-closed and reject mutating endpoint
	mutReq := httptest.NewRequest(http.MethodPost, "http://192.168.10.1:2222/api/servers/tgwebproxy/reveal", nil)
	mutReq.Host = "192.168.10.1:2222"
	mutReq.Header.Set("Origin", "http://192.168.10.1:2222")
	mutReq.Header.Set("X-CSRF-Token", "some_token")
	mutReq.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: "some_session"})

	wMut := httptest.NewRecorder()
	handler.RevealSecret(wMut, mutReq)
	if wMut.Code != http.StatusForbidden {
		t.Errorf("expected 403 Forbidden on mutating action when sessionStore is nil, got %d", wMut.Code)
	}
}

func TestTgWebProxy_GetCSRF_MissingOriginAndReferer(t *testing.T) {
	handler, _, _, sessionToken, _ := setupTestTgWebProxyHandler(t)

	// Request with valid session cookie but neither Origin nor Referer
	req := httptest.NewRequest(http.MethodGet, "http://192.168.10.1:2222/api/servers/tgwebproxy/csrf", nil)
	req.Host = "192.168.10.1:2222"
	req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})

	w := httptest.NewRecorder()
	handler.GetCSRFToken(w, req)
	if w.Code != http.StatusForbidden {
		t.Errorf("expected 403 Forbidden when Origin and Referer are both missing on /csrf, got %d", w.Code)
	}
}

func TestTgWebProxy_GetCSRF_MismatchedPort(t *testing.T) {
	handler, _, _, sessionToken, _ := setupTestTgWebProxyHandler(t)

	// Origin specifies port 8080 while Host is 2222
	req := httptest.NewRequest(http.MethodGet, "http://192.168.10.1:2222/api/servers/tgwebproxy/csrf", nil)
	req.Host = "192.168.10.1:2222"
	req.Header.Set("Origin", "http://192.168.10.1:8080")
	req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})

	w := httptest.NewRecorder()
	handler.GetCSRFToken(w, req)
	if w.Code != http.StatusForbidden {
		t.Errorf("expected 403 Forbidden when Origin port does not match Host port, got %d", w.Code)
	}
}

func TestTgWebProxy_CheckCSRF_MutatingMissingOriginAndReferer(t *testing.T) {
	handler, _, _, sessionToken, _ := setupTestTgWebProxyHandler(t)
	token := getValidCSRFToken(t, handler, sessionToken)

	// Valid token and session, but missing Origin and Referer
	req := httptest.NewRequest(http.MethodPost, "http://192.168.10.1:2222/api/servers/tgwebproxy/reveal", nil)
	req.Host = "192.168.10.1:2222"
	req.Header.Set("X-CSRF-Token", token)
	req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})

	w := httptest.NewRecorder()
	handler.RevealSecret(w, req)
	if w.Code != http.StatusForbidden {
		t.Errorf("expected 403 Forbidden on mutating endpoint when Origin and Referer are missing, got %d", w.Code)
	}
}

func TestTgWebProxy_RapidStopStartKeepsEnabled(t *testing.T) {
	handler, svc, _, sessionToken, tempDir := setupTestTgWebProxyHandler(t)
	coord := serveringress.New(tempDir, nil, nil, svc)
	handler.SetCoordinator(coord)

	directPort := testutil.FreePort(t)
	listenPort := testutil.FreePort(t)
	epListenPort := testutil.FreePort(t)
	epAdminPort := testutil.FreePort(t)
	rawPort := testutil.FreePort(t)

	initialCfg := svc.GetInternalConfig()
	initialCfg.Enabled = true
	initialCfg.Scenario = tgwebproxy.ScenarioDirectFakeTLS
	initialCfg.DirectHost = "127.0.0.1"
	initialCfg.DirectPort = directPort
	initialCfg.ListenPort = listenPort
	initialCfg.AdminPort = epAdminPort
	initialCfg.Backend = (&net.TCPAddr{IP: net.ParseIP("127.0.0.1"), Port: rawPort}).String()
	initialCfg.Endpoints = []tgwebproxy.WebProxyEndpoint{{
		ID:          "ep-1",
		Hostname:    "tg.example.com",
		ListenPort:  epListenPort,
		AdminPort:   epAdminPort,
		IsCDN:       true,
		CarrierMode: tgwebproxy.DefaultCarrierMode,
	}}
	if err := coord.ApplyTelegramConfig(context.Background(), initialCfg); err != nil {
		t.Fatalf("initial ApplyTelegramConfig: %v", err)
	}

	t.Cleanup(func() {
		_ = coord.SetTelegramEnabled(context.Background(), false)
	})

	token := getValidCSRFToken(t, handler, sessionToken)
	doAction := func(act string) {
		t.Helper()
		body, _ := json.Marshal(map[string]string{"action": act})
		req := httptest.NewRequest(http.MethodPost, "http://192.168.10.1:2222/api/servers/tgwebproxy/action", bytes.NewReader(body))
		req.Host = "192.168.10.1:2222"
		req.Header.Set("Origin", "http://192.168.10.1:2222")
		req.Header.Set("X-CSRF-Token", token)
		req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
		w := httptest.NewRecorder()
		handler.Action(w, req)
		if w.Code != http.StatusOK {
			t.Fatalf("action %q failed (%d): %s", act, w.Code, w.Body.String())
		}
	}

	delays := []time.Duration{0, 20 * time.Millisecond, 50 * time.Millisecond, 100 * time.Millisecond}
	for _, d := range delays {
		doAction("stop")
		if d > 0 {
			time.Sleep(d)
		}
		doAction("start")
		if cfg := svc.GetInternalConfig(); !cfg.Enabled {
			t.Fatalf("enabled=false after rapid stop->start (delay=%v)", d)
		}
		if st := svc.GetStatus(); !st.Running || !st.DirectOnline {
			t.Fatalf("expected running and direct_online after rapid stop->start (delay=%v), got %+v", d, st)
		}
	}
}

func TestTgWebProxy_CSRF_AuthDisabled(t *testing.T) {
	handler, _, _, sessionToken, _ := setupTestTgWebProxyHandler(t)
	checker := &fakeCSRFAuthChecker{enabled: false}
	handler.SetAuthChecker(checker)

	decodeCSRF := func(t *testing.T, body []byte) string {
		t.Helper()
		var res struct {
			Success bool `json:"success"`
			Data    struct {
				CSRFToken string `json:"csrf_token"`
			} `json:"data"`
			CSRFToken string `json:"csrf_token"`
		}
		if err := json.Unmarshal(body, &res); err != nil {
			t.Fatalf("unmarshal csrf response: %v (%s)", err, string(body))
		}
		tok := res.CSRFToken
		if tok == "" {
			tok = res.Data.CSRFToken
		}
		return tok
	}

	// 1. GetCSRFToken with valid Origin and NO cookie returns 200 and 64-char hex token.
	reqCSRF := httptest.NewRequest(http.MethodGet, "http://192.168.10.1:2222/api/servers/tgwebproxy/csrf", nil)
	reqCSRF.Host = "192.168.10.1:2222"
	reqCSRF.Header.Set("Origin", "http://192.168.10.1:2222")
	wCSRF := httptest.NewRecorder()
	handler.GetCSRFToken(wCSRF, reqCSRF)
	if wCSRF.Code != http.StatusOK {
		t.Fatalf("expected 200 on GetCSRFToken without cookie when auth disabled, got %d: %s", wCSRF.Code, wCSRF.Body.String())
	}
	token := decodeCSRF(t, wCSRF.Body.Bytes())
	if len(token) != 64 {
		t.Fatalf("expected 64-char hex token, got len=%d (%q)", len(token), token)
	}
	if _, err := hex.DecodeString(token); err != nil {
		t.Fatalf("expected valid hex token, decode error: %v", err)
	}

	// 2. GetCSRFToken with valid Origin and a stale/invalid cookie also returns 200.
	reqStale := httptest.NewRequest(http.MethodGet, "http://192.168.10.1:2222/api/servers/tgwebproxy/csrf", nil)
	reqStale.Host = "192.168.10.1:2222"
	reqStale.Header.Set("Origin", "http://192.168.10.1:2222")
	reqStale.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: "stale-expired-session"})
	wStale := httptest.NewRecorder()
	handler.GetCSRFToken(wStale, reqStale)
	if wStale.Code != http.StatusOK {
		t.Fatalf("expected 200 on GetCSRFToken with stale cookie when auth disabled, got %d: %s", wStale.Code, wStale.Body.String())
	}

	// 3. GetCSRFToken with missing Origin/Referer returns 403; foreign Origin returns 403.
	reqNoOrigin := httptest.NewRequest(http.MethodGet, "http://192.168.10.1:2222/api/servers/tgwebproxy/csrf", nil)
	reqNoOrigin.Host = "192.168.10.1:2222"
	wNoOrigin := httptest.NewRecorder()
	handler.GetCSRFToken(wNoOrigin, reqNoOrigin)
	if wNoOrigin.Code != http.StatusForbidden {
		t.Errorf("expected 403 on GetCSRFToken without Origin/Referer, got %d", wNoOrigin.Code)
	}

	reqForeign := httptest.NewRequest(http.MethodGet, "http://192.168.10.1:2222/api/servers/tgwebproxy/csrf", nil)
	reqForeign.Host = "192.168.10.1:2222"
	reqForeign.Header.Set("Origin", "http://evil-attacker.com")
	wForeign := httptest.NewRecorder()
	handler.GetCSRFToken(wForeign, reqForeign)
	if wForeign.Code != http.StatusForbidden {
		t.Errorf("expected 403 on GetCSRFToken with foreign Origin, got %d", wForeign.Code)
	}

	// 4. Negative CSRF checks on RevealSecret reject with 403 when auth is disabled.
	reqMutNoToken := httptest.NewRequest(http.MethodPost, "http://192.168.10.1:2222/api/servers/tgwebproxy/reveal", nil)
	reqMutNoToken.Host = "192.168.10.1:2222"
	reqMutNoToken.Header.Set("Origin", "http://192.168.10.1:2222")
	wMutNoToken := httptest.NewRecorder()
	handler.RevealSecret(wMutNoToken, reqMutNoToken)
	if wMutNoToken.Code != http.StatusForbidden {
		t.Errorf("expected 403 on RevealSecret without X-CSRF-Token, got %d", wMutNoToken.Code)
	}

	reqMutWrongToken := httptest.NewRequest(http.MethodPost, "http://192.168.10.1:2222/api/servers/tgwebproxy/reveal", nil)
	reqMutWrongToken.Host = "192.168.10.1:2222"
	reqMutWrongToken.Header.Set("Origin", "http://192.168.10.1:2222")
	reqMutWrongToken.Header.Set("X-CSRF-Token", "deadbeef")
	wMutWrongToken := httptest.NewRecorder()
	handler.RevealSecret(wMutWrongToken, reqMutWrongToken)
	if wMutWrongToken.Code != http.StatusForbidden {
		t.Errorf("expected 403 on RevealSecret with wrong X-CSRF-Token, got %d", wMutWrongToken.Code)
	}

	reqMutForeign := httptest.NewRequest(http.MethodPost, "http://192.168.10.1:2222/api/servers/tgwebproxy/reveal", nil)
	reqMutForeign.Host = "192.168.10.1:2222"
	reqMutForeign.Header.Set("Origin", "http://evil-attacker.com")
	reqMutForeign.Header.Set("X-CSRF-Token", token)
	wMutForeign := httptest.NewRecorder()
	handler.RevealSecret(wMutForeign, reqMutForeign)
	if wMutForeign.Code != http.StatusForbidden {
		t.Errorf("expected 403 on RevealSecret with foreign Origin, got %d", wMutForeign.Code)
	}

	// 5. RevealSecret with valid Origin + returned X-CSRF-Token and NO cookie returns 200.
	reqMutOK := httptest.NewRequest(http.MethodPost, "http://192.168.10.1:2222/api/servers/tgwebproxy/reveal", nil)
	reqMutOK.Host = "192.168.10.1:2222"
	reqMutOK.Header.Set("Origin", "http://192.168.10.1:2222")
	reqMutOK.Header.Set("X-CSRF-Token", token)
	wMutOK := httptest.NewRecorder()
	handler.RevealSecret(wMutOK, reqMutOK)
	if wMutOK.Code != http.StatusOK {
		t.Fatalf("expected 200 on RevealSecret without cookie when auth disabled, got %d: %s", wMutOK.Code, wMutOK.Body.String())
	}

	// 6. Flip auth enabled back to true: require session cookie and reject auth-disabled token.
	checker.enabled = true

	reqNoCookieAuthOn := httptest.NewRequest(http.MethodGet, "http://192.168.10.1:2222/api/servers/tgwebproxy/csrf", nil)
	reqNoCookieAuthOn.Host = "192.168.10.1:2222"
	reqNoCookieAuthOn.Header.Set("Origin", "http://192.168.10.1:2222")
	wNoCookieAuthOn := httptest.NewRecorder()
	handler.GetCSRFToken(wNoCookieAuthOn, reqNoCookieAuthOn)
	if wNoCookieAuthOn.Code != http.StatusUnauthorized {
		t.Errorf("expected 401 on GetCSRFToken without cookie when auth enabled, got %d", wNoCookieAuthOn.Code)
	}

	reqOldTokAuthOn := httptest.NewRequest(http.MethodPost, "http://192.168.10.1:2222/api/servers/tgwebproxy/reveal", nil)
	reqOldTokAuthOn.Host = "192.168.10.1:2222"
	reqOldTokAuthOn.Header.Set("Origin", "http://192.168.10.1:2222")
	reqOldTokAuthOn.Header.Set("X-CSRF-Token", token)
	reqOldTokAuthOn.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
	wOldTokAuthOn := httptest.NewRecorder()
	handler.RevealSecret(wOldTokAuthOn, reqOldTokAuthOn)
	if wOldTokAuthOn.Code != http.StatusForbidden {
		t.Errorf("expected 403 on RevealSecret with auth-disabled token when auth enabled, got %d", wOldTokAuthOn.Code)
	}
}

func postTgAction(t *testing.T, handler *TgWebProxyHandler, sessionToken, body string) *httptest.ResponseRecorder {
	t.Helper()
	token := getValidCSRFToken(t, handler, sessionToken)
	req := httptest.NewRequest(http.MethodPost, "http://192.168.10.1:2222/api/servers/tgwebproxy/action", bytes.NewBufferString(body))
	req.Host = "192.168.10.1:2222"
	req.Header.Set("Origin", "http://192.168.10.1:2222")
	req.Header.Set("X-CSRF-Token", token)
	req.Header.Set("Content-Type", "application/json")
	req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
	w := httptest.NewRecorder()
	handler.Action(w, req)
	return w
}

func revealSecretOf(t *testing.T, w *httptest.ResponseRecorder) string {
	t.Helper()
	var env struct {
		Data tgwebproxy.RevealData `json:"data"`
	}
	if err := json.Unmarshal(w.Body.Bytes(), &env); err != nil {
		t.Fatalf("decode reveal: %v: %s", err, w.Body.String())
	}
	return env.Data.Secret
}

// The reveal modal (#1254) edits/regenerates a user's secret and immediately
// re-reveals it. The limiter must count disclosures of a given secret, so a
// changed secret is revealable at once while a repeat of the same one is not.
func TestTgWebProxy_RevealAfterSecretChangeNotRateLimited(t *testing.T) {
	handler, svc, _, sessionToken, _ := setupTestTgWebProxyHandler(t)
	userID := svc.GetConfig().Users[0].ID

	w1 := httptest.NewRecorder()
	handler.RevealSecret(w1, newRevealRequest(t, handler, sessionToken, userID))
	if w1.Code != http.StatusOK {
		t.Fatalf("initial reveal: %d %s", w1.Code, w1.Body.String())
	}
	before := revealSecretOf(t, w1)

	for _, body := range []string{
		`{"action":"update_user","user_id":"` + userID + `","regenerate_secret":true}`,
		`{"action":"update_user","user_id":"` + userID + `","secret":"0123456789abcdef0123456789abcdef"}`,
	} {
		if w := postTgAction(t, handler, sessionToken, body); w.Code != http.StatusOK {
			t.Fatalf("action %s: %d %s", body, w.Code, w.Body.String())
		}
		w := httptest.NewRecorder()
		handler.RevealSecret(w, newRevealRequest(t, handler, sessionToken, userID))
		if w.Code != http.StatusOK {
			t.Fatalf("reveal right after %s: got %d, want 200: %s", body, w.Code, w.Body.String())
		}
		after := revealSecretOf(t, w)
		if after == before {
			t.Fatalf("reveal after %s returned the old secret", body)
		}
		before = after
	}

	// Same secret again within the window is still limited.
	wSame := httptest.NewRecorder()
	handler.RevealSecret(wSame, newRevealRequest(t, handler, sessionToken, userID))
	if wSame.Code != http.StatusTooManyRequests {
		t.Errorf("repeat reveal of unchanged secret: got %d, want 429", wSame.Code)
	}
}

// With no users left there is nothing to disclose: repeated empty reveals
// must not be rate limited into an error for the UI.
func TestTgWebProxy_RevealWithNoUsersNotRateLimited(t *testing.T) {
	handler, svc, _, sessionToken, _ := setupTestTgWebProxyHandler(t)
	userID := svc.GetConfig().Users[0].ID
	if w := postTgAction(t, handler, sessionToken, `{"action":"delete_user","user_id":"`+userID+`"}`); w.Code != http.StatusOK {
		t.Fatalf("delete last user: %d %s", w.Code, w.Body.String())
	}
	for i := 0; i < 2; i++ {
		w := httptest.NewRecorder()
		handler.RevealSecret(w, newRevealRequest(t, handler, sessionToken, ""))
		if w.Code != http.StatusOK || revealSecretOf(t, w) != "" {
			t.Fatalf("empty reveal #%d: %d %s", i+1, w.Code, w.Body.String())
		}
	}
}

func TestTgWebProxyAction_DeleteLastUserThenStopAndStartDoesNotResurrect(t *testing.T) {
	handler, svc, _, sessionToken, tempDir := setupTestTgWebProxyHandler(t)
	coord := serveringress.New(tempDir, nil, nil, svc)
	handler.SetCoordinator(coord)

	directPort := testutil.FreePort(t)
	listenPort := testutil.FreePort(t)
	epListenPort := testutil.FreePort(t)
	epAdminPort := testutil.FreePort(t)
	rawPort := testutil.FreePort(t)

	initialCfg := svc.GetInternalConfig()
	initialCfg.Enabled = true
	initialCfg.Scenario = tgwebproxy.ScenarioDirectFakeTLS
	initialCfg.DirectHost = "127.0.0.1"
	initialCfg.DirectPort = directPort
	initialCfg.ListenPort = listenPort
	initialCfg.AdminPort = epAdminPort
	initialCfg.Backend = (&net.TCPAddr{IP: net.ParseIP("127.0.0.1"), Port: rawPort}).String()
	initialCfg.Endpoints = []tgwebproxy.WebProxyEndpoint{{
		ID:          "ep-1",
		Hostname:    "tg.example.com",
		ListenPort:  epListenPort,
		AdminPort:   epAdminPort,
		IsCDN:       true,
		CarrierMode: tgwebproxy.DefaultCarrierMode,
	}}
	if err := coord.ApplyTelegramConfig(context.Background(), initialCfg); err != nil {
		t.Fatalf("initial ApplyTelegramConfig: %v", err)
	}
	t.Cleanup(func() {
		_ = coord.SetTelegramEnabled(context.Background(), false)
	})

	decodeUsers := func(t *testing.T, body []byte) []tgwebproxy.TelegramUser {
		t.Helper()
		var env struct {
			Data tgwebproxy.Status `json:"data"`
		}
		if err := json.Unmarshal(body, &env); err != nil {
			t.Fatalf("decode action status: %v: %s", err, string(body))
		}
		return env.Data.Users
	}

	userID := svc.GetConfig().Users[0].ID
	wDel := postTgAction(t, handler, sessionToken, `{"action":"delete_user","user_id":"`+userID+`"}`)
	if wDel.Code != http.StatusOK {
		t.Fatalf("delete_user failed (%d): %s", wDel.Code, wDel.Body.String())
	}
	if users := decodeUsers(t, wDel.Body.Bytes()); len(users) != 0 {
		t.Fatalf("expected 0 users after delete_user, got %+v", users)
	}
	if cfg := svc.GetInternalConfig(); cfg.Secret != "" || len(cfg.ActiveSecrets()) != 0 {
		t.Fatalf("expected cleared secret after delete_user, got %+v", cfg)
	}

	wStop := postTgAction(t, handler, sessionToken, `{"action":"stop"}`)
	if wStop.Code != http.StatusOK {
		t.Fatalf("stop action failed (%d): %s", wStop.Code, wStop.Body.String())
	}
	if users := decodeUsers(t, wStop.Body.Bytes()); len(users) != 0 {
		t.Fatalf("stop resurrected users: %+v", users)
	}
	if cfg := svc.GetInternalConfig(); cfg.Enabled || cfg.Secret != "" || len(cfg.ActiveSecrets()) != 0 {
		t.Fatalf("expected disabled config with empty secret after stop, got %+v", cfg)
	}

	wStart := postTgAction(t, handler, sessionToken, `{"action":"start"}`)
	if wStart.Code != http.StatusOK {
		t.Fatalf("start action failed (%d): %s", wStart.Code, wStart.Body.String())
	}
	if users := decodeUsers(t, wStart.Body.Bytes()); len(users) != 0 {
		t.Fatalf("start resurrected users: %+v", users)
	}
	if cfg := svc.GetInternalConfig(); !cfg.Enabled || cfg.Secret != "" || len(cfg.ActiveSecrets()) != 0 {
		t.Fatalf("expected enabled config with empty secret after start, got %+v", cfg)
	}

	wRot := postTgAction(t, handler, sessionToken, `{"action":"rotate_secret"}`)
	if wRot.Code != http.StatusNotFound {
		t.Fatalf("expected 404 Not Found on rotate_secret with 0 users, got %d: %s", wRot.Code, wRot.Body.String())
	}
	if users := svc.GetStatus().Users; len(users) != 0 {
		t.Fatalf("rotate_secret with 0 users mutated users: %+v", users)
	}
}

func TestTgWebProxy_UpdateConfig_InvalidDirectPortReturns400(t *testing.T) {
	handler, _, _, sessionToken, _ := setupTestTgWebProxyHandler(t)
	token := getValidCSRFToken(t, handler, sessionToken)

	for _, body := range []string{
		`{"scenario":"direct_fake_tls","direct_port":2222}`,
		`{"scenario":"direct_fake_tls","direct_port":443}`,
	} {
		req := httptest.NewRequest(http.MethodPut, "http://192.168.10.1:2222/api/servers/tgwebproxy", bytes.NewReader([]byte(body)))
		req.Host = "192.168.10.1:2222"
		req.Header.Set("Origin", "http://192.168.10.1:2222")
		req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
		req.Header.Set("X-CSRF-Token", token)

		w := httptest.NewRecorder()
		handler.UpdateConfig(w, req)
		if w.Code != http.StatusBadRequest {
			t.Fatalf("body=%s: expected 400 Bad Request, got %d: %s", body, w.Code, w.Body.String())
		}
	}
}

// Мутация: убрать ErrInvalidDirectPort из Action → 500.
func TestTgWebProxyAction_StartWithStoredInvalidPortReturns400(t *testing.T) {
	handler, svc, _, sessionToken, tempDir := setupTestTgWebProxyHandler(t)
	cfgPath := filepath.Join(tempDir, "tproxy", "tgwebproxy-settings.json")
	cfg := svc.GetInternalConfig()
	cfg.DirectPort = 443
	data, err := json.Marshal(cfg)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(cfgPath, data, 0600); err != nil {
		t.Fatal(err)
	}
	legacy := tgwebproxy.New(tempDir, nil)
	legacy.SetRuntimeDCProbeForTest(func(string) bool { return true })
	t.Cleanup(func() { _ = legacy.Close() })
	handler.svc = legacy

	for _, coord := range []*serveringress.Coordinator{nil, serveringress.New(tempDir, nil, nil, legacy)} {
		handler.coord = nil
		if coord != nil {
			handler.SetCoordinator(coord)
		}
		w := postTgAction(t, handler, sessionToken, `{"action":"start"}`)
		if w.Code != http.StatusBadRequest || !strings.Contains(w.Body.String(), "Смените прямой порт") {
			t.Fatalf("coord=%v: ждали 400 с подсказкой, получили %d: %s", coord != nil, w.Code, w.Body.String())
		}
		if coord != nil {
			if need, reason := coord.IsRecoveryRequired(); need {
				t.Fatalf("отказ по порту увёл координатор в восстановление: %s", reason)
			}
		}
	}
}

// Мутация: звать UpdateConfig и при присланном direct_host → адрес не снимается.
func TestTgWebProxy_UpdateConfig_EmptyDirectHostClears(t *testing.T) {
	handler, svc, _, sessionToken, _ := setupTestTgWebProxyHandler(t)
	put := func(body string) {
		t.Helper()
		req := httptest.NewRequest(http.MethodPut, "http://192.168.10.1:2222/api/servers/tgwebproxy", strings.NewReader(body))
		req.Host = "192.168.10.1:2222"
		req.Header.Set("Origin", "http://192.168.10.1:2222")
		req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
		req.Header.Set("X-CSRF-Token", getValidCSRFToken(t, handler, sessionToken))
		w := httptest.NewRecorder()
		handler.UpdateConfig(w, req)
		if w.Code != http.StatusOK {
			t.Fatalf("%s: %d %s", body, w.Code, w.Body.String())
		}
	}
	put(`{"direct_host":"203.0.113.10","tls_domain":"www.example.com"}`)
	put(`{"tls_domain":"www.example.org"}`)
	if got := svc.GetConfig().DirectHost; got != "203.0.113.10" {
		t.Fatalf("поле не прислали, адрес изменился: %q", got)
	}
	put(`{"direct_host":""}`)
	if got := svc.GetConfig(); got.DirectHost != "" || got.TlsDomain != "www.example.org" {
		t.Fatalf("адрес не снят: %+v", got)
	}
}

// Recovery is reported by code, not by the English message text: the client
// shows its own localized message. A leftover journal makes the save itself
// fail with ErrJournalPending (and puts the service into recovery); later calls
// get ErrRecoveryRequired. Both must carry RECOVERY_REQUIRED.
func TestTgWebProxy_RecoveryErrorsCarryCode(t *testing.T) {
	handler, _, _, sessionToken, tempDir := setupTestTgWebProxyHandler(t)
	token := getValidCSRFToken(t, handler, sessionToken)
	if err := os.WriteFile(filepath.Join(tempDir, "tproxy", "transaction.json"), []byte(`{"txid":"A","phase":"applying"}`), 0600); err != nil {
		t.Fatal(err)
	}

	send := func(method, path, body string, h func(http.ResponseWriter, *http.Request)) *httptest.ResponseRecorder {
		req := httptest.NewRequest(method, "http://192.168.10.1:2222"+path, bytes.NewReader([]byte(body)))
		req.Host = "192.168.10.1:2222"
		req.Header.Set("Origin", "http://192.168.10.1:2222")
		req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
		req.Header.Set("X-CSRF-Token", token)
		w := httptest.NewRecorder()
		h(w, req)
		return w
	}
	check := func(name string, w *httptest.ResponseRecorder) {
		t.Helper()
		var res struct {
			Code string `json:"code"`
		}
		_ = json.Unmarshal(w.Body.Bytes(), &res)
		if w.Code != http.StatusServiceUnavailable || res.Code != "RECOVERY_REQUIRED" {
			t.Errorf("%s: want 503 RECOVERY_REQUIRED, got %d %s", name, w.Code, w.Body.String())
		}
	}

	check("update (journal pending)", send(http.MethodPut, "/api/servers/tgwebproxy", `{"tls_domain":"www.example.org"}`, handler.UpdateConfig))
	check("update (recovery)", send(http.MethodPut, "/api/servers/tgwebproxy", `{"tls_domain":"www.example.net"}`, handler.UpdateConfig))
	check("action", send(http.MethodPost, "/api/servers/tgwebproxy/action", `{"action":"stop"}`, handler.Action))
	check("reveal", send(http.MethodPost, "/api/servers/tgwebproxy/reveal", `{}`, handler.RevealSecret))
}

// headerProbe отмечает, было ли событие в шине к моменту записи ответа.
type headerProbe struct {
	http.ResponseWriter
	ch       <-chan events.Event
	pendingN int
}

func (p *headerProbe) WriteHeader(code int) {
	p.pendingN = len(p.ch)
	p.ResponseWriter.WriteHeader(code)
}

// Отказ «нужно восстановление» меняет состояние на странице (плашка
// восстановления): подсказка servers.ingress уходит до ответа, иначе
// страница узнала бы о восстановлении только со следующей правкой.
func TestTgWebProxy_RecoveryPublishesIngressBeforeReply(t *testing.T) {
	handler, _, _, sessionToken, tempDir := setupTestTgWebProxyHandler(t)
	bus := events.NewBus()
	handler.SetEventBus(bus)
	_, ch, unsub := bus.Subscribe()
	defer unsub()
	token := getValidCSRFToken(t, handler, sessionToken)
	if err := os.WriteFile(filepath.Join(tempDir, "tproxy", "transaction.json"), []byte(`{"txid":"A","phase":"applying"}`), 0600); err != nil {
		t.Fatal(err)
	}
	send := func(method, path, body string, h func(http.ResponseWriter, *http.Request)) *headerProbe {
		req := httptest.NewRequest(method, "http://192.168.10.1:2222"+path, bytes.NewReader([]byte(body)))
		req.Host = "192.168.10.1:2222"
		req.Header.Set("Origin", "http://192.168.10.1:2222")
		req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
		req.Header.Set("X-CSRF-Token", token)
		p := &headerProbe{ResponseWriter: httptest.NewRecorder(), ch: ch}
		h(p, req)
		return p
	}
	expectIngress := func(name string, p *headerProbe) {
		t.Helper()
		if code := p.ResponseWriter.(*httptest.ResponseRecorder).Code; code != http.StatusServiceUnavailable {
			t.Fatalf("%s: want 503, got %d", name, code)
		}
		if p.pendingN == 0 {
			t.Fatalf("%s: к ответу подсказки servers.ingress не было", name)
		}
		ev := <-ch
		data, _ := ev.Data.(events.ResourceInvalidatedEvent)
		if ev.Type != events.EventResourceInvalidated || data.Resource != events.ResourceServersIngress {
			t.Fatalf("%s: event = %+v", name, ev)
		}
	}
	expectIngress("update (journal pending)", send(http.MethodPut, "/api/servers/tgwebproxy", `{"tls_domain":"www.example.org"}`, handler.UpdateConfig))
	// Дальше сервис уже в восстановлении: отказ ничего не меняет, подсказка не нужна.
	for _, c := range []struct {
		name, path, body string
		h                func(http.ResponseWriter, *http.Request)
	}{
		{"action", "/api/servers/tgwebproxy/action", `{"action":"stop"}`, handler.Action},
		{"reveal", "/api/servers/tgwebproxy/reveal", `{}`, handler.RevealSecret},
	} {
		name, p := c.name, send(http.MethodPost, c.path, c.body, c.h)
		if code := p.ResponseWriter.(*httptest.ResponseRecorder).Code; code != http.StatusServiceUnavailable {
			t.Fatalf("%s: want 503, got %d", name, code)
		}
		if n := len(ch); n != 0 {
			t.Fatalf("%s: plain recovery refusal published %d events", name, n)
		}
	}
}

// «Повторить восстановление»: та же сверка журнала, что на старте. Помогла —
// восстановление снято, подсказка ушла; не помогла — 503 RECOVERY_REQUIRED.
func TestTgWebProxy_RetryRecovery(t *testing.T) {
	handler, svc, _, sessionToken, tempDir := setupTestTgWebProxyHandler(t)
	bus := events.NewBus()
	handler.SetEventBus(bus)
	_, ch, unsub := bus.Subscribe()
	defer unsub()
	token := getValidCSRFToken(t, handler, sessionToken)
	journal := filepath.Join(tempDir, "tproxy", "transaction.json")
	send := func(method, path, body string, h func(http.ResponseWriter, *http.Request), csrf string) *httptest.ResponseRecorder {
		req := httptest.NewRequest(method, "http://192.168.10.1:2222"+path, bytes.NewReader([]byte(body)))
		req.Host = "192.168.10.1:2222"
		req.Header.Set("Origin", "http://192.168.10.1:2222")
		req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
		req.Header.Set("X-CSRF-Token", csrf)
		w := httptest.NewRecorder()
		h(w, req)
		return w
	}
	retry := func(csrf string) *httptest.ResponseRecorder {
		return send(http.MethodPost, "/api/servers/tgwebproxy/retry-recovery", ``, handler.RetryRecovery, csrf)
	}
	drain := func() {
		for len(ch) > 0 {
			<-ch
		}
	}

	if w := retry("bad"); w.Code != http.StatusForbidden {
		t.Fatalf("no CSRF: want 403, got %d", w.Code)
	}

	// Испорченный журнал: сверка не помогает.
	if err := os.WriteFile(journal, []byte(`{`), 0600); err != nil {
		t.Fatal(err)
	}
	send(http.MethodPut, "/api/servers/tgwebproxy", `{"tls_domain":"www.example.org"}`, handler.UpdateConfig, token)
	if !svc.GetStatus().RecoveryRequired {
		t.Fatal("precondition: not in recovery")
	}
	drain()
	w := retry(token)
	var res struct {
		Code string `json:"code"`
	}
	_ = json.Unmarshal(w.Body.Bytes(), &res)
	if w.Code != http.StatusServiceUnavailable || res.Code != "RECOVERY_REQUIRED" {
		t.Fatalf("failed retry: want 503 RECOVERY_REQUIRED, got %d %s", w.Code, w.Body.String())
	}
	if !svc.GetStatus().RecoveryRequired {
		t.Fatal("failed retry cleared recovery")
	}

	// Журнал без изменённых файлов: сверка откатывает и убирает его.
	if err := os.WriteFile(journal, []byte(`{"txid":"A","phase":"applying"}`), 0600); err != nil {
		t.Fatal(err)
	}
	drain()
	if w := retry(token); w.Code != http.StatusOK {
		t.Fatalf("retry: want 200, got %d %s", w.Code, w.Body.String())
	}
	if svc.GetStatus().RecoveryRequired {
		t.Fatal("recovery not cleared")
	}
	if len(ch) == 0 {
		t.Fatal("no servers.ingress hint after retry")
	}
	ev := <-ch
	if data, _ := ev.Data.(events.ResourceInvalidatedEvent); data.Resource != events.ResourceServersIngress {
		t.Fatalf("event = %+v", ev)
	}
}

// Отказ проверки настроек — 4xx с прежним текстом, настройки не меняются. Порт
// нашей службы внешнему бэкенду не отдают ни здесь, ни при смене порта службы.
func TestTgWebProxy_UpdateConfig_BadPorts(t *testing.T) {
	handler, svc, _, sessionToken, tempDir := setupTestTgWebProxyHandler(t)
	backendPort, muxPort, dispPort, adminPort := testutil.FreePort(t), testutil.FreePort(t), testutil.FreePort(t), testutil.FreePort(t)
	cfg := svc.GetInternalConfig()
	cfg.Scenario = tgwebproxy.ScenarioCDNHTTP
	cfg.Backend = fmt.Sprintf("127.0.0.1:%d", testutil.FreePort(t))
	endpoints := func(port int) []tgwebproxy.WebProxyEndpoint {
		return []tgwebproxy.WebProxyEndpoint{{ID: "ep-1", Hostname: "tg.example.com", ListenPort: port, IsCDN: true, Enabled: true, ExternalBackend: true}}
	}
	cfg.Endpoints = endpoints(backendPort)
	if err := svc.UpdateConfig(cfg); err != nil {
		t.Fatal(err)
	}
	if err := svc.ApplyManagedIngress(tgwebproxy.ManagedIngressConfig{Enabled: true, ListenPort: muxPort, PublicHostname: "tg.example.com"}); err != nil {
		t.Fatal(err)
	}
	listen := fmt.Sprintf("127.0.0.1:%d", dispPort)
	disp := cdndispatcher.New(cdndispatcher.Config{ListenAddr: listen})
	vless := vlessserver.New(tempDir, nil)
	coord := serveringress.New(tempDir, vless, disp, svc)
	handler.SetCoordinator(coord)
	handler.SetAdminPortProvider(func() int { return adminPort })

	for name, tc := range map[string]struct {
		port     int
		device   string
		upstream string
		code     int
		text     string
	}{
		"порт мультиплексора": {port: muxPort, code: http.StatusBadRequest, text: "failed to update config: endpoint"},
		"порт роутера":        {port: 79, code: http.StatusConflict, text: "служебный порт роутера"},
		"нет выхода":          {port: backendPort, device: "awgm-none0", code: http.StatusBadRequest, text: "failed to update config: egress validation failed"},
		"нет канала выхода":   {port: backendPort, upstream: "awgm-none0", code: http.StatusBadRequest, text: "failed to update config: egress validation failed"},
		"порт диспетчера":     {port: dispPort, code: http.StatusConflict, text: "диспетчер"},
		"порт VLESS":          {port: 9008, code: http.StatusConflict, text: "VLESS"},
		"порт панели":         {port: adminPort, code: http.StatusConflict, text: "панель"},
	} {
		body := cfg
		body.ListenPort, body.Endpoints, body.UpstreamDevice = muxPort, endpoints(tc.port), tc.device
		if tc.upstream != "" {
			body.Upstreams = []tgwebproxy.UpstreamSpec{{ID: "u", Type: tgwebproxy.UpstreamTypeDirect, Device: tc.upstream, Weight: 1, Enabled: true}}
		}
		data, err := json.Marshal(body)
		if err != nil {
			t.Fatal(err)
		}
		req := httptest.NewRequest(http.MethodPut, "http://192.168.10.1:2222/api/servers/tgwebproxy", bytes.NewReader(data))
		req.Host = "192.168.10.1:2222"
		req.Header.Set("Origin", "http://192.168.10.1:2222")
		req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
		req.Header.Set("X-CSRF-Token", getValidCSRFToken(t, handler, sessionToken))
		w := httptest.NewRecorder()
		handler.UpdateConfig(w, req)
		if w.Code != tc.code || !strings.Contains(w.Body.String(), tc.text) {
			t.Errorf("%s: ждали %d с %q, получили %d: %s", name, tc.code, tc.text, w.Code, w.Body.String())
		}
		if got := svc.GetConfig().Endpoints[0].ListenPort; got != backendPort {
			t.Fatalf("%s: порт бэкенда стал %d", name, got)
		}
	}

	for name, tc := range map[string]struct {
		handle http.HandlerFunc
		body   string
	}{
		"карточка диспетчера": {NewIngressDispatcherHandler(coord, disp, vless).UpdateDispatcherConfig, fmt.Sprintf(`{"listen_addr":"127.0.0.1:%d"}`, backendPort)},
		"настройки VLESS":     {NewVlessServerHandler(vless, coord).UpdateConfig, fmt.Sprintf(`{"enabled":true,"listen_port":%d}`, backendPort)},
	} {
		w := httptest.NewRecorder()
		tc.handle(w, httptest.NewRequest(http.MethodPut, "/", strings.NewReader(tc.body)))
		if w.Code != http.StatusConflict || !strings.Contains(w.Body.String(), "внешний бэкенд домена tg.example.com") {
			t.Errorf("%s: ждали 409 с доменом, получили %d: %s", name, w.Code, w.Body.String())
		}
	}
	if got := disp.GetConfig().ListenAddr; got != listen {
		t.Errorf("диспетчер переехал на %s", got)
	}
}

// Сохранение доменов через API: public_hostname прежней формы — первый домен, а в
// настройке остаются все домены с маршрутом. Имя, чей маршрут Telegram ведёт на
// другой адрес, — 409, и настройки не меняются.
func TestTgWebProxy_UpdateConfig_Domains(t *testing.T) {
	handler, svc, _, sessionToken, tempDir := setupTestTgWebProxyHandler(t)
	disp := cdndispatcher.New(cdndispatcher.Config{ListenAddr: "127.0.0.1:9009", Routes: []cdndispatcher.CDNRouteRule{
		{Domain: "busy.example.com", RouteTelegram: true, TelegramTarget: "http://127.0.0.1:9099", Enabled: true},
	}})
	handler.SetCoordinator(serveringress.New(tempDir, nil, disp, svc))
	for _, tc := range []struct {
		second string
		code   int
	}{{"two.example.com", http.StatusOK}, {"busy.example.com", http.StatusConflict}, {"bad host", http.StatusBadRequest}} {
		body := fmt.Sprintf(`{"scenario":"cdn_http","public_hostname":"one.example.com","endpoints":[{"id":"a","hostname":"one.example.com","listen_port":8084,"enabled":true},{"id":"b","hostname":%q,"listen_port":18084,"enabled":true}]}`, tc.second)
		req := httptest.NewRequest(http.MethodPut, "http://192.168.10.1:2222/api/servers/tgwebproxy", strings.NewReader(body))
		req.Host = "192.168.10.1:2222"
		req.Header.Set("Origin", "http://192.168.10.1:2222")
		req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
		req.Header.Set("X-CSRF-Token", getValidCSRFToken(t, handler, sessionToken))
		w := httptest.NewRecorder()
		handler.UpdateConfig(w, req)
		if w.Code != tc.code || (tc.code != http.StatusOK && !strings.Contains(w.Body.String(), tc.second)) {
			t.Errorf("%s: %d %s", tc.second, w.Code, w.Body.String())
		}
		if got := svc.GetConfig(); got.PublicHostname != "one.example.com,two.example.com" || len(got.Endpoints) != 2 || got.Endpoints[1].Hostname != "two.example.com" {
			t.Fatalf("%s: сохранено %q %+v", tc.second, got.PublicHostname, got.Endpoints)
		}
		if got := disp.GetConfig().Routes; tc.code != http.StatusOK && len(got) != 1 {
			t.Errorf("%s: после отказа маршруты %+v", tc.second, got)
		}
	}
}

// Новый порт мультиплексора доходит до диспетчера и переживает перезапуск, а
// отказ оставляет обоих на прежнем: запрос через диспетчер отвечает всегда.
func TestTgWebProxy_UpdateConfig_ListenPortReachesDispatcher(t *testing.T) {
	handler, svc, _, sessionToken, tempDir := setupTestTgWebProxyHandler(t)
	backend := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("X-Owner", "backend")
	}))
	defer backend.Close()

	oldPort, newPort, dispPort, adminPort := testutil.FreePort(t), testutil.FreePort(t), testutil.FreePort(t), testutil.FreePort(t)
	target := func(port int) string { return fmt.Sprintf("http://127.0.0.1:%d", port) }
	cfg := svc.GetInternalConfig()
	cfg.Scenario = tgwebproxy.ScenarioCDNHTTP
	cfg.Backend = fmt.Sprintf("127.0.0.1:%d", testutil.FreePort(t))
	cfg.Endpoints = []tgwebproxy.WebProxyEndpoint{{
		ID: "ep-1", Hostname: "tg.example.com", ListenPort: backend.Listener.Addr().(*net.TCPAddr).Port,
		IsCDN: true, Enabled: true, ExternalBackend: true,
	}}
	if err := svc.UpdateConfig(cfg); err != nil {
		t.Fatalf("UpdateConfig: %v", err)
	}
	if err := svc.ApplyManagedIngress(tgwebproxy.ManagedIngressConfig{Enabled: true, ListenPort: oldPort, PublicHostname: "tg.example.com"}); err != nil {
		t.Fatalf("ApplyManagedIngress: %v", err)
	}

	startDispatcher := func(cfg cdndispatcher.Config) *cdndispatcher.Dispatcher {
		t.Helper()
		disp := cdndispatcher.NewWithDataDir(tempDir, cfg)
		if err := disp.Start(); err != nil {
			t.Fatalf("диспетчер: %v", err)
		}
		t.Cleanup(func() { _ = disp.Stop() })
		return disp
	}
	disp := startDispatcher(cdndispatcher.Config{
		Enabled:       true,
		ListenAddr:    fmt.Sprintf("127.0.0.1:%d", dispPort),
		TgTarget:      target(oldPort),
		DefaultAction: "404",
		Routes:        []cdndispatcher.CDNRouteRule{{ID: "r", Domain: "tg.example.com", RouteTelegram: true, Enabled: true}},
	})
	handler.SetCoordinator(serveringress.New(tempDir, nil, disp, svc))
	handler.SetAdminPortProvider(func() int { return adminPort })

	check := func(step string, disp *cdndispatcher.Dispatcher, port int) {
		t.Helper()
		if got := svc.GetConfig().ListenPort; got != port {
			t.Errorf("%s: порт мультиплексора %d, ждали %d", step, got, port)
		}
		if got := disp.GetConfig().TgTarget; got != target(port) {
			t.Errorf("%s: диспетчер ведёт на %s, ждали %s", step, got, target(port))
		}
		req, err := http.NewRequest(http.MethodGet, target(dispPort)+"/", nil)
		if err != nil {
			t.Fatal(err)
		}
		req.Host = "tg.example.com"
		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatalf("%s: %v", step, err)
		}
		_ = resp.Body.Close()
		if resp.StatusCode != http.StatusOK || resp.Header.Get("X-Owner") != "backend" {
			t.Errorf("%s: через диспетчер ответ %d", step, resp.StatusCode)
		}
	}
	put := func(port int) *httptest.ResponseRecorder {
		t.Helper()
		body := cfg
		body.ListenPort = port
		data, err := json.Marshal(body)
		if err != nil {
			t.Fatal(err)
		}
		req := httptest.NewRequest(http.MethodPut, "http://192.168.10.1:2222/api/servers/tgwebproxy", bytes.NewReader(data))
		req.Host = "192.168.10.1:2222"
		req.Header.Set("Origin", "http://192.168.10.1:2222")
		req.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: sessionToken})
		req.Header.Set("X-CSRF-Token", getValidCSRFToken(t, handler, sessionToken))
		w := httptest.NewRecorder()
		handler.UpdateConfig(w, req)
		return w
	}
	check("начало", disp, oldPort)

	for name, port := range map[string]int{"порт диспетчера": dispPort, "порт панели": adminPort} {
		if w := put(port); w.Code != http.StatusConflict || !strings.Contains(w.Body.String(), "порт занят") {
			t.Errorf("%s: ждали 409 с пояснением, получили %d: %s", name, w.Code, w.Body.String())
		}
		check(name, disp, oldPort)
	}

	busy, err := proxyutil.Listen(fmt.Sprintf("127.0.0.1:%d", newPort))
	if err != nil {
		t.Fatal(err)
	}
	if w := put(newPort); w.Code != http.StatusInternalServerError {
		t.Errorf("чужой слушатель на порту: %d: %s", w.Code, w.Body.String())
	}
	check("отказ сервиса", disp, oldPort)
	_ = busy.Close()

	if w := put(newPort); w.Code != http.StatusOK {
		t.Fatalf("смена порта: %d: %s", w.Code, w.Body.String())
	}
	check("смена порта", disp, newPort)
	if w := put(0); w.Code != http.StatusOK {
		t.Fatalf("порт не прислан: %d: %s", w.Code, w.Body.String())
	}
	check("порт не прислан", disp, newPort)

	// Перезапуск панели: настройка диспетчера собирается из его файла.
	if err := disp.Stop(); err != nil {
		t.Fatal(err)
	}
	restarted := cdndispatcher.NewWithDataDir(tempDir, cdndispatcher.Config{ListenAddr: ":9009", TgTarget: target(8085)})
	if err := serveringress.New(tempDir, nil, restarted, nil).HydrateDispatcherRoutes(t.Context()); err != nil {
		t.Fatal(err)
	}
	check("перезапуск", startDispatcher(restarted.GetConfig()), newPort)
}
