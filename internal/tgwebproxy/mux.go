package tgwebproxy

import (
	"bufio"
	"bytes"
	"context"
	"crypto/hmac"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/http/httputil"
	"net/url"
	"strings"
	"sync"
	"time"
)

// DeriveBridgeToken generates the HMAC-SHA256 URL-safe token for Telegram Web Proxy bridge validation.
func DeriveBridgeToken(host, secretHex string) string {
	secretBytes, err := hex.DecodeString(secretHex)
	if err != nil || len(secretBytes) == 0 {
		return ""
	}
	context := []byte("tdesktop-web-proxy-bridge-v1\n" + host)
	mac := hmac.New(sha256.New, secretBytes)
	mac.Write(context)
	return base64.RawURLEncoding.EncodeToString(mac.Sum(nil))
}

// DeriveFileBridgeToken generates the version-separated HMAC-SHA256 URL-safe token for file-https-v1 bridge validation.
func DeriveFileBridgeToken(host, secretHex string) string {
	h := strings.ToLower(strings.TrimSpace(host))
	s := strings.ToLower(strings.TrimSpace(secretHex))
	if len(s) == 34 && (strings.HasPrefix(s, "dd") || strings.HasPrefix(s, "ee")) {
		s = s[2:]
	} else if len(s) > 34 && strings.HasPrefix(s, "ee") {
		s = s[2:34]
	}
	secretBytes, err := hex.DecodeString(s)
	if err != nil || len(secretBytes) == 0 {
		return ""
	}
	context := []byte("telegram-web-proxy-bridge-file-https-v1\n" + h)
	mac := hmac.New(sha256.New, secretBytes)
	mac.Write(context)
	return base64.RawURLEncoding.EncodeToString(mac.Sum(nil))
}

type muxEndpoint struct {
	ID       string
	Hostname string
	Port     int
	Token    string
	Tokens   []string
	IsCDN    bool
	proxy    *httputil.ReverseProxy
}

func hasLoopHop(r *http.Request, selfHop string, maxHops int) bool {
	if r == nil {
		return false
	}
	count := 0
	for _, h := range r.Header.Values("X-Awgm-Proxy-Hop") {
		for _, part := range strings.Split(h, ",") {
			token := strings.TrimSpace(part)
			if token == "" {
				continue
			}
			count++
			if token == selfHop || count >= maxHops {
				return true
			}
		}
	}
	return false
}

func (ep *muxEndpoint) matchesToken(t string) bool {
	if t == "" {
		return false
	}
	if ep.Token != "" && ep.Token == t {
		return true
	}
	for _, tok := range ep.Tokens {
		if tok != "" && tok == t {
			return true
		}
	}
	return false
}

type sessionEntry struct {
	endpointID string
	expiresAt  time.Time
}

type clientEntry struct {
	endpointID string
	expiresAt  time.Time
}

type sessionCache struct {
	mu       sync.RWMutex
	sessions map[string]sessionEntry
	clients  map[string]clientEntry
}

func newSessionCache() *sessionCache {
	return &sessionCache{
		sessions: make(map[string]sessionEntry),
		clients:  make(map[string]clientEntry),
	}
}

func (sc *sessionCache) recordSession(token, endpointID string) {
	if token == "" || endpointID == "" {
		return
	}
	sc.mu.Lock()
	defer sc.mu.Unlock()
	sc.sessions[token] = sessionEntry{
		endpointID: endpointID,
		expiresAt:  time.Now().Add(24 * time.Hour),
	}
}

func (sc *sessionCache) lookupSession(token string) (string, bool) {
	if token == "" {
		return "", false
	}
	sc.mu.RLock()
	entry, ok := sc.sessions[token]
	sc.mu.RUnlock()
	if !ok || time.Now().After(entry.expiresAt) {
		return "", false
	}
	return entry.endpointID, true
}

func (sc *sessionCache) recordClient(ip, endpointID string) {
	if ip == "" || endpointID == "" {
		return
	}
	sc.mu.Lock()
	defer sc.mu.Unlock()
	sc.clients[ip] = clientEntry{
		endpointID: endpointID,
		expiresAt:  time.Now().Add(30 * time.Minute),
	}
}

