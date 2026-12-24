package tgwebproxy

import (
	"bufio"
	"bytes"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"strconv"
	"strings"
	"sync"
	"testing"
	"testing/synctest"
	"time"

	"github.com/hoaxisr/awg-manager/internal/testutil"
)

func TestMux_RoutingAndHostRewrite(t *testing.T) {
	var recHost1, recHost2 string

	backend1 := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		recHost1 = r.Host
		w.Header().Set("X-Backend", "1")
		_, _ = w.Write([]byte("backend1 ok"))
	}))
	defer backend1.Close()

	backend2 := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		recHost2 = r.Host
		w.Header().Set("X-Backend", "2")
		_, _ = w.Write([]byte("backend2 ok"))
	}))
	defer backend2.Close()

	u1, _ := url.Parse(backend1.URL)
	port1, _ := strconv.Atoi(u1.Port())

	u2, _ := url.Parse(backend2.URL)
	port2, _ := strconv.Atoi(u2.Port())

	secret := "ccf3c7a5a1112dcfa6fcb5365fe74028"
	host1 := "xy.example.com"
	host2 := "edge.example.com"

	token1 := DeriveBridgeToken(host1, secret)
	token2 := DeriveBridgeToken(host2, secret)

	if token1 == "" || token2 == "" || token1 == token2 {
		t.Fatalf("tokens invalid: t1=%q, t2=%q", token1, token2)
	}

	endpoints := []WebProxyEndpoint{
		{
			ID:         "ep1",
			Hostname:   host1,
			ListenPort: port1,
			AdminPort:  8086,
			IsCDN:      false,
			Enabled:    true,
		},
		{
			ID:         "ep2",
			Hostname:   host2,
			ListenPort: port2,
			AdminPort:  8089,
			IsCDN:      true,
			Enabled:    true,
		},
	}

	mux := NewMux()
	mux.Update(endpoints, secret)

	// Test 1: Route by bridge token for host1
	req1 := httptest.NewRequest(http.MethodGet, "/?bridge="+token1, nil)
	rec1 := httptest.NewRecorder()
	mux.ServeHTTP(rec1, req1)
	if rec1.Header().Get("X-Backend") != "1" {
		t.Fatalf("expected backend 1, got %q", rec1.Header().Get("X-Backend"))
	}
	if recHost1 != host1 {
		t.Fatalf("expected host %q at backend 1, got %q", host1, recHost1)
	}

	// Test 2: Route by bridge token for host2
	req2 := httptest.NewRequest(http.MethodGet, "/?bridge="+token2, nil)
	rec2 := httptest.NewRecorder()
	mux.ServeHTTP(rec2, req2)
	if rec2.Header().Get("X-Backend") != "2" {
		t.Fatalf("expected backend 2, got %q", rec2.Header().Get("X-Backend"))
	}
	if recHost2 != host2 {
		t.Fatalf("expected host %q at backend 2, got %q", host2, recHost2)
	}

	// Test 3: Route by CDN header (even if Host header says host1, as CDN edge rewrites it)
	req3 := httptest.NewRequest(http.MethodGet, "/api/v1/session?b=token", nil)
	req3.Host = host1
	req3.Header.Set("X-Cdn2-Request-Id", "trace-12345")
	rec3 := httptest.NewRecorder()
	mux.ServeHTTP(rec3, req3)
	if rec3.Header().Get("X-Backend") != "2" {
		t.Fatalf("expected CDN request to route to backend 2, got %q", rec3.Header().Get("X-Backend"))
	}
	if recHost2 != host2 {
		t.Fatalf("expected host %q at backend 2, got %q", host2, recHost2)
	}

	// Test 4: Route direct cloud request by Host
	req4 := httptest.NewRequest(http.MethodGet, "/api/v1/session?b=token", nil)
	req4.Host = host1
	rec4 := httptest.NewRecorder()
	mux.ServeHTTP(rec4, req4)
	if rec4.Header().Get("X-Backend") != "1" {
		t.Fatalf("expected host1 request to route to backend 1, got %q", rec4.Header().Get("X-Backend"))
	}
	if recHost1 != host1 {
		t.Fatalf("expected host %q at backend 1, got %q", host1, recHost1)
	}

	// Test 5: the endpoint is selected by Host only
	for _, c := range []struct{ host, header, want string }{{host1, host2, "1"}, {host2, host1, "2"}} {
		req := httptest.NewRequest(http.MethodGet, "/", nil)
		req.Host = c.host
		req.Header.Set("X-Forwarded-Host", c.header)
		rec := httptest.NewRecorder()
		mux.ServeHTTP(rec, req)
		if got := rec.Header().Get("X-Backend"); got != c.want {
			t.Errorf("Host %s: backend %q, want %q", c.host, got, c.want)
		}
	}
}