func (sc *sessionCache) lookupClient(ip string) (string, bool) {
	if ip == "" {
		return "", false
	}
	sc.mu.RLock()
	entry, ok := sc.clients[ip]
	sc.mu.RUnlock()
	if !ok || time.Now().After(entry.expiresAt) {
		return "", false
	}
	return entry.endpointID, true
}

func extractClientIP(r *http.Request) string {
	for _, h := range []string{"X-Real-IP", "CF-Connecting-IP", "X-Forwarded-For"} {
		v := r.Header.Get(h)
		if v != "" {
			parts := strings.Split(v, ",")
			first := strings.TrimSpace(parts[0])
			if ip := net.ParseIP(first); ip != nil {
				return first
			}
		}
	}
	if host, _, err := net.SplitHostPort(r.RemoteAddr); err == nil {
		return host
	}
	return r.RemoteAddr
}

func extractSessionToken(r *http.Request) string {
	if s := r.URL.Query().Get("s"); s != "" {
		return s
	}
	if b := r.URL.Query().Get("b"); b != "" {
		return b
	}
	if auth := r.Header.Get("Authorization"); strings.HasPrefix(auth, "Bearer ") {
		return strings.TrimPrefix(auth, "Bearer ")
	}
	if proto := r.Header.Get("Sec-WebSocket-Protocol"); proto != "" {
		for _, part := range strings.Split(proto, ",") {
			part = strings.TrimSpace(part)
			if strings.HasPrefix(part, "tproxy-v1.") {
				return strings.TrimPrefix(part, "tproxy-v1.")
			}
			if strings.HasPrefix(part, "tproxy-session.") {
				return strings.TrimPrefix(part, "tproxy-session.")
			}
			if strings.HasPrefix(part, "tproxy-lane-v1.") {
				sub := strings.TrimPrefix(part, "tproxy-lane-v1.")
				if idx := strings.Index(sub, "."); idx != -1 {
					return sub[:idx]
				}
				return sub
			}
		}
	}
	return ""
}

// Mux is an in-process, high-performance multiplexer for Telegram Web Proxy backends.
// It listens on 127.0.0.1:8085 and routes requests to the correct tproxy-server backend based on
// HMAC bridge tokens, active sessions, client affinities, and Host headers.
type Mux struct {
	mu         sync.RWMutex
	endpoints  []muxEndpoint
	cache      *sessionCache
	server     *http.Server
	listener   net.Listener
	listenPort int
	running    bool
}

// NewMux creates a new Mux instance.
func NewMux() *Mux {
	return &Mux{
		cache: newSessionCache(),
	}
}

func normalizeHost(h string) string {
	h = strings.TrimSpace(h)
	if host, _, err := net.SplitHostPort(h); err == nil {
		h = host
	}
	return strings.ToLower(strings.Trim(h, "[]"))
}

type muxBufferPool struct {
	pool sync.Pool
}

func newMuxBufferPool() *muxBufferPool {
	return &muxBufferPool{
		pool: sync.Pool{
			New: func() any {
				buf := make([]byte, 64*1024)
				return &buf
			},
		},
	}
}

func (p *muxBufferPool) Get() []byte {
	return *(p.pool.Get().(*[]byte))
}

func (p *muxBufferPool) Put(b []byte) {
	if cap(b) >= 64*1024 {
		b = b[:64*1024]
		p.pool.Put(&b)
	}
}

var sharedMuxBufPool = newMuxBufferPool()

func (m *Mux) buildEndpoints(listenPort int, eps []WebProxyEndpoint, secretHex string) []muxEndpoint {
	var secrets []string
	if secretHex != "" {
		secrets = []string{secretHex}
	}
	return m.buildEndpointsWithSecrets(listenPort, eps, secrets)
}

const loopbackSocketBufBytes = 128 * 1024 // Linux doubles setsockopt value (~256 KiB actual), preventing 16 MiB loopback bufferbloat

func isLoopbackAddr(addr net.Addr) bool {
	if addr == nil {
		return false
	}
	if ta, ok := addr.(*net.TCPAddr); ok && ta != nil && ta.IP != nil {
		return ta.IP.IsLoopback()
	}
	host, _, err := net.SplitHostPort(addr.String())
	if err != nil {
		host = addr.String()
	}
	ip := net.ParseIP(strings.Trim(host, "[]"))
	return ip != nil && ip.IsLoopback()
}