func TestMux_Lifecycle(t *testing.T) {
	mux := NewMux()
	// Start on loopback high port
	port := 38445
	err := mux.Start(port, nil, "ccf3c7a5a1112dcfa6fcb5365fe74028")
	if err != nil {
		t.Fatalf("start failed: %v", err)
	}
	if !mux.IsRunning() {
		t.Fatalf("expected running")
	}

	// Connect to verify listening
	resp, err := http.Get(fmt.Sprintf("http://127.0.0.1:%d/", port))
	if err == nil {
		body, _ := io.ReadAll(resp.Body)
		_ = resp.Body.Close()
		_ = body
	}

	if err := mux.Stop(); err != nil {
		t.Fatalf("stop failed: %v", err)
	}
	if mux.IsRunning() {
		t.Fatalf("expected stopped")
	}
}

func TestMux_SessionResilienceAndClientAffinity(t *testing.T) {
	backend1 := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Query().Get("b") == "edge-boot" {
			http.NotFound(w, r)
			return
		}
		w.Header().Set("X-Backend", "1")
		w.Header().Set("X-Session-Token", "sess-backend-1")
		_, _ = w.Write([]byte("backend1 ok"))
	}))
	defer backend1.Close()

	backend2 := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("X-Backend", "2")
		w.Header().Set("X-Session-Token", "sess-backend-2")
		_, _ = w.Write([]byte("backend2 ok"))
	}))
	defer backend2.Close()

	u1, _ := url.Parse(backend1.URL)
	port1, _ := strconv.Atoi(u1.Port())

	u2, _ := url.Parse(backend2.URL)
	port2, _ := strconv.Atoi(u2.Port())

	secret := "ccf3c7a5a1112dcfa6fcb5365fe74028"
	host1 := "origin.example.test"
	host2 := "edge.example.test"

	token2 := DeriveBridgeToken(host2, secret)

	endpoints := []WebProxyEndpoint{
		{ID: "ep1", Hostname: host1, ListenPort: port1, IsCDN: true, Enabled: true},
		{ID: "ep2", Hostname: host2, ListenPort: port2, IsCDN: true, Enabled: true},
	}

	mux := NewMux()
	mux.Update(endpoints, secret)

	// 1. Client loads bridge for ep2
	reqBridge := httptest.NewRequest(http.MethodGet, "/?bridge="+token2, nil)
	reqBridge.Header.Set("X-Real-IP", "203.0.113.5")
	recBridge := httptest.NewRecorder()
	mux.ServeHTTP(recBridge, reqBridge)
	if recBridge.Header().Get("X-Backend") != "2" {
		t.Fatalf("expected bridge to route to backend 2, got %q", recBridge.Header().Get("X-Backend"))
	}

	// 2. Client calls session with Host rewritten to host1 (as Selectel CDN does when using KeenDNS origin)
	reqSession := httptest.NewRequest(http.MethodGet, "/api/v1/session?b=edge-boot&h=nonce", nil)
	reqSession.Host = host1
	reqSession.Header.Set("X-Real-IP", "203.0.113.5")
	reqSession.Header.Set("X-Cdn2-Request-Id", "trace-xyz")
	recSession := httptest.NewRecorder()
	mux.ServeHTTP(recSession, reqSession)
	if recSession.Header().Get("X-Backend") != "2" {
		t.Fatalf("expected session to route to backend 2 via affinity, got %q", recSession.Header().Get("X-Backend"))
	}
	if recSession.Header().Get("X-Session-Token") != "sess-backend-2" {
		t.Fatalf("expected sess-backend-2, got %q", recSession.Header().Get("X-Session-Token"))
	}

	// 3. Subsequent poll with session token routes to backend 2 by session
	reqPoll := httptest.NewRequest(http.MethodGet, "/api/v1/down?s=sess-backend-2&c=0", nil)
	reqPoll.Host = host1
	reqPoll.Header.Set("X-Real-IP", "198.51.100.99") // different IP!
	recPoll := httptest.NewRecorder()
	mux.ServeHTTP(recPoll, reqPoll)
	if recPoll.Header().Get("X-Backend") != "2" {
		t.Fatalf("expected poll to route to backend 2 via session token, got %q", recPoll.Header().Get("X-Backend"))
	}

	// 4. Fallback resilience: client without bridge history sends session with edge-boot
	// Backend 1 returns 404, Mux falls back to backend 2 which returns 200 OK!
	reqFallback := httptest.NewRequest(http.MethodGet, "/api/v1/session?b=edge-boot&h=nonce", nil)
	reqFallback.Host = host1
	reqFallback.Header.Set("X-Real-IP", "198.51.100.77") // unknown IP
	recFallback := httptest.NewRecorder()
	mux.ServeHTTP(recFallback, reqFallback)
	if recFallback.Header().Get("X-Backend") != "2" {
		t.Fatalf("expected fallback to route to backend 2, got %q", recFallback.Header().Get("X-Backend"))
	}
	if recFallback.Code != http.StatusOK {
		t.Fatalf("expected 200 OK from fallback, got %d", recFallback.Code)
	}
}