func tuneLoopbackTCPConn(conn net.Conn) {
	tc, ok := conn.(*net.TCPConn)
	if !ok || tc == nil || !isLoopbackAddr(tc.RemoteAddr()) {
		return
	}
	_ = tc.SetReadBuffer(loopbackSocketBufBytes)
	_ = tc.SetWriteBuffer(loopbackSocketBufBytes)
}

type loopbackBufListener struct {
	net.Listener
}

func (l *loopbackBufListener) Accept() (net.Conn, error) {
	conn, err := l.Listener.Accept()
	if err != nil {
		return nil, err
	}
	tuneLoopbackTCPConn(conn)
	return conn, nil
}

func (m *Mux) buildEndpointsWithSecrets(muxListenPort int, eps []WebProxyEndpoint, secrets []string) []muxEndpoint {
	if muxListenPort <= 0 {
		muxListenPort = DefaultListenPort
	}
	var built []muxEndpoint
	dialer := &net.Dialer{
		Timeout:   5 * time.Second,
		KeepAlive: 30 * time.Second,
	}
	transport := &http.Transport{
		Proxy: http.ProxyFromEnvironment,
		DialContext: func(ctx context.Context, network, addr string) (net.Conn, error) {
			conn, err := dialer.DialContext(ctx, network, addr)
			if err == nil {
				tuneLoopbackTCPConn(conn)
			}
			return conn, err
		},
		MaxIdleConns:          100,
		MaxIdleConnsPerHost:   50,
		IdleConnTimeout:       90 * time.Second,
		ExpectContinueTimeout: 1 * time.Second,
		DisableCompression:    true,
	}

	for _, ep := range eps {
		if !ep.Enabled {
			continue
		}
		port := ep.ListenPort
		if port <= 0 {
			port = 8084
		}
		targetURL, err := url.Parse(fmt.Sprintf("http://127.0.0.1:%d", port))
		if err != nil {
			continue
		}
		host := ep.Hostname
		var tokens []string
		for _, sec := range secrets {
			if tok := DeriveBridgeToken(host, sec); tok != "" {
				tokens = append(tokens, tok)
			}
			if fTok := DeriveFileBridgeToken(host, sec); fTok != "" {
				tokens = append(tokens, fTok)
			}
		}
		var primaryToken string
		if len(tokens) > 0 {
			primaryToken = tokens[0]
		}
		epID := ep.ID

		rp := &httputil.ReverseProxy{
			Transport:  transport,
			BufferPool: sharedMuxBufPool,
			Rewrite: func(pr *httputil.ProxyRequest) {
				pr.SetURL(targetURL)
				pr.Out.Host = host
				pr.Out.Header.Set("Host", host)
				pr.Out.Header.Add("X-Awgm-Proxy-Hop", fmt.Sprintf("mux:%d", muxListenPort))

				// tproxy-server strictly requires X-Forwarded-For to be a single IP without commas.
				clientIP := pr.In.Header.Get("CF-Connecting-IP")
				if clientIP == "" {
					clientIP = pr.In.Header.Get("X-Real-IP")
				}
				if clientIP == "" {
					clientIP = pr.In.Header.Get("X-Forwarded-For")
				}
				if clientIP != "" {
					parts := strings.Split(clientIP, ",")
					firstIP := strings.TrimSpace(parts[0])
					if ip := net.ParseIP(firstIP); ip != nil {
						pr.Out.Header.Set("X-Forwarded-For", firstIP)
					}
				} else if remoteHost, _, err := net.SplitHostPort(pr.In.RemoteAddr); err == nil {
					pr.Out.Header.Set("X-Forwarded-For", remoteHost)
				}
			},
			ModifyResponse: func(resp *http.Response) error {
				if sToken := resp.Header.Get("X-Session-Token"); sToken != "" {
					m.cache.recordSession(sToken, epID)
				}
				return nil
			},
		}

		built = append(built, muxEndpoint{
			ID:       epID,
			Hostname: host,
			Port:     port,
			Token:    primaryToken,
			Tokens:   tokens,
			IsCDN:    ep.IsCDN,
			proxy:    rp,
		})
	}
	return built
}

// Update updates the routing endpoints and secret.
func (m *Mux) Update(eps []WebProxyEndpoint, secretHex string) {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.endpoints = m.buildEndpoints(m.listenPort, eps, secretHex)
}