func TestMux_CDNWebSocketUpgradeWithRewrittenHost(t *testing.T) {
	var wsUpgradedBackend string
	var wsReceivedHost string
	var wsReceivedProtocol string

	backend1 := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("X-Backend", "1")
		w.WriteHeader(http.StatusOK)
		_, _ = w.Write([]byte("backend1"))
	}))
	defer backend1.Close()

	backend2 := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("X-Backend", "2")
		if strings.EqualFold(r.Header.Get("Upgrade"), "websocket") {
			wsUpgradedBackend = "2"
			wsReceivedHost = r.Host
			wsReceivedProtocol = r.Header.Get("Sec-WebSocket-Protocol")
			w.Header().Set("Upgrade", "websocket")
			w.Header().Set("Connection", "Upgrade")
			w.Header().Set("Sec-WebSocket-Accept", "dummy-accept")
			w.WriteHeader(http.StatusSwitchingProtocols)
			return
		}
		if strings.HasPrefix(r.URL.Path, "/api/v1/session") {
			w.Header().Set("X-Session-Token", "sess-cdn-ws-token-123")
			w.WriteHeader(http.StatusOK)
			_, _ = w.Write([]byte(`{"session":"sess-cdn-ws-token-123"}`))
			return
		}
		w.WriteHeader(http.StatusOK)
	}))
	defer backend2.Close()

	u1, _ := url.Parse(backend1.URL)
	port1, _ := strconv.Atoi(u1.Port())

	u2, _ := url.Parse(backend2.URL)
	port2, _ := strconv.Atoi(u2.Port())

	secret := "ccf3c7a5a1112dcfa6fcb5365fe74028"
	hostOrigin := "origin.example.test"
	hostCDN := "edge.example.test"

	endpoints := []WebProxyEndpoint{
		{
			ID:         "ep-origin",
			Hostname:   hostOrigin,
			ListenPort: port1,
			AdminPort:  8086,
			IsCDN:      false,
			Enabled:    true,
		},
		{
			ID:         "ep-cdn",
			Hostname:   hostCDN,
			ListenPort: port2,
			AdminPort:  18086,
			IsCDN:      true,
			Enabled:    true,
		},
	}

	mux := NewMux()
	mux.Update(endpoints, secret)

	muxServer := httptest.NewServer(mux)
	defer muxServer.Close()

	// Step 1: CDN request creates a session.
	// Notice: CDN has rewritten Host to hostOrigin, but sent Selectel CDN marker headers.
	reqSession, err := http.NewRequest(http.MethodGet, muxServer.URL+"/api/v1/session?b=boot", nil)
	if err != nil {
		t.Fatalf("failed to create session request: %v", err)
	}
	reqSession.Host = hostOrigin
	reqSession.Header.Set("X-CDN-Request-Id", "9acece999d7fa86404d60457a4b0b468")
	reqSession.Header.Set("X-Real-IP", "198.51.100.55")

	respSession, err := http.DefaultClient.Do(reqSession)
	if err != nil {
		t.Fatalf("session request failed: %v", err)
	}
	defer respSession.Body.Close()

	if respSession.Header.Get("X-Backend") != "2" {
		t.Fatalf("expected session creation via CDN to hit backend 2 (ep-cdn), got %q", respSession.Header.Get("X-Backend"))
	}
	if respSession.Header.Get("X-Session-Token") != "sess-cdn-ws-token-123" {
		t.Fatalf("expected session token sess-cdn-ws-token-123, got %q", respSession.Header.Get("X-Session-Token"))
	}
	if respSession.Header.Get("Connection") == "close" {
		t.Fatalf("Connection: close should NOT be forced on HTTP response to preserve keepalive")
	}

	// Step 2: Client initiates WebSocket upgrade using the session token in Sec-WebSocket-Protocol.
	// We use real TCP dial to allow HTTP Hijacker for protocol switching.
	conn, err := net.Dial("tcp", muxServer.Listener.Addr().String())
	if err != nil {
		t.Fatalf("failed to dial mux server: %v", err)
	}
	defer conn.Close()

	wsReqRaw := fmt.Sprintf(
		"GET /api/v1/socket HTTP/1.1\r\n"+
			"Host: %s\r\n"+
			"Upgrade: websocket\r\n"+
			"Connection: Upgrade\r\n"+
			"Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"+
			"Sec-WebSocket-Version: 13\r\n"+
			"Sec-WebSocket-Protocol: tproxy-session.sess-cdn-ws-token-123\r\n"+
			"X-CDN-Request-Id: 9acece999d7fa86404d60457a4b0b469\r\n"+
			"X-Real-IP: 198.51.100.55\r\n\r\n",
		hostOrigin,
	)

	if _, err := conn.Write([]byte(wsReqRaw)); err != nil {
		t.Fatalf("failed to write WS upgrade request: %v", err)
	}

	reader := bufio.NewReader(conn)
	respWS, err := http.ReadResponse(reader, reqSession)
	if err != nil {
		t.Fatalf("failed to read WS upgrade response: %v", err)
	}
	defer respWS.Body.Close()

	if wsUpgradedBackend != "2" {
		t.Fatalf("expected WebSocket upgrade to reach backend 2, got %q", wsUpgradedBackend)
	}
	if wsReceivedHost != hostCDN {
		t.Fatalf("expected Mux to rewrite Host to CDN backend hostname %q, got %q", hostCDN, wsReceivedHost)
	}
	if !strings.Contains(wsReceivedProtocol, "tproxy-session.sess-cdn-ws-token-123") {
		t.Fatalf("expected Sec-WebSocket-Protocol to contain session token, got %q", wsReceivedProtocol)
	}
	if respWS.StatusCode != http.StatusSwitchingProtocols {
		t.Fatalf("expected 101 Switching Protocols, got %d", respWS.StatusCode)
	}
	if respWS.Header.Get("Connection") == "close" {
		t.Fatalf("Connection: close must never be set on WebSocket upgrade response")
	}
}