// UpdateWithSecrets updates the routing endpoints and multiple user secrets.
func (m *Mux) UpdateWithSecrets(eps []WebProxyEndpoint, secrets []string) {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.endpoints = m.buildEndpointsWithSecrets(m.listenPort, eps, secrets)
}

func (m *Mux) matchEndpoint(r *http.Request) *muxEndpoint {
	m.mu.RLock()
	defer m.mu.RUnlock()

	if len(m.endpoints) == 0 {
		return nil
	}

	clientIP := extractClientIP(r)

	// 1. Check bridge token in query parameter (?bridge=<token> or ?b=<token>)
	bridgeToken := r.URL.Query().Get("bridge")
	if bridgeToken == "" {
		bridgeToken = r.URL.Query().Get("b")
	}
	if bridgeToken != "" {
		for i := range m.endpoints {
			if m.endpoints[i].matchesToken(bridgeToken) {
				if clientIP != "" {
					m.cache.recordClient(clientIP, m.endpoints[i].ID)
				}
				return &m.endpoints[i]
			}
		}
	}

	// 2. Check active session token (?s=<token>, Bearer, or Sec-WebSocket-Protocol)
	if sToken := extractSessionToken(r); sToken != "" {
		if epID, ok := m.cache.lookupSession(sToken); ok {
			for i := range m.endpoints {
				if m.endpoints[i].ID == epID {
					return &m.endpoints[i]
				}
			}
		}
	}

	// 3. Check CDN-specific markers and Host
	isCDNReq := r.Header.Get("X-Cdn-Request-Id") != "" ||
		r.Header.Get("X-CDN-Request-Id") != "" ||
		r.Header.Get("X-Cdn2-Request-Id") != "" ||
		r.Header.Get("X-Real-Ip") != "" ||
		r.Header.Get("X-Real-IP") != "" ||
		strings.Contains(r.Host, ".selcdn.net")

	reqHost := normalizeHost(r.Host)
	if fwdHost := normalizeHost(r.Header.Get("X-Forwarded-Host")); fwdHost != "" {
		reqHost = fwdHost
	}

	// 4. For CDN requests where Host might be rewritten to the origin, check client IP affinity
	if isCDNReq && clientIP != "" && (strings.HasPrefix(r.URL.Path, "/api/v1/") || strings.HasPrefix(r.URL.Path, "/bridge/v1/")) {
		if epID, ok := m.cache.lookupClient(clientIP); ok {
			for i := range m.endpoints {
				if m.endpoints[i].ID == epID {
					return &m.endpoints[i]
				}
			}
		}
	}

	if isCDNReq {
		for i := range m.endpoints {
			if m.endpoints[i].IsCDN && (normalizeHost(m.endpoints[i].Hostname) == reqHost) {
				return &m.endpoints[i]
			}
		}
		for i := range m.endpoints {
			if m.endpoints[i].IsCDN {
				return &m.endpoints[i]
			}
		}
	}

	// 5. Check Host and X-Forwarded-Host
	for i := range m.endpoints {
		if normalizeHost(m.endpoints[i].Hostname) == reqHost {
			return &m.endpoints[i]
		}
	}

	// 6. Fallback: return the first configured endpoint
	return &m.endpoints[0]
}

func copyRecordedResponse(w http.ResponseWriter, rec *httptest.ResponseRecorder) {
	for k, vv := range rec.Header() {
		for _, v := range vv {
			w.Header().Add(k, v)
		}
	}
	w.WriteHeader(rec.Code)
	_, _ = w.Write(rec.Body.Bytes())
}