func TestMux_PostSessionFallbackPreservesBodyAndRoutesBySession(t *testing.T) {
	helloFrame := []byte{0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x01}

	backend1 := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = io.ReadAll(r.Body)
		if r.URL.Path == "/api/v1/session" && r.Header.Get("Authorization") == "Bearer edge-boot" {
			http.NotFound(w, r)
			return
		}
		w.Header().Set("X-Backend", "1")
		w.WriteHeader(http.StatusOK)
	}))
	defer backend1.Close()

	var backend2GotBody []byte
	backend2 := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		if r.URL.Path == "/api/v1/session" {
			backend2GotBody = body
			if len(body) != len(helloFrame) {
				http.NotFound(w, r)
				return
			}
			w.Header().Set("X-Backend", "2")
			w.Header().Set("X-Session-Token", "sess-https-edge-2")
			w.WriteHeader(http.StatusOK)
			_, _ = w.Write([]byte{0x11, 0, 0, 0, 0, 0, 0, 0})
			return
		}
		w.Header().Set("X-Backend", "2")
		w.WriteHeader(http.StatusNoContent)
	}))
	defer backend2.Close()

	u1, _ := url.Parse(backend1.URL)
	port1, _ := strconv.Atoi(u1.Port())
	u2, _ := url.Parse(backend2.URL)
	port2, _ := strconv.Atoi(u2.Port())

	secret := "ccf3c7a5a1112dcfa6fcb5365fe74028"
	hostOrigin := "origin.example.test"
	hostCDN := "edge.example.test"

	endpoints := []WebProxyEndpoint{
		{ID: "xy", Hostname: hostOrigin, ListenPort: port1, IsCDN: false, Enabled: true},
		{ID: "edge", Hostname: hostCDN, ListenPort: port2, IsCDN: true, Enabled: true},
	}

	mux := NewMux()
	mux.Update(endpoints, secret)

	// 1. POST /api/v1/session without CDN headers hits backend 1 first (by Host), gets 404,
	// falls back to backend 2 with intact 9-byte HELLO body, and succeeds!
	reqSess := httptest.NewRequest(http.MethodPost, "/api/v1/session", strings.NewReader(string(helloFrame)))
	reqSess.Host = hostOrigin
	reqSess.Header.Set("Authorization", "Bearer edge-boot")
	reqSess.Header.Set("Content-Type", "application/octet-stream")
	recSess := httptest.NewRecorder()
	mux.ServeHTTP(recSess, reqSess)

	if recSess.Code != http.StatusOK {
		t.Fatalf("expected 200 OK from POST /api/v1/session fallback, got %d", recSess.Code)
	}
	if recSess.Header().Get("X-Backend") != "2" {
		t.Fatalf("expected backend 2, got %q", recSess.Header().Get("X-Backend"))
	}
	if string(backend2GotBody) != string(helloFrame) {
		t.Fatalf("expected backend 2 to receive intact 9-byte HELLO frame, got %x", backend2GotBody)
	}

	// 2. Subsequent POST /api/v1/down with Bearer session token routes directly to backend 2
	reqDown := httptest.NewRequest(http.MethodPost, "/api/v1/down", nil)
	reqDown.Host = hostOrigin
	reqDown.Header.Set("Authorization", "Bearer sess-https-edge-2")
	recDown := httptest.NewRecorder()
	mux.ServeHTTP(recDown, reqDown)

	if recDown.Code != http.StatusNoContent {
		t.Fatalf("expected 204 No Content from POST /api/v1/down, got %d", recDown.Code)
	}
	if recDown.Header().Get("X-Backend") != "2" {
		t.Fatalf("expected POST /api/v1/down to route to backend 2, got %q", recDown.Header().Get("X-Backend"))
	}
}