func (m *Mux) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	muxPort := m.ListenPort()
	if muxPort <= 0 {
		muxPort = DefaultListenPort
	}
	if hasLoopHop(r, fmt.Sprintf("mux:%d", muxPort), 6) {
		http.Error(w, http.StatusText(http.StatusLoopDetected), http.StatusLoopDetected)
		return
	}
	target := m.matchEndpoint(r)
	if target == nil || target.proxy == nil {
		http.Error(w, "Telegram Web Proxy backend unavailable", http.StatusServiceUnavailable)
		return
	}

	// Special resilience for session creation: GET /api/v1/session?b=... or POST /api/v1/session or GET /bridge/v1/session.bin
	isSessionCreate := (strings.HasPrefix(r.URL.Path, "/api/v1/session") || strings.HasPrefix(r.URL.Path, "/bridge/v1/session.bin")) &&
		r.URL.Query().Get("s") == "" &&
		r.URL.Query().Get("action") == "" &&
		(r.Method == http.MethodGet || r.Method == http.MethodPost)

	if isSessionCreate {
		m.mu.RLock()
		endpoints := m.endpoints
		m.mu.RUnlock()

		if len(endpoints) > 1 {
			var bodyBytes []byte
			if r.Body != nil && r.Method == http.MethodPost {
				bodyBytes, _ = io.ReadAll(io.LimitReader(r.Body, 64*1024))
				_ = r.Body.Close()
				r.Body = io.NopCloser(bytes.NewReader(bodyBytes))
				r.ContentLength = int64(len(bodyBytes))
			}

			rec := httptest.NewRecorder()
			target.proxy.ServeHTTP(rec, r)

			if rec.Code == http.StatusOK {
				if clientIP := extractClientIP(r); clientIP != "" {
					m.cache.recordClient(clientIP, target.ID)
				}
				copyRecordedResponse(w, rec)
				return
			}

			// If preferred endpoint returned 404, try alternative endpoints
			if rec.Code == http.StatusNotFound {
				for i := range endpoints {
					if endpoints[i].ID == target.ID || endpoints[i].proxy == nil {
						continue
					}
					if bodyBytes != nil {
						r.Body = io.NopCloser(bytes.NewReader(bodyBytes))
						r.ContentLength = int64(len(bodyBytes))
					}
					recAlt := httptest.NewRecorder()
					endpoints[i].proxy.ServeHTTP(recAlt, r)
					if recAlt.Code == http.StatusOK {
						if clientIP := extractClientIP(r); clientIP != "" {
							m.cache.recordClient(clientIP, endpoints[i].ID)
						}
						copyRecordedResponse(w, recAlt)
						return
					}
				}
			}

			// None succeeded: write original response
			copyRecordedResponse(w, rec)
			return
		}
	}

	if isWebSocketUpgradeRequest(r) && target.Port > 0 && canHijack(w) {
		m.proxyWebSocketSplice(w, r, target, muxPort)
		return
	}

	target.proxy.ServeHTTP(w, r)
}

func headerHasToken(h http.Header, key, token string) bool {
	for _, v := range h.Values(key) {
		for _, part := range strings.Split(v, ",") {
			if strings.EqualFold(strings.TrimSpace(part), token) {
				return true
			}
		}
	}
	return false
}

func isWebSocketUpgradeRequest(r *http.Request) bool {
	if r == nil || r.Method != http.MethodGet || r.ProtoMajor != 1 || r.ProtoMinor != 1 {
		return false
	}
	// Never bypass body validation on body-bearing requests (prevents smuggling body bytes into WS).
	if r.ContentLength != 0 || len(r.TransferEncoding) > 0 {
		return false
	}
	if !headerHasToken(r.Header, "Connection", "upgrade") {
		return false
	}
	if !strings.EqualFold(strings.TrimSpace(r.Header.Get("Upgrade")), "websocket") {
		return false
	}
	return strings.TrimSpace(r.Header.Get("Sec-WebSocket-Key")) != ""
}

func canHijack(w http.ResponseWriter) bool {
	for w != nil {
		if _, ok := w.(http.Hijacker); ok {
			return true
		}
		u, ok := w.(interface{ Unwrap() http.ResponseWriter })
		if !ok {
			return false
		}
		w = u.Unwrap()
	}
	return false
}

func stripHopByHopExceptUpgrade(h http.Header, preserveProxyHop bool) {
	for _, connVal := range h.Values("Connection") {
		for _, f := range strings.Split(connVal, ",") {
			f = strings.TrimSpace(f)
			if f == "" ||
				strings.EqualFold(f, "Upgrade") ||
				(preserveProxyHop && strings.EqualFold(f, "X-Awgm-Proxy-Hop")) ||
				strings.EqualFold(f, "Sec-WebSocket-Accept") ||
				strings.EqualFold(f, "Sec-WebSocket-Key") ||
				strings.EqualFold(f, "Sec-WebSocket-Version") ||
				strings.EqualFold(f, "Sec-WebSocket-Protocol") ||
				strings.EqualFold(f, "Sec-WebSocket-Extensions") {
				continue
			}
			h.Del(f)
		}
	}
	for _, key := range []string{
		"Keep-Alive",
		"Proxy-Authenticate",
		"Proxy-Authorization",
		"Proxy-Connection",
		"Te",
		"Trailer",
		"Trailers",
		"Transfer-Encoding",
	} {
		h.Del(key)
	}
	h.Set("Connection", "Upgrade")
	h.Set("Upgrade", "websocket")
}