func TestMux_WebSocketSpliceBidirectionalAndNon101Rejection(t *testing.T) {
	var (
		mu       sync.Mutex
		gotHost  string
		gotXFF   string
		gotHop   string
		gotProto string
		gotClose bool
		gotUA    string
		gotBody  string
	)
	backend := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/api/v1/reject" {
			w.Header().Set("X-Reject-Reason", "denied")
			w.WriteHeader(http.StatusForbidden)
			_, _ = w.Write([]byte("forbidden"))
			return
		}
		if r.URL.Path == "/api/v1/body-check" {
			b, _ := io.ReadAll(r.Body)
			mu.Lock()
			gotBody = string(b)
			mu.Unlock()
			w.WriteHeader(http.StatusBadRequest)
			_, _ = w.Write([]byte("body-not-allowed"))
			return
		}
		if r.URL.Path == "/api/v1/bad-101" || r.URL.Path == "/api/v1/multi-upgrade-101" {
			conn, rw, err := http.NewResponseController(w).Hijack()
			if err != nil {
				return
			}
			defer conn.Close()
			if r.URL.Path == "/api/v1/multi-upgrade-101" {
				_, _ = rw.WriteString(
					"HTTP/1.1 101 Switching Protocols\r\n" +
						"Upgrade: websocket\r\n" +
						"Upgrade: h2c\r\n" +
						"Connection: Upgrade\r\n\r\n",
				)
			} else {
				_, _ = rw.WriteString(
					"HTTP/1.1 101 Switching Protocols\r\n" +
						"Upgrade: h2c\r\n" +
						"Connection: Upgrade\r\n\r\n",
				)
			}
			_ = rw.Flush()
			return
		}
		mu.Lock()
		gotHost = r.Host
		gotXFF = r.Header.Get("X-Forwarded-For")
		gotHop = strings.Join(r.Header.Values("X-Awgm-Proxy-Hop"), ",")
		gotProto = r.Header.Get("Sec-WebSocket-Protocol")
		gotClose = r.Close
		gotUA = r.Header.Get("User-Agent")
		mu.Unlock()

		conn, rw, err := http.NewResponseController(w).Hijack()
		if err != nil {
			http.Error(w, "hijack failed", http.StatusInternalServerError)
			return
		}
		defer conn.Close()
		// Emit a 100 Continue informational response before 101 to verify 1xx skip loop,
		// include hop-by-hop response headers to verify 101 sanitization,
		// plus immediate pipelined bytes to verify buffered drain before splice.
		_, _ = rw.WriteString(
			"HTTP/1.1 100 Continue\r\n\r\n" +
				"HTTP/1.1 101 Switching Protocols\r\n" +
				"Upgrade: websocket\r\n" +
				"Connection: Upgrade, Keep-Alive, X-Internal-Hop, Sec-WebSocket-Accept\r\n" +
				"Keep-Alive: timeout=5\r\n" +
				"X-Internal-Hop: secret\r\n" +
				"Transfer-Encoding: chunked\r\n" +
				"Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n" +
				"Sec-WebSocket-Protocol: tproxy-lane-v1.tok1.7\r\n\r\n" +
				"EARLY-DOWN!",
		)
		_ = rw.Flush()
		// Echo all client bytes back until client half-closes.
		_, _ = io.Copy(conn, rw.Reader)
	}))
	defer backend.Close()

	u, err := url.Parse(backend.URL)
	if err != nil {
		t.Fatal(err)
	}
	port, err := strconv.Atoi(u.Port())
	if err != nil {
		t.Fatal(err)
	}

	m := NewMux()
	m.Update([]WebProxyEndpoint{
		{ID: "ep-1", Hostname: "edge.example.test", ListenPort: port, Enabled: true},
	}, "0123456789abcdef0123456789abcdef")

	muxSrv := httptest.NewServer(m)
	defer muxSrv.Close()

	// 1. Successful 101 upgrade (with Connection: close, Upgrade, X-Awgm-Proxy-Hop smuggling
	//    attempt and omitted User-Agent) + 100 Continue + pipelined bytes + 128 KiB splice.
	conn, err := net.Dial("tcp", muxSrv.Listener.Addr().String())
	if err != nil {
		t.Fatalf("dial mux: %v", err)
	}
	defer conn.Close()
	_ = conn.SetDeadline(time.Now().Add(30 * time.Second))

	upgradeReq := "GET /api/v1/ws?lane=7 HTTP/1.1\r\n" +
		"Host: edge.example.test\r\n" +
		"Connection: close, Upgrade, X-Awgm-Proxy-Hop\r\n" +
		"Upgrade: websocket\r\n" +
		"X-Awgm-Proxy-Hop: dispatcher::9009\r\n" +
		"Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n" +
		"Sec-WebSocket-Version: 13\r\n" +
		"Sec-WebSocket-Protocol: tproxy-lane-v1.tok1.7\r\n" +
		"X-Forwarded-For: 203.0.113.10, 198.51.100.2\r\n\r\n" +
		"EARLY-UP!"
	if _, err := conn.Write([]byte(upgradeReq)); err != nil {
		t.Fatalf("write upgrade: %v", err)
	}

	br := bufio.NewReader(conn)
	resp, err := http.ReadResponse(br, &http.Request{Method: http.MethodGet})
	if err != nil {
		t.Fatalf("read 101 response: %v", err)
	}
	if resp.StatusCode != http.StatusSwitchingProtocols {
		t.Fatalf("expected 101, got %d", resp.StatusCode)
	}
	if resp.Header.Get("Connection") != "Upgrade" ||
		resp.Header.Get("Upgrade") != "websocket" ||
		resp.Header.Get("Keep-Alive") != "" ||
		resp.Header.Get("X-Internal-Hop") != "" ||
		resp.Header.Get("Transfer-Encoding") != "" ||
		resp.Header.Get("Sec-WebSocket-Accept") != "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=" {
		t.Fatalf("expected sanitized 101 hop-by-hop headers with preserved Sec-WebSocket-Accept, got %v", resp.Header)
	}
	mu.Lock()
	h, xff, hop, proto, cl, ua := gotHost, gotXFF, gotHop, gotProto, gotClose, gotUA
	mu.Unlock()
	if h != "edge.example.test" {
		t.Fatalf("expected Host edge.example.test, got %q", h)
	}
	if xff != "203.0.113.10" {
		t.Fatalf("expected single-IP XFF 203.0.113.10, got %q", xff)
	}
	if !strings.Contains(hop, "dispatcher::9009") || !strings.Contains(hop, "mux:") {
		t.Fatalf("expected X-Awgm-Proxy-Hop to preserve dispatcher and add mux, got %q", hop)
	}
	if proto != "tproxy-lane-v1.tok1.7" {
		t.Fatalf("expected Sec-WebSocket-Protocol preserved, got %q", proto)
	}
	if cl {
		t.Fatalf("expected backend upgrade request not to receive Connection: close")
	}
	if ua != "" {
		t.Fatalf("expected omitted User-Agent not to inject Go-http-client, got %q", ua)
	}

	earlyDown := make([]byte, len("EARLY-DOWN!"))
	if _, err := io.ReadFull(br, earlyDown); err != nil {
		t.Fatalf("read early down: %v", err)
	}
	if string(earlyDown) != "EARLY-DOWN!" {
		t.Fatalf("expected EARLY-DOWN!, got %q", string(earlyDown))
	}

	earlyUpEcho := make([]byte, len("EARLY-UP!"))
	if _, err := io.ReadFull(br, earlyUpEcho); err != nil {
		t.Fatalf("read early up echo: %v", err)
	}
	if string(earlyUpEcho) != "EARLY-UP!" {
		t.Fatalf("expected EARLY-UP!, got %q", string(earlyUpEcho))
	}

	payload := bytes.Repeat([]byte("SPLICE-OK-012345"), 8192) // 128 KiB
	go func() {
		_, _ = conn.Write(payload)
		if tc, ok := conn.(*net.TCPConn); ok {
			_ = tc.CloseWrite()
		}
	}()
	echoed, err := io.ReadAll(br)
	if err != nil {
		t.Fatalf("read echoed payload: %v", err)
	}
	if !bytes.Equal(echoed, payload) {
		t.Fatalf("echoed payload mismatch: got %d bytes, want %d", len(echoed), len(payload))
	}

	// 2. Non-101 rejection on WebSocket upgrade request returns exact status & body without hijack.
	reqRej, _ := http.NewRequest(http.MethodGet, muxSrv.URL+"/api/v1/reject", nil)
	reqRej.Host = "edge.example.test"
	reqRej.Header.Set("Connection", "Upgrade")
	reqRej.Header.Set("Upgrade", "websocket")
	reqRej.Header.Set("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
	reqRej.Header.Set("Sec-WebSocket-Version", "13")
	rejResp, err := http.DefaultClient.Do(reqRej)
	if err != nil {
		t.Fatalf("reject request failed: %v", err)
	}
	defer rejResp.Body.Close()
	rejBody, _ := io.ReadAll(rejResp.Body)
	if rejResp.StatusCode != http.StatusForbidden || string(rejBody) != "forbidden" {
		t.Fatalf("expected 403 forbidden, got %d %q", rejResp.StatusCode, string(rejBody))
	}
	if rejResp.Header.Get("X-Reject-Reason") != "denied" {
		t.Fatalf("expected X-Reject-Reason: denied, got %q", rejResp.Header.Get("X-Reject-Reason"))
	}

	// 3. Body-bearing GET WS upgrade must NOT use splice fast path (forwards body faithfully).
	reqBody, _ := http.NewRequest(http.MethodGet, muxSrv.URL+"/api/v1/body-check", strings.NewReader("smuggled"))
	reqBody.Host = "edge.example.test"
	reqBody.Header.Set("Connection", "Upgrade")
	reqBody.Header.Set("Upgrade", "websocket")
	reqBody.Header.Set("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
	reqBody.Header.Set("Sec-WebSocket-Version", "13")
	bodyResp, err := http.DefaultClient.Do(reqBody)
	if err != nil {
		t.Fatalf("body-bearing ws request failed: %v", err)
	}
	bodyRespBytes, _ := io.ReadAll(bodyResp.Body)
	bodyResp.Body.Close()
	mu.Lock()
	seenBody := gotBody
	mu.Unlock()
	if bodyResp.StatusCode != http.StatusBadRequest || string(bodyRespBytes) != "body-not-allowed" || seenBody != "smuggled" {
		t.Fatalf("body-bearing WS request must forward body faithfully: status=%d resp=%q seen=%q", bodyResp.StatusCode, string(bodyRespBytes), seenBody)
	}

	// 4. Backend returning 101 with non-websocket Upgrade (single h2c or extra h2c line) must be rejected with 502.
	for _, badPath := range []string{"/api/v1/bad-101", "/api/v1/multi-upgrade-101"} {
		reqBad101, _ := http.NewRequest(http.MethodGet, muxSrv.URL+badPath, nil)
		reqBad101.Host = "edge.example.test"
		reqBad101.Header.Set("Connection", "Upgrade")
		reqBad101.Header.Set("Upgrade", "websocket")
		reqBad101.Header.Set("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
		reqBad101.Header.Set("Sec-WebSocket-Version", "13")
		bad101Resp, err := http.DefaultClient.Do(reqBad101)
		if err != nil {
			t.Fatalf("%s request failed: %v", badPath, err)
		}
		bad101Resp.Body.Close()
		if bad101Resp.StatusCode != http.StatusBadGateway {
			t.Fatalf("expected 502 on %s, got %d", badPath, bad101Resp.StatusCode)
		}
	}
}

const wsUpgradeRequest = "GET /api/v1/ws HTTP/1.1\r\n" +
	"Host: edge.example.test\r\n" +
	"Connection: Upgrade\r\n" +
	"Upgrade: websocket\r\n" +
	"Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n" +
	"Sec-WebSocket-Version: 13\r\n\r\n"

func muxTo(port int) *Mux {
	m := NewMux()
	m.Update([]WebProxyEndpoint{
		{ID: "ep-1", Hostname: "edge.example.test", ListenPort: port, Enabled: true},
	}, "0123456789abcdef0123456789abcdef")
	return m
}

// Клиент ушёл, не дождавшись ответа, — соединение с бэкендом закрывается сразу,
// а не по сроку рукопожатия (15 с).
// Мутация: убрать context.AfterFunc из proxyWebSocketSplice → красный.
func TestMux_WebSocketClientGoneReleasesBackend(t *testing.T) {
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer ln.Close()
	requested, released := make(chan struct{}), make(chan struct{})
	go func() {
		conn, err := ln.Accept()
		if err != nil {
			return
		}
		defer conn.Close()
		br := bufio.NewReader(conn)
		if _, err := http.ReadRequest(br); err != nil {
			return
		}
		close(requested)
		_, _ = br.ReadByte() // не отвечаем: ждём, когда Mux закроет соединение
		close(released)
	}()

	muxSrv := httptest.NewServer(muxTo(ln.Addr().(*net.TCPAddr).Port))
	defer muxSrv.Close()
	conn, err := net.Dial("tcp", muxSrv.Listener.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	if _, err := conn.Write([]byte(wsUpgradeRequest)); err != nil {
		t.Fatal(err)
	}
	select {
	case <-requested:
	case <-time.After(30 * time.Second):
		t.Fatal("запрос не дошёл до бэкенда")
	}
	conn.Close()
	select {
	case <-released:
	case <-time.After(12 * time.Second): // меньше срока рукопожатия
		t.Fatal("бэкенд не отпущен после ухода клиента")
	}
}

type hijackableRecorder struct{ *httptest.ResponseRecorder }

func (hijackableRecorder) Hijack() (net.Conn, *bufio.ReadWriter, error) {
	return nil, nil, http.ErrNotSupported
}

// Мутация: убрать log.Printf из backendFailed → красный.
func TestMux_WebSocketBackendFailureLogged(t *testing.T) {
	port := testutil.FreePort(t)
	var out bytes.Buffer
	prev := log.Writer()
	log.SetOutput(&out)
	defer log.SetOutput(prev)

	req, err := http.ReadRequest(bufio.NewReader(strings.NewReader(wsUpgradeRequest)))
	if err != nil {
		t.Fatal(err)
	}
	rec := hijackableRecorder{httptest.NewRecorder()}
	muxTo(port).ServeHTTP(rec, req)
	if rec.Code != http.StatusBadGateway {
		t.Errorf("код %d, ждали 502", rec.Code)
	}
	if want := fmt.Sprintf("127.0.0.1:%d", port); !strings.Contains(out.String(), "backend unavailable") || !strings.Contains(out.String(), want) {
		t.Errorf("отказ не записан: %q", out.String())
	}
}

// tcpPair — два конца одного соединения: наш и дальний.
func tcpPair(t *testing.T) (near, far *net.TCPConn) {
	t.Helper()
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer ln.Close()
	c, err := net.Dial("tcp", ln.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { c.Close() })
	s, err := ln.Accept()
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { s.Close() })
	return s.(*net.TCPConn), c.(*net.TCPConn)
}

func startRelay(t *testing.T, idle time.Duration) (client, back *net.TCPConn, done chan struct{}) {
	t.Helper()
	nearClient, client := tcpPair(t)
	nearBack, back := tcpPair(t)
	done = make(chan struct{})
	go func() {
		relay(nearClient, nearBack, idle)
		close(done)
	}()
	return client, back, done
}

func waitRelay(t *testing.T, done chan struct{}) {
	t.Helper()
	select {
	case <-done:
	case <-time.After(30 * time.Second):
		t.Fatal("соединения не освобождены")
	}
}

// halfConn — конец соединения на двух net.Pipe: свои часы synctest и
// полузакрытие, которого у одного net.Pipe нет.
type halfConn struct {
	net.Conn // читаем
	out      net.Conn
}

func (c halfConn) Write(p []byte) (int, error) { return c.out.Write(p) }
func (c halfConn) CloseWrite() error           { return c.out.Close() }
func (c halfConn) Close() error                { _ = c.out.Close(); return c.Conn.Close() }

func halfPair() (near, far halfConn) {
	inR, inW := net.Pipe()
	outR, outW := net.Pipe()
	return halfConn{inR, outW}, halfConn{outR, inW}
}

// Клиент закончил отправку, бэкенд пишет дольше срока молчания — доходит всё.
// Мутация: не отодвигать срок (убрать ветку ErrDeadlineExceeded) → красный.
func TestRelay_DeliversAfterHalfClose(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		const chunks = 12
		nearClient, client := halfPair()
		nearBack, back := halfPair()
		go relay(nearClient, nearBack, halfCloseIdle)
		if err := client.CloseWrite(); err != nil {
			t.Fatal(err)
		}
		chunk := bytes.Repeat([]byte("x"), 1000)
		go func() {
			_, _ = io.Copy(io.Discard, back) // конец отправки клиента дошёл
			for range chunks {
				time.Sleep(halfCloseIdle / 4)
				if _, err := back.Write(chunk); err != nil {
					return
				}
			}
			_ = back.CloseWrite()
		}()
		got, err := io.ReadAll(client)
		if err != nil || len(got) != chunks*len(chunk) {
			t.Fatalf("дошло %d из %d, err=%v", len(got), chunks*len(chunk), err)
		}
	})
}