// proxyWebSocketSplice proxies a WebSocket upgrade directly between raw *net.TCPConn endpoints
// so Linux Go stdlib (*net.TCPConn).ReadFrom uses zero-copy kernel splice(2) instead of
// httputil.ReverseProxy's wrapped userspace io.Copy.
func (m *Mux) proxyWebSocketSplice(w http.ResponseWriter, r *http.Request, target *muxEndpoint, muxPort int) {
	dialer := &net.Dialer{
		Timeout:   5 * time.Second,
		KeepAlive: 30 * time.Second,
	}
	rawBack, err := dialer.DialContext(r.Context(), "tcp", fmt.Sprintf("127.0.0.1:%d", target.Port))
	if err != nil {
		http.Error(w, "Telegram Web Proxy backend unavailable", http.StatusBadGateway)
		return
	}
	defer rawBack.Close()

	tuneLoopbackTCPConn(rawBack)
	if bt, ok := rawBack.(*net.TCPConn); ok {
		_ = bt.SetNoDelay(true)
	}

	outReq := r.Clone(r.Context())
	outReq.RequestURI = ""
	outReq.Close = false
	outReq.Body = nil
	outReq.ContentLength = 0
	outReq.URL.Scheme = "http"
	outReq.URL.Host = fmt.Sprintf("127.0.0.1:%d", target.Port)
	outReq.Host = target.Hostname
	outReq.Header.Del("Host")
	stripHopByHopExceptUpgrade(outReq.Header, true)
	if _, ok := outReq.Header["User-Agent"]; !ok {
		outReq.Header.Set("User-Agent", "")
	}
	// Strip forwarding headers before setting normalized X-Forwarded-For (matching ReverseProxy).
	for _, key := range []string{"Forwarded", "X-Forwarded-For", "X-Forwarded-Host", "X-Forwarded-Proto"} {
		outReq.Header.Del(key)
	}
	outReq.Header.Add("X-Awgm-Proxy-Hop", fmt.Sprintf("mux:%d", muxPort))

	// Mirror mux ReverseProxy X-Forwarded-For normalization (tproxy-server requires a single IP).
	var resolvedIP string
	for _, hName := range []string{"CF-Connecting-IP", "X-Real-IP", "X-Forwarded-For"} {
		if v := r.Header.Get(hName); v != "" {
			firstIP := strings.TrimSpace(strings.Split(v, ",")[0])
			if ip := net.ParseIP(firstIP); ip != nil {
				resolvedIP = firstIP
				break
			}
		}
	}
	if resolvedIP == "" && r.RemoteAddr != "" {
		if remoteHost, _, err := net.SplitHostPort(r.RemoteAddr); err == nil {
			if ip := net.ParseIP(remoteHost); ip != nil {
				resolvedIP = remoteHost
			}
		}
	}
	if resolvedIP != "" {
		outReq.Header.Set("X-Forwarded-For", resolvedIP)
	}

	_ = rawBack.SetDeadline(time.Now().Add(15 * time.Second))
	if err := outReq.Write(rawBack); err != nil {
		http.Error(w, "Telegram Web Proxy backend write failed", http.StatusBadGateway)
		return
	}

	backBR := bufio.NewReaderSize(rawBack, 4096)
	var resp *http.Response
	for attempts := 0; attempts < 5; attempts++ {
		resp, err = http.ReadResponse(backBR, outReq)
		if err != nil {
			http.Error(w, "Telegram Web Proxy backend response failed", http.StatusBadGateway)
			return
		}
		if resp.StatusCode >= 100 && resp.StatusCode <= 199 && resp.StatusCode != http.StatusSwitchingProtocols {
			_ = resp.Body.Close()
			resp = nil
			continue
		}
		break
	}
	if resp == nil {
		http.Error(w, "Telegram Web Proxy backend informational overflow", http.StatusBadGateway)
		return
	}

	if sToken := resp.Header.Get("X-Session-Token"); sToken != "" {
		m.cache.recordSession(sToken, target.ID)
	}

	if resp.StatusCode != http.StatusSwitchingProtocols {
		defer resp.Body.Close()
		skipH := make(map[string]struct{})
		for _, cv := range resp.Header.Values("Connection") {
			for _, f := range strings.Split(cv, ",") {
				if f = strings.TrimSpace(f); f != "" {
					skipH[http.CanonicalHeaderKey(f)] = struct{}{}
				}
			}
		}
		dstH := w.Header()
		for k, vv := range resp.Header {
			ck := http.CanonicalHeaderKey(k)
			if _, drop := skipH[ck]; drop ||
				ck == "Connection" ||
				ck == "Keep-Alive" ||
				ck == "Proxy-Authenticate" ||
				ck == "Proxy-Authorization" ||
				ck == "Proxy-Connection" ||
				ck == "Te" ||
				ck == "Trailer" ||
				ck == "Trailers" ||
				ck == "Transfer-Encoding" ||
				ck == "Upgrade" {
				continue
			}
			for _, v := range vv {
				dstH.Add(k, v)
			}
		}
		w.WriteHeader(resp.StatusCode)
		if _, copyErr := io.Copy(w, resp.Body); copyErr != nil {
			if r.Context().Value(http.ServerContextKey) != nil {
				panic(http.ErrAbortHandler)
			}
		}
		return
	}

	// Verify backend actually upgraded solely to WebSocket (matching ReverseProxy.handleUpgradeResponse).
	upgradeOK := false
	for _, uv := range resp.Header.Values("Upgrade") {
		if !strings.EqualFold(strings.TrimSpace(uv), "websocket") {
			upgradeOK = false
			break
		}
		upgradeOK = true
	}
	if !headerHasToken(resp.Header, "Connection", "upgrade") || !upgradeOK {
		_ = resp.Body.Close()
		http.Error(w, "Telegram Web Proxy invalid upgrade protocol", http.StatusBadGateway)
		return
	}
	stripHopByHopExceptUpgrade(resp.Header, false)

	clientConn, clientRW, err := http.NewResponseController(w).Hijack()
	if err != nil {
		http.Error(w, "WebSocket hijack failed", http.StatusBadGateway)
		return
	}
	defer clientConn.Close()

	if ct, ok := clientConn.(*net.TCPConn); ok {
		_ = ct.SetNoDelay(true)
	}

	// Outer middleware headers (e.g. Dispatcher X-CDN-Route / X-Accel-Buffering / Cache-Control)
	// override backend response headers, preserving WebSocket negotiation headers intact.
	for k, vv := range w.Header() {
		if strings.EqualFold(k, "Upgrade") ||
			strings.EqualFold(k, "Connection") ||
			strings.EqualFold(k, "Sec-WebSocket-Accept") ||
			strings.EqualFold(k, "Sec-WebSocket-Protocol") ||
			strings.EqualFold(k, "Sec-WebSocket-Extensions") {
			continue
		}
		resp.Header.Del(k)
		for _, v := range vv {
			resp.Header.Add(k, v)
		}
	}

	var hdrBuf bytes.Buffer
	fmt.Fprintf(&hdrBuf, "HTTP/1.1 %d %s\r\n", resp.StatusCode, http.StatusText(resp.StatusCode))
	_ = resp.Header.Write(&hdrBuf)
	hdrBuf.WriteString("\r\n")

	// Keep 15s write deadlines active across both response headers and pre-buffered payload drains.
	drainDeadline := time.Now().Add(15 * time.Second)
	_ = clientConn.SetWriteDeadline(drainDeadline)
	_ = rawBack.SetWriteDeadline(drainDeadline)
	if _, err := clientConn.Write(hdrBuf.Bytes()); err != nil {
		return
	}

	// Flush any pre-buffered WS payload bytes before handing raw *net.TCPConn to splice(2).
	if n := backBR.Buffered(); n > 0 {
		if _, err := io.CopyN(clientConn, backBR, int64(n)); err != nil {
			return
		}
	}
	if clientRW != nil && clientRW.Reader != nil {
		if n := clientRW.Reader.Buffered(); n > 0 {
			if _, err := io.CopyN(rawBack, clientRW.Reader, int64(n)); err != nil {
				return
			}
		}
	}

	_ = clientConn.SetDeadline(time.Time{})
	_ = rawBack.SetDeadline(time.Time{})

	type closeWriter interface {
		CloseWrite() error
	}
	done := make(chan struct{}, 2)
	go func() {
		_, _ = io.Copy(clientConn, rawBack)
		if cw, ok := clientConn.(closeWriter); ok {
			_ = cw.CloseWrite()
		}
		done <- struct{}{}
	}()
	go func() {
		_, _ = io.Copy(rawBack, clientConn)
		if cw, ok := rawBack.(closeWriter); ok {
			_ = cw.CloseWrite()
		}
		done <- struct{}{}
	}()

	<-done
	// Bound half-close teardown so neither goroutine leaks if a peer drops without FIN.
	teardownDeadline := time.Now().Add(2 * time.Second)
	_ = clientConn.SetDeadline(teardownDeadline)
	_ = rawBack.SetDeadline(teardownDeadline)
	<-done
}

// Start starts the Mux HTTP listener on listenPort (default 8085).
func (m *Mux) Start(listenPort int, eps []WebProxyEndpoint, secretHex string) error {
	var secrets []string
	if secretHex != "" {
		secrets = []string{secretHex}
	}
	return m.StartWithSecrets(listenPort, eps, secrets)
}

// StartWithSecrets starts the Mux HTTP listener with multiple user secrets.
// When already running on the same port, it updates endpoints in place; when listenPort
// changes, it binds the new listener first and only closes the previous listener on success.
func (m *Mux) StartWithSecrets(listenPort int, eps []WebProxyEndpoint, secrets []string) error {
	m.mu.Lock()
	defer m.mu.Unlock()

	if listenPort <= 0 {
		listenPort = DefaultListenPort
	}

	if m.running && m.listener != nil && m.listenPort == listenPort {
		m.endpoints = m.buildEndpointsWithSecrets(listenPort, eps, secrets)
		return nil
	}

	addr := fmt.Sprintf("127.0.0.1:%d", listenPort)
	rawLn, err := net.Listen("tcp", addr)
	if err != nil {
		return fmt.Errorf("mux listen on %s failed: %w", addr, err)
	}
	ln := &loopbackBufListener{Listener: rawLn}

	srv := &http.Server{
		Handler: m,
		// A relay request can remain active for the lifetime of a media upload,
		// download, or a carrier long-poll.  ReadTimeout and WriteTimeout are
		// absolute deadlines in net/http, so setting them here used to cut a
		// healthy transfer after 120 seconds (and IdleTimeout after 60 seconds).
		// Bound only header parsing; protocol-level tproxy limits handle idle
		// sessions and carrier retries.
		ReadHeaderTimeout: 15 * time.Second,
	}

	oldSrv := m.server
	oldLn := m.listener

	m.endpoints = m.buildEndpointsWithSecrets(listenPort, eps, secrets)
	m.listener = ln
	m.server = srv
	m.listenPort = listenPort
	m.running = true

	go func() {
		_ = srv.Serve(ln)
	}()

	if oldSrv != nil {
		_ = oldSrv.Close()
	}
	if oldLn != nil {
		_ = oldLn.Close()
	}

	return nil
}

// Stop stops the Mux listener and closes active connections.
func (m *Mux) Stop() error {
	m.mu.Lock()
	defer m.mu.Unlock()

	if !m.running {
		return nil
	}

	var err error
	if m.server != nil {
		err = m.server.Close()
	}
	if m.listener != nil {
		if lerr := m.listener.Close(); lerr != nil && !errors.Is(lerr, net.ErrClosed) && err == nil {
			err = lerr
		}
	}

	m.running = false
	m.listenPort = 0
	m.server = nil
	m.listener = nil
	return err
}

// IsRunning reports whether the Mux listener is running.
func (m *Mux) IsRunning() bool {
	m.mu.RLock()
	defer m.mu.RUnlock()
	return m.running
}

// ListenPort returns the active TCP port bound by the Mux listener (or 0 if stopped).
func (m *Mux) ListenPort() int {
	m.mu.RLock()
	defer m.mu.RUnlock()
	if !m.running {
		return 0
	}
	return m.listenPort
}