// Одна сторона закончила, другая молчит — соединения освобождаются.
// Мутация: убрать SetReadDeadline после CloseWrite → красный.
func TestRelay_SilentPeerReleased(t *testing.T) {
	client, _, done := startRelay(t, 50*time.Millisecond)
	if err := client.CloseWrite(); err != nil {
		t.Fatal(err)
	}
	waitRelay(t, done)
}

// Обрыв одной стороны закрывает обе сразу, без срока молчания.
// Мутация: не закрывать соединения при ошибке → красный.
func TestRelay_ResetClosesBoth(t *testing.T) {
	client, _, done := startRelay(t, time.Hour)
	if err := client.SetLinger(0); err != nil {
		t.Fatal(err)
	}
	client.Close()
	waitRelay(t, done)
}

// Пути /bridge/v1/ — дело внешнего бэкенда: запрос через CDN идёт по имени узла,
// а не к домену, где этот клиент был раньше, и ответ 404 не ищет замены.
func TestMux_BridgePathRoutedByHost(t *testing.T) {
	const secret = "0123456789abcdef0123456789abcdef"
	backend := func(owner string, code int) int {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			w.Header().Set("X-Owner", owner)
			w.WriteHeader(code)
		}))
		t.Cleanup(srv.Close)
		return srv.Listener.Addr().(*net.TCPAddr).Port
	}
	m := NewMux()
	m.Update([]WebProxyEndpoint{
		{ID: "own", Hostname: "own.example.com", ListenPort: backend("own", http.StatusOK), IsCDN: true, Enabled: true},
		{ID: "ext", Hostname: "ext.example.com", ListenPort: backend("ext", http.StatusNotFound), IsCDN: true, Enabled: true, ExternalBackend: true},
	}, secret)
	get := func(host, target string) string {
		req := httptest.NewRequest(http.MethodGet, target, nil)
		req.Host = host
		req.Header.Set("X-Real-IP", "203.0.113.5")
		rec := httptest.NewRecorder()
		m.ServeHTTP(rec, req)
		return rec.Header().Get("X-Owner")
	}
	if got := get("own.example.com", "/?bridge="+DeriveBridgeToken("own.example.com", secret)); got != "own" {
		t.Fatalf("мост своего домена: ответил %q", got)
	}
	for _, path := range []string{"/bridge/v1/echo", "/bridge/v1/session.bin?b=token"} {
		if got := get("ext.example.com", path); got != "ext" {
			t.Errorf("%s: ответил %q", path, got)
		}
	}
}
