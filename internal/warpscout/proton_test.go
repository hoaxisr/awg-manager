package warpscout

import (
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"
)

func testProtonPubKey(seed byte) string {
	b := make([]byte, 32)
	for i := range b {
		b[i] = seed + byte(i)
	}
	return base64.StdEncoding.EncodeToString(b)
}

func TestGenerateProtonKeyPair(t *testing.T) {
	priv, pub, pemStr, err := GenerateProtonKeyPair()
	if err != nil {
		t.Fatalf("GenerateProtonKeyPair: %v", err)
	}
	if len(decodeB64(priv)) != 32 || len(decodeB64(pub)) != 32 {
		t.Fatalf("invalid WG key lengths: priv=%d pub=%d", len(decodeB64(priv)), len(decodeB64(pub)))
	}
	if !strings.Contains(pemStr, "-----BEGIN PUBLIC KEY-----") {
		t.Fatalf("expected SPKI PEM, got %q", pemStr)
	}
}

func TestStoreProtonRoundTrip(t *testing.T) {
	dir := t.TempDir()
	cipher := NewLocalCipher(dir)
	st, err := NewStore(dir, cipher)
	if err != nil {
		t.Fatalf("NewStore: %v", err)
	}
	now := time.Now().UTC().Truncate(time.Second)
	acct := &ProtonAccount{
		ID:               "uid-1",
		PrivateKey:       testProtonPubKey(1),
		PublicKey:        testProtonPubKey(2),
		AddressV4:        ProtonDefaultIPv4,
		DNSV4:            ProtonDefaultDNS,
		Session:          json.RawMessage(`{"uid":"uid-1","token":"secret"}`),
		SessionCreatedAt: now,
		CertExpiration:   now.Add(365 * 24 * time.Hour),
		CreatedAt:        now,
	}
	if err := st.SetProtonAccount(acct); err != nil {
		t.Fatalf("SetProtonAccount: %v", err)
	}
	srv := ProtonServer{
		ID: "srv-nl-1", Name: "NL-FREE#1", ExitCountry: "NL", City: "Amsterdam",
		Load: 22, Status: 1, EntryIP: "185.107.56.1", PublicKey: testProtonPubKey(3),
	}
	if err := st.SetProtonServers([]ProtonServer{srv}, now); err != nil {
		t.Fatalf("SetProtonServers: %v", err)
	}
	rec := ProtonTunnelRecord{
		TunnelMode: TargetNative, TunnelID: "t1", PublicKey: acct.PublicKey,
		ServerID: srv.ID, ServerName: srv.Name, ExitCountry: srv.ExitCountry, Port: 51820,
	}
	if err := st.UpsertProtonTunnel(rec); err != nil {
		t.Fatalf("UpsertProtonTunnel: %v", err)
	}

	reloaded, err := NewStore(dir, cipher)
	if err != nil {
		t.Fatalf("reload NewStore: %v", err)
	}
	gotAcct := reloaded.ProtonAccount()
	if gotAcct == nil || gotAcct.PrivateKey != acct.PrivateKey || string(gotAcct.Session) != string(acct.Session) {
		t.Fatalf("unexpected reloaded account: %+v", gotAcct)
	}
	gotSrvs, gotAt := reloaded.ProtonServers()
	if len(gotSrvs) != 1 || gotSrvs[0].ID != srv.ID || !gotAt.Equal(now) {
		t.Fatalf("unexpected reloaded servers: %+v at %v", gotSrvs, gotAt)
	}
	gotRec, ok := reloaded.FindProtonTunnel(TargetNative, "t1")
	if !ok || gotRec.ServerName != "NL-FREE#1" {
		t.Fatalf("FindProtonTunnel failed: ok=%v rec=%+v", ok, gotRec)
	}
	if err := reloaded.RemoveProtonTunnel(TargetNative, "t1"); err != nil {
		t.Fatalf("RemoveProtonTunnel: %v", err)
	}
	if _, ok := reloaded.FindProtonTunnel(TargetNative, "t1"); ok {
		t.Fatalf("expected tunnel record removed")
	}
}

func TestProtonConnectAndApplyAndWatchdogSwap(t *testing.T) {
	pk1 := testProtonPubKey(10)
	pk2 := testProtonPubKey(20)
	ts := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		switch r.URL.Path {
		case "/api/proton/session":
			_, _ = w.Write([]byte(`{"ok":true,"session":{"uid":"u123","accessToken":"tok"}}`))
		case "/api/proton/certificate":
			exp := time.Now().Add(365 * 24 * time.Hour).Unix()
			_ = json.NewEncoder(w).Encode(map[string]any{
				"ok":          true,
				"certificate": map[string]any{"expirationTime": exp, "refreshTime": exp - 3600},
				"session":     map[string]any{"uid": "u123", "accessToken": "tok2"},
			})
		case "/api/proton/servers":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"ok": true,
				"servers": []map[string]any{
					{"id": "s1", "name": "NL-FREE#1", "exitCountry": "NL", "city": "Amsterdam", "load": 25, "status": 1, "entryIp": "185.107.56.10", "publicKey": pk1},
					{"id": "s2", "name": "NL-FREE#2", "exitCountry": "NL", "city": "Amsterdam", "load": 40, "status": 1, "entryIp": "185.107.56.20", "publicKey": pk2},
				},
			})
		default:
			http.NotFound(w, r)
		}
	}))
	defer ts.Close()

	origBase := protonAPIBase
	protonAPIBase = ts.URL
	defer func() { protonAPIBase = origBase }()

	origVerifyAfter, origRetry := verifyAfterSwap, verifyRetryDelay
	verifyAfterSwap, verifyRetryDelay = time.Millisecond, time.Millisecond
	defer func() { verifyAfterSwap, verifyRetryDelay = origVerifyAfter, origRetry }()

	dir := t.TempDir()
	store, err := NewStore(dir, NewLocalCipher(dir))
	if err != nil {
		t.Fatalf("NewStore: %v", err)
	}

	var mu sync.Mutex
	outerWarp := TunnelRef{Mode: TargetNative, ID: "warp0", Name: "WARP", Iface: "nwg0", Endpoint: "162.159.192.1:2408", IsWarp: true, Running: true}
	tunnels := map[string]*TunnelRef{"native:warp0": &outerWarp}
	var lastSwapOpts SwapOptions

	fakeOps := &fakeProtonTunnelOps{
		listFn: func() []TunnelRef {
			mu.Lock()
			defer mu.Unlock()
			var out []TunnelRef
			for _, ref := range tunnels {
				out = append(out, *ref)
			}
			return out
		},
		getFn: func(mode TargetMode, id string) (*TunnelRef, error) {
			mu.Lock()
			defer mu.Unlock()
			ref, ok := tunnels[string(mode)+":"+id]
			if !ok {
				return nil, errors.New("not found")
			}
			cp := *ref
			return &cp, nil
		},
		createFn: func(mode TargetMode, name, conf string, opts CreateOptions) (*TunnelRef, error) {
			mu.Lock()
			defer mu.Unlock()
			if opts.ViaID != "warp0" || !strings.Contains(conf, "MTU = 1220") || !strings.Contains(conf, "DNS = 10.2.0.1") {
				return nil, errors.New("unexpected cascade conf")
			}
			ref := &TunnelRef{
				Mode: mode, ID: "proton1", Name: name, Iface: "nwg1",
				Endpoint: "185.107.56.10:51820", PeerPublicKey: pk1,
				IsProton: true, Running: true, ViaMode: opts.ViaMode, ViaTunnelID: opts.ViaID, ViaIface: "nwg0", ViaRunning: true,
			}
			tunnels[string(mode)+":proton1"] = ref
			cp := *ref
			return &cp, nil
		},
		swapFn: func(mode TargetMode, id, ep string, opts SwapOptions) error {
			mu.Lock()
			defer mu.Unlock()
			lastSwapOpts = opts
			ref := tunnels[string(mode)+":"+id]
			ref.Endpoint = ep
			if opts.PeerPublicKey != "" {
				ref.PeerPublicKey = opts.PeerPublicKey
			}
			return nil
		},
	}

	prober := &fakeProtonProber{
		fn: func(iface string) (TraceResult, error) {
			mu.Lock()
			ep := tunnels["native:proton1"].Endpoint
			mu.Unlock()
			if strings.HasPrefix(ep, "185.107.56.20:") {
				return TraceResult{IP: "185.107.56.20", Loc: "NL", Colo: "AMS", Warp: "off", LatencyMs: 42}, nil
			}
			return TraceResult{}, errors.New("timeout")
		},
	}

	svc := New(Deps{
		Store:   store,
		Tunnels: fakeOps,
		Prober:  prober,
		HTTP:    func(string) (*http.Client, error) { return ts.Client(), nil },
	})
	svc.Start()
	defer svc.Stop()

	st, err := svc.ProtonConnect(context.Background(), "")
	if err != nil {
		t.Fatalf("ProtonConnect: %v", err)
	}
	if st.Account == nil || len(st.Servers) != 2 {
		t.Fatalf("unexpected proton state: %+v", st)
	}

	// Strict ServerID should fail if unknown (never silently substitute another node)
	if _, err := svc.ProtonApply(context.Background(), ProtonApplyRequest{
		Action: "create", Mode: TargetNative, ServerID: "nonexistent", ViaMode: TargetNative, ViaID: "warp0",
	}); !errors.Is(err, ErrProtonServerNotFound) {
		t.Fatalf("expected ErrProtonServerNotFound for unknown serverId, got %v", err)
	}

	// Create Proton over WARP with autopilot enabled
	res, err := svc.ProtonApply(context.Background(), ProtonApplyRequest{
		Action: "create", Mode: TargetNative, ServerID: "s1", Port: 51820,
		Protocol: ProtocolAWG, ViaMode: TargetNative, ViaID: "warp0", EnableAutopilot: true,
	})
	if err != nil {
		t.Fatalf("ProtonApply create: %v", err)
	}
	if res.Tunnel == nil || !res.Tunnel.IsProton || res.ProfileID == "" {
		t.Fatalf("unexpected apply result: %+v", res)
	}

	// Export .conf
	exp, err := svc.ProtonExport(context.Background(), ProtonExportRequest{ServerID: "s1", Port: 443, Protocol: ProtocolWG})
	if err != nil || !strings.Contains(exp.Content, "185.107.56.10:443") || !strings.Contains(exp.Content, pk1) {
		t.Fatalf("ProtonExport failed: exp=%+v err=%v", exp, err)
	}

	// Watchdog auto-swap to s2 with PeerPublicKey update
	prof := store.Config().Profiles[0]
	prof.FailThreshold = 1
	ws := &watcherState{}
	svc.checkOnce(context.Background(), prof, ws)
	mu.Lock()
	gotEp := tunnels["native:proton1"].Endpoint
	gotKey := tunnels["native:proton1"].PeerPublicKey
	gotSwapMode := lastSwapOpts.VerifyMode
	mu.Unlock()
	if gotEp != "185.107.56.20:51820" || gotKey != pk2 || gotSwapMode != VerifyModeProton {
		t.Fatalf("expected swap to s2 (%s, %s), got ep=%s key=%s mode=%s", "185.107.56.20:51820", pk2, gotEp, gotKey, gotSwapMode)
	}
}

func TestProtonSessionErrorClassificationAndLazyFallbacks(t *testing.T) {
	// 1. 429 and 5xx responses mentioning "session"/"token" MUST NOT be classified as ErrProtonSessionInvalid,
	// so retry/fallback logic remains active.
	for _, code := range []int{http.StatusTooManyRequests, http.StatusInternalServerError, http.StatusBadGateway, http.StatusServiceUnavailable} {
		if isProtonSessionError(code, "upstream session timeout / token rate limit") {
			t.Fatalf("HTTP %d with 'session' in body must not be treated as session error", code)
		}
	}
	if !isProtonSessionError(http.StatusUnauthorized, "unauthorized") {
		t.Fatal("HTTP 401 must be treated as session error")
	}

	// 2. doProtonOp must NOT call ProtonHTTPFallbacks when primary succeeds,
	// and on 502 with "session" body it must retry and fall back without duplicating tried interfaces.
	store, err := NewStore(t.TempDir(), NewLocalCipher(t.TempDir()))
	if err != nil {
		t.Fatal(err)
	}
	var primaryHits, fallbackCalls, fallback2Hits int
	tsFail := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		primaryHits++
		w.WriteHeader(http.StatusBadGateway)
		_, _ = w.Write([]byte("upstream session timeout"))
	}))
	defer tsFail.Close()
	tsOK := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		fallback2Hits++
		_ = json.NewEncoder(w).Encode(map[string]any{"ok": true, "session": map[string]any{"uid": "u1"}})
	}))
	defer tsOK.Close()

	prevBase := protonAPIBase
	protonAPIBase = tsOK.URL
	defer func() { protonAPIBase = prevBase }()

	// Case A: primary succeeds -> ProtonHTTPFallbacks never called.
	svcOK := New(Deps{
		Store: store,
		HTTP:  func(string) (*http.Client, error) { return tsOK.Client(), nil },
		ProtonHTTPFallbacks: func(context.Context) []FallbackClient {
			fallbackCalls++
			return nil
		},
	})
	if err := svcOK.doProtonOp(context.Background(), "nwg3", func(hc *http.Client) error {
		_, _, err := ProtonCreateSession(context.Background(), hc)
		return err
	}); err != nil {
		t.Fatalf("expected primary success, got %v", err)
	}
	if fallbackCalls != 0 {
		t.Fatalf("expected lazy fallbacks (0 calls on primary success), got %d", fallbackCalls)
	}

	// Case B: primary returns 502 "upstream session timeout" -> falls back, skipping duplicate iface "nwg3".
	protonAPIBase = tsFail.URL
	fallbackCalls = 0
	fallback2Hits = 0
	dupHit := false
	svcFB := New(Deps{
		Store: store,
		HTTP:  func(string) (*http.Client, error) { return tsFail.Client(), nil },
		ProtonHTTPFallbacks: func(context.Context) []FallbackClient {
			fallbackCalls++
			return []FallbackClient{
				{
					Iface: "nwg3",
					Client: &http.Client{Transport: roundTripFunc(func(*http.Request) (*http.Response, error) {
						dupHit = true
						return nil, errors.New("duplicate iface should have been skipped")
					})},
				},
				{
					Iface: "nwg4",
					Client: &http.Client{Transport: roundTripFunc(func(r *http.Request) (*http.Response, error) {
						clone := r.Clone(r.Context())
						u, _ := http.NewRequestWithContext(r.Context(), r.Method, tsOK.URL+r.URL.Path, r.Body)
						clone.URL = u.URL
						return tsOK.Client().Transport.RoundTrip(clone)
					})},
				},
			}
		},
	})
	if err := svcFB.doProtonOp(context.Background(), "nwg3", func(hc *http.Client) error {
		_, _, err := ProtonCreateSession(context.Background(), hc)
		return err
	}); err != nil {
		t.Fatalf("expected fallback recovery after 502 session timeout, got %v", err)
	}
	if fallbackCalls != 1 || dupHit || fallback2Hits != 1 || primaryHits != 2 {
		t.Fatalf("unexpected retry/fallback behavior: primaryHits=%d fallbackCalls=%d dupHit=%v fallback2Hits=%d",
			primaryHits, fallbackCalls, dupHit, fallback2Hits)
	}
}

type roundTripFunc func(*http.Request) (*http.Response, error)

func (f roundTripFunc) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }

func TestProtonFetchServers_SanitizesAndDeduplicatesIDs(t *testing.T) {
	pk := base64.StdEncoding.EncodeToString(bytes.Repeat([]byte{0x77}, 32))
	ts := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_ = json.NewEncoder(w).Encode(map[string]any{
			"ok": true,
			"servers": []map[string]any{
				{"id": "", "name": "NL-FREE#1", "exitCountry": "nl", "load": 15, "status": 1, "entryIp": "185.107.56.1", "publicKey": pk},
				{"id": "", "name": "NL-FREE#1", "exitCountry": "nl", "load": 25, "status": 1, "entryIp": "185.107.56.1", "publicKey": pk},
				{"id": "dup", "name": "JP-FREE#1", "exitCountry": "jp", "load": 20, "status": 1, "entryIp": "185.107.56.2", "publicKey": pk},
				{"id": "dup", "name": "JP-FREE#2", "exitCountry": "jp", "load": 30, "status": 1, "entryIp": "185.107.56.3", "publicKey": pk},
			},
		})
	}))
	defer ts.Close()
	prevBase := protonAPIBase
	protonAPIBase = ts.URL
	defer func() { protonAPIBase = prevBase }()

	servers, err := ProtonFetchServers(context.Background(), ts.Client(), json.RawMessage(`{"uid":"u"}`))
	if err != nil {
		t.Fatalf("ProtonFetchServers: %v", err)
	}
	if len(servers) != 2 {
		t.Fatalf("expected 2 unique servers after dedup, got %d: %+v", len(servers), servers)
	}
	for _, s := range servers {
		if s.ID == "" {
			t.Fatalf("empty server ID leaked: %+v", s)
		}
	}
}

func TestProtonWatchdogFallbackPortAndPartialMutationRollback(t *testing.T) {
	prevVerify, prevRetry := verifyAfterSwap, verifyRetryDelay
	verifyAfterSwap, verifyRetryDelay = 0, 0
	defer func() { verifyAfterSwap, verifyRetryDelay = prevVerify, prevRetry }()

	store, err := NewStore(t.TempDir(), NewLocalCipher(t.TempDir()))
	if err != nil {
		t.Fatal(err)
	}
	priv, pub, _, err := GenerateProtonKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	if err := store.SetProtonAccount(&ProtonAccount{
		ID: "u1", PrivateKey: priv, PublicKey: pub,
		AddressV4: ProtonDefaultIPv4, DNSV4: ProtonDefaultDNS,
		CertExpiration: time.Now().Add(30 * 24 * time.Hour),
	}); err != nil {
		t.Fatal(err)
	}

	// 6 servers on NL: port 51820 is blocked on ALL of them, port 443 works.
	servers := make([]ProtonServer, 0, 6)
	for i := 0; i < 6; i++ {
		pk := base64.StdEncoding.EncodeToString(bytes.Repeat([]byte{byte(0x50 + i)}, 32))
		servers = append(servers, ProtonServer{
			ID: fmt.Sprintf("nl-%d", i), Name: fmt.Sprintf("NL-FREE#%d", i),
			ExitCountry: "NL", Load: 10 + i*5, Status: 1,
			EntryIP: fmt.Sprintf("185.107.56.%d", 10+i), PublicKey: pk,
		})
	}
	if err := store.SetProtonServers(servers, time.Now()); err != nil {
		t.Fatal(err)
	}

	var mu sync.Mutex
	curRef := &TunnelRef{
		Mode: TargetKernel, ID: "proton-direct", Name: "Proton Direct", Iface: "awg10",
		Endpoint: "185.107.56.10:51820", PeerPublicKey: servers[0].PublicKey, LocalPublicKey: pub,
		IsProton: true, Running: true,
	}
	if err := store.UpsertProtonTunnel(ProtonTunnelRecord{
		TunnelMode: TargetKernel, TunnelID: "proton-direct", PublicKey: pub,
		ServerID: "nl-0", ServerName: "NL-FREE#0", ExitCountry: "NL", Port: 51820, Protocol: ProtocolWG,
	}); err != nil {
		t.Fatal(err)
	}

	var swapErr error
	var rollbackSawOrig bool
	ops := &fakeProtonTunnelOps{
		listFn: func() []TunnelRef { mu.Lock(); defer mu.Unlock(); return []TunnelRef{*curRef} },
		getFn: func(TargetMode, string) (*TunnelRef, error) {
			mu.Lock()
			defer mu.Unlock()
			cp := *curRef
			return &cp, nil
		},
		createFn: func(TargetMode, string, string, CreateOptions) (*TunnelRef, error) {
			mu.Lock()
			defer mu.Unlock()
			cp := *curRef
			return &cp, nil
		},
		swapFn: func(_ TargetMode, _, ep string, opts SwapOptions) error {
			mu.Lock()
			defer mu.Unlock()
			curRef.Endpoint = ep
			if opts.PeerPublicKey != "" {
				curRef.PeerPublicKey = opts.PeerPublicKey
			}
			if ep == "185.107.56.10:51820" && opts.PeerPublicKey == servers[0].PublicKey {
				rollbackSawOrig = true
			}
			return swapErr
		},
	}

	prober := &fakeProtonProber{
		fn: func(string) (TraceResult, error) {
			mu.Lock()
			ep := curRef.Endpoint
			mu.Unlock()
			if strings.HasSuffix(ep, ":443") {
				return TraceResult{IP: "185.107.56.10", Loc: "NL", Colo: "AMS", LatencyMs: 35}, nil
			}
			return TraceResult{}, errors.New("port 51820 blocked")
		},
	}

	svc := New(Deps{Store: store, Tunnels: ops, Prober: prober})
	defer svc.Stop()

	// 1. Quick-create (all countries, empty Filters.AllowedCountries) must NOT lock autopilot to 1 country.
	res, err := svc.ProtonApply(context.Background(), ProtonApplyRequest{
		Action: "create", Mode: TargetKernel, Protocol: ProtocolWG, Port: 51820,
		EnableAutopilot: true, Filters: &Filters{Protocol: ProtocolWG, AllowedCountries: []string{}},
	})
	if err != nil || res.ProfileID == "" {
		t.Fatalf("quick-create failed: res=%+v err=%v", res, err)
	}
	if prof := store.Config().Profiles[0]; len(prof.Filters.AllowedCountries) != 0 {
		t.Fatalf("expected unrestricted AllowedCountries for quick-create all countries, got %v", prof.Filters.AllowedCountries)
	}

	// 2. Manual swap with Protocol="" ("keep") + EnableAutopilot preserves stored ProtocolWG.
	if _, err := svc.ProtonApply(context.Background(), ProtonApplyRequest{
		Action: "swap", Mode: TargetKernel, TargetID: "proton-direct", ServerID: "nl-1", Port: 51820,
		Protocol: "", EnableAutopilot: true, Filters: &Filters{AllowedCountries: []string{"NL"}, Ports: []int{51820}},
	}); err != nil {
		t.Fatalf("keep-protocol swap failed: %v", err)
	}
	if prof := store.Config().Profiles[0]; prof.Filters.Protocol != ProtocolWG {
		t.Fatalf("expected keep-protocol swap to preserve ProtocolWG, got %q", prof.Filters.Protocol)
	}

	// 3. Watchdog with 6 servers on blocked port 51820 MUST try fallback port 443 within 5 attempts and succeed.
	prof := store.Config().Profiles[0]
	prof.FailThreshold = 1
	svc.checkOnce(context.Background(), prof, &watcherState{})
	mu.Lock()
	gotEp := curRef.Endpoint
	mu.Unlock()
	if !strings.HasSuffix(gotEp, ":443") {
		t.Fatalf("expected watchdog to recover via fallback port 443 with 6 servers, got ep=%s", gotEp)
	}

	// 4. Partial-mutation rollback: SwapEndpoint mutates curRef then returns an error (e.g. Restart failure).
	// Watchdog MUST roll back to the pre-swap endpoint/key.
	mu.Lock()
	curRef.Endpoint = "185.107.56.10:51820"
	curRef.PeerPublicKey = servers[0].PublicKey
	rollbackSawOrig = false
	swapErr = errors.New("restart failed after peer write")
	mu.Unlock()
	ws := &watcherState{}
	svc.checkOnce(context.Background(), prof, ws)
	mu.Lock()
	rolledBack := rollbackSawOrig && curRef.Endpoint == "185.107.56.10:51820" && curRef.PeerPublicKey == servers[0].PublicKey
	mu.Unlock()
	if !rolledBack {
		t.Fatalf("expected partial-mutation rollback to original endpoint/key, got ep=%s rollbackSawOrig=%v", curRef.Endpoint, rollbackSawOrig)
	}

	// 5. Concurrent manual swap while swapProton is probing MUST skip rollback and preserve manual server.
	mu.Lock()
	curRef.Endpoint = "185.107.56.10:51820"
	curRef.PeerPublicKey = servers[0].PublicKey
	swapErr = nil
	mu.Unlock()
	manualKey := servers[5].PublicKey
	manualEp := "185.107.56.15:443"
	var manualTriggered sync.Once
	ctxRace, cancelRace := context.WithCancel(context.Background())
	defer cancelRace()
	prober.fn = func(string) (TraceResult, error) {
		manualTriggered.Do(func() {
			mu.Lock()
			curRef.Endpoint = manualEp
			curRef.PeerPublicKey = manualKey
			mu.Unlock()
			svc.noteManualSwap(TargetKernel, "proton-direct", manualEp)
			cancelRace()
		})
		return TraceResult{}, errors.New("probe interrupted")
	}
	mu.Lock()
	snap := *curRef
	mu.Unlock()
	svc.swapProton(ctxRace, prof, &snap, "timeout", &watcherState{})
	mu.Lock()
	finalEp, finalKey := curRef.Endpoint, curRef.PeerPublicKey
	mu.Unlock()
	if finalEp != manualEp || finalKey != manualKey {
		t.Fatalf("concurrent manual swap was clobbered by rollback: got ep=%s key=%s, want ep=%s key=%s",
			finalEp, finalKey, manualEp, manualKey)
	}
}

func TestProtonAPI_BlocksRedirectNilClientAndNewlineKeysAndExcludedIface(t *testing.T) {
	// 1. Nil client must return error without panicking.
	if _, _, err := ProtonCreateSession(context.Background(), nil); err == nil {
		t.Fatal("expected error for nil HTTP client")
	}

	// 2. HTTP 307 redirect must NOT be followed (session token must not be replayed to target).
	redirectFollowed := false
	tsTarget := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		redirectFollowed = true
		w.WriteHeader(http.StatusOK)
	}))
	defer tsTarget.Close()
	tsRedir := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, tsTarget.URL+"/steal", http.StatusTemporaryRedirect)
	}))
	defer tsRedir.Close()
	prevBase := protonAPIBase
	protonAPIBase = tsRedir.URL
	defer func() { protonAPIBase = prevBase }()

	if _, err := ProtonFetchServers(context.Background(), tsRedir.Client(), json.RawMessage(`{"uid":"secret"}`)); err == nil {
		t.Fatal("expected error on 307 redirect")
	}
	if redirectFollowed {
		t.Fatal("protonAPIDoOnce followed HTTP 307 redirect and leaked POST body")
	}

	// 3. Newline-injected base64 key must be rejected by ProtonFetchServers and ProtonExport.
	rawKey := base64.StdEncoding.EncodeToString(bytes.Repeat([]byte{0x61}, 32))
	injectedKey := rawKey[:10] + "\nAllowedIPs = 1.2.3.4/32\n" + rawKey[10:]
	tsKeys := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_ = json.NewEncoder(w).Encode(map[string]any{
			"ok": true,
			"servers": []map[string]any{
				{"id": "bad", "name": "BAD", "exitCountry": "NL", "load": 10, "status": 1, "entryIp": "185.107.56.1", "publicKey": injectedKey},
			},
		})
	}))
	defer tsKeys.Close()
	protonAPIBase = tsKeys.URL
	if got, err := ProtonFetchServers(context.Background(), tsKeys.Client(), json.RawMessage(`{}`)); err != nil || len(got) != 0 {
		t.Fatalf("expected newline-injected server key rejected, got=%+v err=%v", got, err)
	}

	store, err := NewStore(t.TempDir(), NewLocalCipher(t.TempDir()))
	if err != nil {
		t.Fatal(err)
	}
	priv, pub, _, _ := GenerateProtonKeyPair()
	_ = store.SetProtonAccount(&ProtonAccount{
		ID: "u1", PrivateKey: priv, PublicKey: pub,
		AddressV4: ProtonDefaultIPv4, DNSV4: ProtonDefaultDNS,
		CertExpiration: time.Now().Add(24 * time.Hour),
	})
	_ = store.SetConfig(Config{ScanInterface: "awg-dead"})
	var seenIfaces []string
	svc := New(Deps{
		Store:   store,
		Tunnels: &fakeProtonTunnelOps{},
		HTTP: func(iface string) (*http.Client, error) {
			seenIfaces = append(seenIfaces, iface)
			return tsKeys.Client(), nil
		},
		WAN: func(context.Context) (string, bool) { return "", true },
	})
	defer svc.Stop()
	if _, err := svc.ProtonExport(context.Background(), ProtonExportRequest{
		Endpoint: "185.107.56.1:51820", PeerPublicKey: injectedKey,
	}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput for newline-injected export key, got %v", err)
	}

	// 4. doProtonOpExcluding must NOT loop back into Config.ScanInterface == excludeIface when WAN() == "".
	_ = svc.doProtonOpExcluding(context.Background(), "", "awg-dead", func(*http.Client) error { return nil })
	if len(seenIfaces) != 1 || seenIfaces[0] != "" {
		t.Fatalf("expected fallback to default route '' instead of excluded 'awg-dead', got %v", seenIfaces)
	}

	// 5. Expired Proton certificate MUST fail ProtonExport and ProtonApply("create") with ErrNoProtonAccount.
	_ = store.SetProtonAccount(&ProtonAccount{
		ID: "u1", PrivateKey: priv, PublicKey: pub,
		AddressV4: ProtonDefaultIPv4, DNSV4: ProtonDefaultDNS,
		CertExpiration: time.Now().Add(10 * time.Minute), // within 1h expiration buffer
	})
	if _, err := svc.ProtonExport(context.Background(), ProtonExportRequest{
		Endpoint: "185.107.56.1:51820", PeerPublicKey: rawKey,
	}); !errors.Is(err, ErrNoProtonAccount) {
		t.Fatalf("expected ErrNoProtonAccount for expired cert on ProtonExport, got %v", err)
	}
	if _, err := svc.ProtonApply(context.Background(), ProtonApplyRequest{
		Action: "create", Mode: TargetKernel, Endpoint: "185.107.56.1:51820", PeerPublicKey: rawKey,
	}); !errors.Is(err, ErrNoProtonAccount) {
		t.Fatalf("expected ErrNoProtonAccount for expired cert on ProtonApply create, got %v", err)
	}
}

func TestProtonManualSwapOverlap_SerializedAndNotClobbered(t *testing.T) {
	prevVerify, prevRetry := verifyAfterSwap, verifyRetryDelay
	verifyAfterSwap, verifyRetryDelay = 0, 0
	defer func() { verifyAfterSwap, verifyRetryDelay = prevVerify, prevRetry }()

	store, err := NewStore(t.TempDir(), NewLocalCipher(t.TempDir()))
	if err != nil {
		t.Fatal(err)
	}
	priv, pub, _, _ := GenerateProtonKeyPair()
	_ = store.SetProtonAccount(&ProtonAccount{
		ID: "u1", PrivateKey: priv, PublicKey: pub,
		AddressV4: ProtonDefaultIPv4, DNSV4: ProtonDefaultDNS,
		CertExpiration: time.Now().Add(30 * 24 * time.Hour),
	})
	pk0 := base64.StdEncoding.EncodeToString(bytes.Repeat([]byte{0x70}, 32))
	pk1 := base64.StdEncoding.EncodeToString(bytes.Repeat([]byte{0x71}, 32))
	pk2 := base64.StdEncoding.EncodeToString(bytes.Repeat([]byte{0x72}, 32))
	_ = store.SetProtonServers([]ProtonServer{
		{ID: "s1", Name: "NL-FREE#1", ExitCountry: "NL", Load: 10, Status: 1, EntryIP: "185.107.56.11", PublicKey: pk1},
		{ID: "s2", Name: "NL-FREE#2", ExitCountry: "NL", Load: 20, Status: 1, EntryIP: "185.107.56.12", PublicKey: pk2},
	}, time.Now())

	var mu sync.Mutex
	curRef := &TunnelRef{
		Mode: TargetNative, ID: "proton1", Name: "Proton NL", Iface: "nwg4",
		Endpoint: "185.107.56.10:51820", PeerPublicKey: pk0, LocalPublicKey: pub,
		IsProton: true, Running: true,
	}
	_ = store.UpsertProtonTunnel(ProtonTunnelRecord{
		TunnelMode: TargetNative, TunnelID: "proton1", PublicKey: pub,
		ServerID: "s0", ServerName: "NL-FREE#0", ExitCountry: "NL", Port: 51820, Protocol: ProtocolAWG,
	})

	ops := &fakeProtonTunnelOps{
		listFn: func() []TunnelRef { mu.Lock(); defer mu.Unlock(); return []TunnelRef{*curRef} },
		getFn: func(TargetMode, string) (*TunnelRef, error) {
			mu.Lock()
			defer mu.Unlock()
			cp := *curRef
			return &cp, nil
		},
		swapFn: func(_ TargetMode, _, ep string, opts SwapOptions) error {
			mu.Lock()
			defer mu.Unlock()
			curRef.Endpoint = ep
			if opts.PeerPublicKey != "" {
				curRef.PeerPublicKey = opts.PeerPublicKey
			}
			return nil
		},
	}

	var svc *Service
	var manualDone chan error
	var triggerOnce sync.Once
	prober := &fakeProtonProber{
		fn: func(string) (TraceResult, error) {
			// While watchdog probes s1, user manually swaps to s1 (an endpoint watchdog already tried!)
			// with trimmed whitespace in TargetID. protonSwapMu ensures rollback never clobbers s1.
			triggerOnce.Do(func() {
				manualDone = make(chan error, 1)
				go func() {
					_, err := svc.ProtonApply(context.Background(), ProtonApplyRequest{
						Action: "swap", Mode: TargetNative, TargetID: "  proton1  ",
						ServerID: "s1", Port: 51820,
					})
					manualDone <- err
				}()
				// Wait briefly so manual ProtonApply completes before watchdog moves on.
				<-manualDone
			})
			return TraceResult{}, errors.New("probe failed")
		},
	}
	svc = New(Deps{Store: store, Tunnels: ops, Prober: prober})
	defer svc.Stop()

	prof := Profile{
		ID: "p1", Name: "Proton NL", Provider: ProviderProton, Enabled: true,
		TargetMode: TargetNative, TargetID: "proton1",
		Filters: Filters{Protocol: ProtocolAWG, AllowedCountries: []string{"NL"}, Ports: []int{51820}},
	}
	_ = store.SetConfig(Config{ProfileMode: ProfileModeSingle, ActiveProfileID: "p1", Profiles: []Profile{prof}})
	mu.Lock()
	snap := *curRef
	mu.Unlock()
	ws := &watcherState{fails: 2, backoffIx: 3}
	svc.swapProton(context.Background(), prof, &snap, "timeout", ws)

	mu.Lock()
	finalEp, finalKey := curRef.Endpoint, curRef.PeerPublicKey
	mu.Unlock()
	if finalEp != "185.107.56.11:51820" || finalKey != pk1 {
		t.Fatalf("overlapping manual ProtonApply swap was overwritten/rolled back: got ep=%s key=%s", finalEp, finalKey)
	}
	if rec, ok := store.FindProtonTunnel(TargetNative, "proton1"); !ok || rec.ServerID != "s1" {
		t.Fatalf("expected ProtonTunnelRecord to stay on manual s1, got %+v (ok=%v)", rec, ok)
	}
	if ws.fails != 0 || ws.backoffIx != 0 {
		t.Fatalf("expected watcher fails/backoff reset on manual preemption, got fails=%d backoffIx=%d", ws.fails, ws.backoffIx)
	}
	for _, w := range svc.State().Watch {
		if w.ProfileID == "p1" && w.State == WatchSwapping {
			t.Fatalf("profile stuck in WatchSwapping after manual preemption: %+v", w)
		}
	}
}

func TestSortProtonServers_LatencyAndLoadRanking(t *testing.T) {
	// Real-world measurements from home router: nearby EU nodes must outrank low-load distant Americas,
	// saturated >=95% nodes get penalized, unmeasured come after measured, offline always last.
	list := []ProtonServer{
		{ID: "off", Name: "NO-OFF#1", ExitCountry: "NO", Load: 10, PingMs: 40, Status: 0},
		{ID: "mx", Name: "MX-FREE#13", ExitCountry: "MX", Load: 20, PingMs: 190, Status: 1}, // 190 + 4 = 194
		{ID: "unm1", Name: "PL-FREE#2", ExitCountry: "PL", Load: 15, PingMs: 0, Status: 1},  // unmeasured
		{ID: "sat", Name: "DE-FREE#1", ExitCountry: "DE", Load: 99, PingMs: 60, Status: 1},  // 60 + 75 = 135
		{ID: "ch", Name: "CH-FREE#9", ExitCountry: "CH", Load: 88, PingMs: 92, Status: 1},   // 92 + 28 = 120
		{ID: "nl", Name: "NL-FREE#57", ExitCountry: "NL", Load: 72, PingMs: 78, Status: 1},  // 78 + 14 = 92
		{ID: "no", Name: "NO-FREE#1", ExitCountry: "NO", Load: 80, PingMs: 63, Status: 1},   // 63 + 20 = 83
		{ID: "unm2", Name: "US-FREE#1", ExitCountry: "US", Load: 30, PingMs: 0, Status: 1},  // unmeasured
	}
	sortProtonServers(list)
	want := []string{"no", "nl", "ch", "sat", "mx", "unm1", "unm2", "off"}
	for i, id := range want {
		if list[i].ID != id {
			t.Fatalf("pos %d: got %s (%+v), want %s; full order=%v", i, list[i].ID, list[i], id, list)
		}
	}

	// Fallback when no servers have pings: sorts by Load ascending.
	noPing := []ProtonServer{
		{ID: "no", Name: "NO-FREE#1", ExitCountry: "NO", Load: 80, Status: 1},
		{ID: "mx", Name: "MX-FREE#13", ExitCountry: "MX", Load: 20, Status: 1},
		{ID: "nl", Name: "NL-FREE#57", ExitCountry: "NL", Load: 72, Status: 1},
	}
	sortProtonServers(noPing)
	if noPing[0].ID != "mx" || noPing[1].ID != "nl" || noPing[2].ID != "no" {
		t.Fatalf("unexpected fallback load order: %+v", noPing)
	}

	// Extreme remote load values must clamp to 100 without int32 wraparound.
	if got := protonLoadPenalty(1 << 30); got != protonLoadPenalty(100) || got <= 0 {
		t.Fatalf("expected extreme load clamped to penalty(100)=%d, got %d", protonLoadPenalty(100), got)
	}
}

func TestProtonPingAndLatencyAwareApplyAndWatchdog(t *testing.T) {
	pkMX := testProtonPubKey(11)
	pkNO := testProtonPubKey(12)
	pkNL := testProtonPubKey(13)
	ts := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		switch r.URL.Path {
		case "/api/proton/session":
			_, _ = w.Write([]byte(`{"ok":true,"session":{"uid":"u-ping","accessToken":"tok"}}`))
		case "/api/proton/certificate":
			exp := time.Now().Add(365 * 24 * time.Hour).Unix()
			_ = json.NewEncoder(w).Encode(map[string]any{
				"ok":          true,
				"certificate": map[string]any{"expirationTime": exp, "refreshTime": exp - 3600},
				"session":     map[string]any{"uid": "u-ping", "accessToken": "tok2"},
			})
		case "/api/proton/servers":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"ok": true,
				"servers": []map[string]any{
					{"id": "mx-13", "name": "MX-FREE#13", "exitCountry": "MX", "city": "Mexico City", "load": 20, "status": 1, "entryIp": "84.20.27.44", "publicKey": pkMX},
					{"id": "no-1", "name": "NO-FREE#1", "exitCountry": "NO", "city": "Oslo", "load": 80, "status": 1, "entryIp": "185.107.56.11", "publicKey": pkNO},
					{"id": "nl-57", "name": "NL-FREE#57", "exitCountry": "NL", "city": "Amsterdam", "load": 72, "status": 1, "entryIp": "185.107.56.22", "publicKey": pkNL},
				},
			})
		default:
			http.NotFound(w, r)
		}
	}))
	defer ts.Close()

	prevBase := protonAPIBase
	protonAPIBase = ts.URL
	defer func() { protonAPIBase = prevBase }()
	prevVerify, prevRetry := verifyAfterSwap, verifyRetryDelay
	verifyAfterSwap, verifyRetryDelay = 0, 0
	defer func() { verifyAfterSwap, verifyRetryDelay = prevVerify, prevRetry }()

	dir := t.TempDir()
	store, err := NewStore(dir, NewLocalCipher(dir))
	if err != nil {
		t.Fatal(err)
	}

	var mu sync.Mutex
	var pingCalls []string
	pingMode := "warp" // "warp" -> NO=63, NL=78, MX=190; "wan" -> NL=55, NO=110, MX=210; "empty" -> no replies
	pinger := func(_ context.Context, iface string, ips []string) (map[string]int, error) {
		mu.Lock()
		pingCalls = append(pingCalls, iface)
		mode := pingMode
		mu.Unlock()
		if mode == "empty" {
			return map[string]int{}, nil
		}
		if iface == "ppp0" || mode == "wan" {
			return map[string]int{
				"84.20.27.44":   210,
				"185.107.56.11": 110,
				"185.107.56.22": 55,
			}, nil
		}
		return map[string]int{
			"84.20.27.44":   190,
			"185.107.56.11": 63,
			"185.107.56.22": 78,
		}, nil
	}

	outerWarp := TunnelRef{Mode: TargetKernel, ID: "warp11", Name: "WARP HEL", Iface: "opkgtun11", Endpoint: "162.159.192.187:1701", IsWarp: true, Running: true}
	tunnels := map[string]*TunnelRef{"kernel:warp11": &outerWarp}
	var lastCreatedEp string
	var lastSwapEp string
	ops := &fakeProtonTunnelOps{
		listFn: func() []TunnelRef {
			mu.Lock()
			defer mu.Unlock()
			out := make([]TunnelRef, 0, len(tunnels))
			for _, ref := range tunnels {
				out = append(out, *ref)
			}
			return out
		},
		getFn: func(mode TargetMode, id string) (*TunnelRef, error) {
			mu.Lock()
			defer mu.Unlock()
			ref, ok := tunnels[string(mode)+":"+id]
			if !ok {
				return nil, errors.New("not found")
			}
			cp := *ref
			return &cp, nil
		},
		createFn: func(mode TargetMode, name, conf string, opts CreateOptions) (*TunnelRef, error) {
			mu.Lock()
			defer mu.Unlock()
			ep := ""
			for _, line := range strings.Split(conf, "\n") {
				if strings.HasPrefix(strings.TrimSpace(line), "Endpoint = ") {
					ep = strings.TrimSpace(strings.TrimPrefix(strings.TrimSpace(line), "Endpoint = "))
				}
			}
			lastCreatedEp = ep
			id := "proton-new"
			if opts.ViaID == "" {
				id = "proton-direct"
			}
			ref := &TunnelRef{
				Mode: mode, ID: id, Name: name, Iface: "nwg3",
				Endpoint: ep, PeerPublicKey: pkNO, IsProton: true, Running: true,
				ViaMode: opts.ViaMode, ViaTunnelID: opts.ViaID, ViaIface: "opkgtun11", ViaRunning: true,
			}
			if opts.ViaID == "" {
				ref.ViaIface = ""
			}
			tunnels[string(mode)+":"+id] = ref
			cp := *ref
			return &cp, nil
		},
		swapFn: func(mode TargetMode, id, ep string, opts SwapOptions) error {
			mu.Lock()
			defer mu.Unlock()
			lastSwapEp = ep
			ref := tunnels[string(mode)+":"+id]
			ref.Endpoint = ep
			if opts.PeerPublicKey != "" {
				ref.PeerPublicKey = opts.PeerPublicKey
			}
			return nil
		},
	}
	prober := &fakeProtonProber{
		fn: func(string) (TraceResult, error) {
			mu.Lock()
			ep := tunnels["native:proton-new"].Endpoint
			mu.Unlock()
			if strings.HasPrefix(ep, "185.107.56.22:") {
				return TraceResult{IP: "185.107.56.22", Loc: "NL", Colo: "AMS", LatencyMs: 78}, nil
			}
			return TraceResult{}, errors.New("current server down")
		},
	}

	svc := New(Deps{
		Store:        store,
		Tunnels:      ops,
		Prober:       prober,
		ProtonPinger: pinger,
		HTTP:         func(string) (*http.Client, error) { return ts.Client(), nil },
		WAN:          func(context.Context) (string, bool) { return "ppp0", true },
	})
	defer svc.Stop()

	// 1. ProtonConnect over WARP (opkgtun11) automatically probes RTT and ranks NO #1, NL #2, MX #3.
	st, err := svc.ProtonConnect(context.Background(), "opkgtun11")
	if err != nil {
		t.Fatalf("ProtonConnect: %v", err)
	}
	if st.PingIface != "opkgtun11" || st.PingAt.IsZero() {
		t.Fatalf("expected PingIface=opkgtun11 and non-zero PingAt, got iface=%q at=%v", st.PingIface, st.PingAt)
	}
	if len(st.Servers) != 3 || st.Servers[0].ID != "no-1" || st.Servers[0].PingMs != 63 || st.Servers[1].ID != "nl-57" || st.Servers[2].ID != "mx-13" {
		t.Fatalf("expected ranked order NO(63), NL(78), MX(190), got %+v", st.Servers)
	}

	// 2. Quick-create over WARP opkgtun11 uses cached fresh pings (no extra probe) and picks NO-FREE#1 instead of MX-FREE#13.
	res, err := svc.ProtonApply(context.Background(), ProtonApplyRequest{
		Action: "create", Mode: TargetNative, Port: 51820, Protocol: ProtocolAWG,
		ViaMode: TargetKernel, ViaID: "warp11", EnableAutopilot: true,
		Filters: &Filters{Protocol: ProtocolAWG, MaxRTTMs: 120},
	})
	if err != nil {
		t.Fatalf("ProtonApply cascade auto-pick: %v", err)
	}
	if lastCreatedEp != "185.107.56.11:51820" || res.PingMs != 63 {
		t.Fatalf("expected cascade quick-create to pick NO-FREE#1 (63ms), got ep=%s pingMs=%d", lastCreatedEp, res.PingMs)
	}
	mu.Lock()
	callsAfterCascade := len(pingCalls)
	mu.Unlock()
	if callsAfterCascade != 1 {
		t.Fatalf("expected cached pings reused on same iface opkgtun11, got %d ping calls: %v", callsAfterCascade, pingCalls)
	}

	// 3. Direct create (no WARP, WAN=ppp0) detects pingIface mismatch, re-probes on ppp0, and picks NL-FREE#57 (55ms on WAN).
	resDirect, err := svc.ProtonApply(context.Background(), ProtonApplyRequest{
		Action: "create", Mode: TargetKernel, Port: 51820, Protocol: ProtocolAWG,
	})
	if err != nil {
		t.Fatalf("ProtonApply direct auto-pick: %v", err)
	}
	if lastCreatedEp != "185.107.56.22:51820" || resDirect.PingMs != 55 {
		t.Fatalf("expected direct quick-create to re-probe on ppp0 and pick NL-FREE#57 (55ms), got ep=%s pingMs=%d", lastCreatedEp, resDirect.PingMs)
	}

	// 4. Explicit ProtonPingServers with 0 replies returns error and preserves previous cached pings.
	mu.Lock()
	pingMode = "empty"
	mu.Unlock()
	if _, err := svc.ProtonPingServers(context.Background(), "opkgtun11"); err == nil {
		t.Fatal("expected error when 0 servers respond to explicit ProtonPingServers")
	}
	preserved, _, preservedIface, _ := store.ProtonServersWithPing()
	if preservedIface != "ppp0" || len(preserved) != 3 || preserved[0].PingMs == 0 {
		t.Fatalf("expected existing pings preserved after failed ping attempt, got iface=%q srvs=%+v", preservedIface, preserved)
	}

	// 5. Explicit ProtonPingServers on opkgtun11 restores opkgtun11 pings while preserving ServersUpdatedAt.
	_, origUpdatedAt := store.ProtonServers()
	mu.Lock()
	pingMode = "warp"
	mu.Unlock()
	stPing, err := svc.ProtonPingServers(context.Background(), "opkgtun11")
	if err != nil {
		t.Fatalf("ProtonPingServers: %v", err)
	}
	if stPing.PingIface != "opkgtun11" || !stPing.ServersUpdatedAt.Equal(origUpdatedAt) || stPing.Servers[0].ID != "no-1" {
		t.Fatalf("unexpected ProtonPingServers result: %+v", stPing)
	}

	// 6. Watchdog swapProton on proton-new (currently NO-FREE#1, via opkgtun11): must swap to NL-FREE#57 (78ms), NOT MX-FREE#13 (load 20%, 190ms).
	prof := store.Config().Profiles[0]
	prof.FailThreshold = 1
	svc.checkOnce(context.Background(), prof, &watcherState{})
	mu.Lock()
	gotSwap := lastSwapEp
	mu.Unlock()
	if gotSwap != "185.107.56.22:51820" {
		t.Fatalf("expected watchdog to swap to NL-FREE#57 (78ms) instead of MX-FREE#13 (190ms), got %s", gotSwap)
	}
}

func TestPreferProtonMaxRTT_ReordersAndFallsBack(t *testing.T) {
	// A has better combined score (110 + 2 = 112) than B (80 + 45 = 125),
	// but only B satisfies MaxRTTMs=100.
	a := ProtonServer{ID: "a", Name: "NL-FREE#1", Load: 10, PingMs: 110, Status: 1}
	b := ProtonServer{ID: "b", Name: "NO-FREE#1", Load: 96, PingMs: 80, Status: 1}
	c := ProtonServer{ID: "c", Name: "US-FREE#1", Load: 5, PingMs: 0, Status: 1}
	base := []ProtonServer{a, b, c}
	sortProtonServers(base)
	if base[0].ID != "a" || base[1].ID != "b" || base[2].ID != "c" {
		t.Fatalf("unexpected base order: %+v", base)
	}

	got := preferProtonMaxRTT(base, 100)
	if got[0].ID != "b" || got[1].ID != "a" || got[2].ID != "c" {
		t.Fatalf("expected preferProtonMaxRTT(100) to promote b before a, got %+v", got)
	}

	// When no server meets threshold, fall back to full ranked order without dropping candidates.
	fb := preferProtonMaxRTT(base, 50)
	if len(fb) != 3 || fb[0].ID != "a" || fb[1].ID != "b" || fb[2].ID != "c" {
		t.Fatalf("expected fallback order [a,b,c] when none <= 50ms, got %+v", fb)
	}
}

func TestProtonPingRegressions(t *testing.T) {
	pk1 := testProtonPubKey(31)
	pk2 := testProtonPubKey(32)

	// 1. ProtonFetchServers must strip untrusted remote pingMs values from JSON.
	ts := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_ = json.NewEncoder(w).Encode(map[string]any{
			"ok": true,
			"servers": []map[string]any{
				{"id": "s1", "name": "NL-FREE#1", "exitCountry": "NL", "load": 40, "status": 1, "entryIp": "185.107.56.11", "publicKey": pk1, "pingMs": 5},
				{"id": "s2", "name": "NO-FREE#1", "exitCountry": "NO", "load": 20, "status": 1, "entryIp": "185.107.56.22", "publicKey": pk2, "pingMs": 999},
			},
		})
	}))
	defer ts.Close()
	prevBase := protonAPIBase
	protonAPIBase = ts.URL
	defer func() { protonAPIBase = prevBase }()

	fetched, err := ProtonFetchServers(context.Background(), ts.Client(), json.RawMessage(`{"uid":"u"}`))
	if err != nil || len(fetched) != 2 {
		t.Fatalf("ProtonFetchServers: len=%d err=%v", len(fetched), err)
	}
	for _, s := range fetched {
		if s.PingMs != 0 {
			t.Fatalf("expected untrusted remote pingMs stripped to 0, got %+v", s)
		}
	}

	// 2. Store.ApplyProtonPings must no-op (applied=false) when 0 online servers match, preserving prior pings.
	dir := t.TempDir()
	store, err := NewStore(dir, NewLocalCipher(dir))
	if err != nil {
		t.Fatal(err)
	}
	now := time.Now().UTC().Truncate(time.Second)
	priv, pub, _, _ := GenerateProtonKeyPair()
	_ = store.SetProtonAccount(&ProtonAccount{
		ID: "u-reg", PrivateKey: priv, PublicKey: pub,
		AddressV4: ProtonDefaultIPv4, DNSV4: ProtonDefaultDNS,
		CertExpiration: now.Add(30 * 24 * time.Hour),
	})
	seeded := []ProtonServer{
		{ID: "s1", Name: "NL-FREE#1", ExitCountry: "NL", Load: 40, Status: 1, EntryIP: "185.107.56.11", PublicKey: pk1, PingMs: 63},
		{ID: "s2", Name: "NO-FREE#1", ExitCountry: "NO", Load: 20, Status: 1, EntryIP: "185.107.56.22", PublicKey: pk2, PingMs: 95},
	}
	if err := store.SetProtonServersWithPing(seeded, now, "opkgtun11", now); err != nil {
		t.Fatal(err)
	}
	applied, err := store.ApplyProtonPings(map[string]int{"9.9.9.9": 12}, "eth3", now.Add(time.Minute), now)
	if err != nil || applied {
		t.Fatalf("expected applied=false, err=nil for 0 matched IPs, got applied=%v err=%v", applied, err)
	}
	gotSrvs, _, gotIface, _ := store.ProtonServersWithPing()
	if gotIface != "opkgtun11" || gotSrvs[0].PingMs != 63 {
		t.Fatalf("ApplyProtonPings corrupted cache on 0-match: iface=%q srvs=%+v", gotIface, gotSrvs)
	}

	// 3. Direct ProtonApply must ignore WARP/VPN ScanInterface and probe via WAN (while still honoring explicit secondary WAN).
	_ = store.SetConfig(Config{ScanInterface: "opkgtun11"})
	var probedIfaces []string
	var createdCalls int
	var pingerBehavior string
	ops := &fakeProtonTunnelOps{
		listFn: func() []TunnelRef {
			return []TunnelRef{
				{Mode: TargetKernel, ID: "warp11", Name: "WARP HEL", Iface: "opkgtun11", IsWarp: true, Running: true},
			}
		},
		createFn: func(mode TargetMode, name, conf string, opts CreateOptions) (*TunnelRef, error) {
			createdCalls++
			return &TunnelRef{Mode: mode, ID: "p-dir", Name: name, Iface: "awg9", Endpoint: "185.107.56.22:51820", IsProton: true, Running: true}, nil
		},
	}
	var cancelReq context.CancelFunc
	svc := New(Deps{
		Store:   store,
		Tunnels: ops,
		WAN:     func(context.Context) (string, bool) { return "ppp0", true },
		Routes: func(context.Context) []RouteRef {
			return []RouteRef{
				{Name: "ppp0", Label: "ISP 1", Kind: "wan", Up: true},
				{Name: "eth3", Label: "ISP 2", Kind: "wan", Up: true},
				{Name: "opkgtun11", Label: "WARP HEL", Kind: "warp", Up: true},
			}
		},
		ProtonPinger: func(ctx context.Context, iface string, ips []string) (map[string]int, error) {
			probedIfaces = append(probedIfaces, iface)
			switch pingerBehavior {
			case "timeout":
				<-ctx.Done()
				return nil, ctx.Err()
			case "cancel":
				cancelReq()
				return nil, context.Canceled
			default:
				return map[string]int{"185.107.56.22": 50, "185.107.56.11": 80}, nil
			}
		},
	})
	defer svc.Stop()

	if _, err := svc.ProtonApply(context.Background(), ProtonApplyRequest{
		Action: "create", Mode: TargetKernel, Protocol: ProtocolAWG, Ifname: "opkgtun11",
	}); err != nil {
		t.Fatalf("direct ProtonApply with WARP Ifname/ScanInterface: %v", err)
	}
	if len(probedIfaces) != 1 || probedIfaces[0] != "ppp0" {
		t.Fatalf("expected direct ProtonApply to probe WAN ppp0 instead of WARP opkgtun11, got %v", probedIfaces)
	}

	// Explicit secondary WAN interface (eth3, kind="wan") must be honored.
	if _, err := svc.ProtonApply(context.Background(), ProtonApplyRequest{
		Action: "create", Mode: TargetKernel, Protocol: ProtocolAWG, Ifname: "eth3",
	}); err != nil {
		t.Fatalf("direct ProtonApply with secondary WAN eth3: %v", err)
	}
	if len(probedIfaces) != 2 || probedIfaces[1] != "eth3" {
		t.Fatalf("expected direct ProtonApply to honor secondary WAN eth3, got %v", probedIfaces)
	}

	// 4. Internal protonPingTimeout expiry with 0 replies returns clean Russian error (not raw context deadline exceeded).
	prevTimeout := protonPingTimeout
	protonPingTimeout = 25 * time.Millisecond
	defer func() { protonPingTimeout = prevTimeout }()
	pingerBehavior = "timeout"
	_, err = svc.ProtonPingServers(context.Background(), "opkgtun11")
	if err == nil || !strings.Contains(err.Error(), "не ответил на ICMP-пинг") || strings.Contains(err.Error(), "deadline exceeded") {
		t.Fatalf("expected clean Russian no-reply error on internal probe timeout, got %v", err)
	}

	// 5. Canceled caller ctx during resolveProtonCandidates probe must abort before Tunnels.Create.
	protonPingTimeout = 5 * time.Second
	pingerBehavior = "cancel"
	createdBefore := createdCalls
	reqCtx, cancel := context.WithCancel(context.Background())
	cancelReq = cancel
	defer cancel()
	_, err = svc.ProtonApply(reqCtx, ProtonApplyRequest{
		Action: "create", Mode: TargetKernel, Protocol: ProtocolAWG,
	})
	if !errors.Is(err, context.Canceled) {
		t.Fatalf("expected context.Canceled when caller cancels during probe, got %v", err)
	}
	if createdCalls != createdBefore {
		t.Fatalf("Tunnels.Create must not be called after canceled probe: calls=%d -> %d", createdBefore, createdCalls)
	}

	// 6. Explicit ServerID create on a different route must NOT leak cached PingMs from another interface.
	pingerBehavior = "ok"
	if err := store.SetProtonServersWithPing(seeded, now, "opkgtun11", now); err != nil {
		t.Fatal(err)
	}
	resExplicit, err := svc.ProtonApply(context.Background(), ProtonApplyRequest{
		Action: "create", Mode: TargetKernel, Protocol: ProtocolAWG, ServerID: "s1",
	})
	if err != nil {
		t.Fatalf("explicit ServerID direct create: %v", err)
	}
	if resExplicit.PingMs != 0 {
		t.Fatalf("expected PingMs=0 when explicit ServerID route (ppp0) differs from cached pingIface (opkgtun11), got %d", resExplicit.PingMs)
	}

	// 7. Cascade auto-pick with stopped outer WARP (outer.Iface == "") must clear cached pings,
	// fall back to load order (s2 load 20 before s1 load 40), and return PingMs == 0.
	var stoppedCreatedEp string
	ops.getFn = func(mode TargetMode, id string) (*TunnelRef, error) {
		if mode == TargetNative && id == "warp-stopped" {
			return &TunnelRef{Mode: TargetNative, ID: "warp-stopped", Name: "WARP Stopped", Iface: "", IsWarp: true, Running: false}, nil
		}
		return nil, errors.New("not found")
	}
	ops.createFn = func(mode TargetMode, name, conf string, opts CreateOptions) (*TunnelRef, error) {
		for _, line := range strings.Split(conf, "\n") {
			if strings.HasPrefix(strings.TrimSpace(line), "Endpoint = ") {
				stoppedCreatedEp = strings.TrimSpace(strings.TrimPrefix(strings.TrimSpace(line), "Endpoint = "))
			}
		}
		return &TunnelRef{Mode: mode, ID: "p-cas", Name: name, Iface: "nwg9", Endpoint: stoppedCreatedEp, IsProton: true, Running: true}, nil
	}
	resStoppedOuter, err := svc.ProtonApply(context.Background(), ProtonApplyRequest{
		Action: "create", Mode: TargetNative, Protocol: ProtocolAWG, ViaMode: TargetNative, ViaID: "warp-stopped",
	})
	if err != nil {
		t.Fatalf("cascade create with empty outer.Iface: %v", err)
	}
	if stoppedCreatedEp != "185.107.56.22:51820" || resStoppedOuter.PingMs != 0 {
		t.Fatalf("expected load fallback to s2 (185.107.56.22:51820) with PingMs=0 when outer.Iface=='', got ep=%s pingMs=%d", stoppedCreatedEp, resStoppedOuter.PingMs)
	}

	// 8. Backward wall-clock jump (Now earlier than persisted PingAt) must invalidate ping cache and trigger re-probe.
	futurePingAt := now.Add(2 * time.Hour)
	if err := store.SetProtonServersWithPing(seeded, now, "ppp0", futurePingAt); err != nil {
		t.Fatal(err)
	}
	probedBefore := len(probedIfaces)
	svcClock := New(Deps{
		Store:   store,
		Tunnels: ops,
		Now:     func() time.Time { return now },
		WAN:     func(context.Context) (string, bool) { return "ppp0", true },
		ProtonPinger: func(ctx context.Context, iface string, ips []string) (map[string]int, error) {
			probedIfaces = append(probedIfaces, iface)
			return map[string]int{"185.107.56.22": 45, "185.107.56.11": 75}, nil
		},
	})
	defer svcClock.Stop()
	resClock, err := svcClock.ProtonApply(context.Background(), ProtonApplyRequest{
		Action: "create", Mode: TargetKernel, Protocol: ProtocolAWG,
	})
	if err != nil {
		t.Fatalf("direct create after backward clock jump: %v", err)
	}
	if len(probedIfaces) != probedBefore+1 || resClock.PingMs != 45 {
		t.Fatalf("expected re-probe on backward clock jump (Now < PingAt), probes=%d->%d pingMs=%d", probedBefore, len(probedIfaces), resClock.PingMs)
	}

	// 9. Cascade swap with ViaTunnelID != "" and empty ViaIface must NOT probe WAN or leak cached WAN PingMs.
	if err := store.SetProtonServersWithPing(seeded, now, "ppp0", now); err != nil {
		t.Fatal(err)
	}
	var swappedEp string
	ops.getFn = func(mode TargetMode, id string) (*TunnelRef, error) {
		if mode == TargetNative && id == "p-cas-stopped" {
			return &TunnelRef{
				Mode: TargetNative, ID: "p-cas-stopped", Name: "Proton Cas", Iface: "nwg9",
				Endpoint: "185.107.56.99:51820", IsProton: true, Running: false,
				ViaMode: TargetNative, ViaTunnelID: "warp-stopped", ViaIface: "",
			}, nil
		}
		return nil, errors.New("not found")
	}
	ops.swapFn = func(_ TargetMode, _, ep string, _ SwapOptions) error {
		swappedEp = ep
		return nil
	}
	probesBeforeSwap := len(probedIfaces)
	resCasSwapAuto, err := svcClock.ProtonApply(context.Background(), ProtonApplyRequest{
		Action: "swap", Mode: TargetNative, TargetID: "p-cas-stopped",
	})
	if err != nil {
		t.Fatalf("cascade swap auto-pick with empty ViaIface: %v", err)
	}
	if len(probedIfaces) != probesBeforeSwap || swappedEp != "185.107.56.22:51820" || resCasSwapAuto.PingMs != 0 {
		t.Fatalf("expected no WAN probe and load fallback to s2 with PingMs=0, probes=%d->%d ep=%s pingMs=%d",
			probesBeforeSwap, len(probedIfaces), swappedEp, resCasSwapAuto.PingMs)
	}
	resCasSwapExplicit, err := svcClock.ProtonApply(context.Background(), ProtonApplyRequest{
		Action: "swap", Mode: TargetNative, TargetID: "p-cas-stopped", ServerID: "s1",
	})
	if err != nil {
		t.Fatalf("cascade swap explicit ServerID with empty ViaIface: %v", err)
	}
	if resCasSwapExplicit.PingMs != 0 {
		t.Fatalf("expected PingMs=0 for explicit ServerID cascade swap with empty ViaIface, got %d", resCasSwapExplicit.PingMs)
	}

	// 10. Deleted stale ScanInterface and downed secondary WAN must fall back to active WAN (ppp0).
	_ = store.SetConfig(Config{ScanInterface: "opkgtun99"}) // deleted tunnel absent from Routes/Tunnels
	var directProbeLog []string
	svcWanFallback := New(Deps{
		Store:   store,
		Tunnels: ops,
		WAN:     func(context.Context) (string, bool) { return "ppp0", true },
		Routes: func(context.Context) []RouteRef {
			return []RouteRef{
				{Name: "ppp0", Label: "ISP 1", Kind: "wan", Up: true},
				{Name: "eth3", Label: "ISP 2", Kind: "wan", Up: false},
			}
		},
		ProtonPinger: func(_ context.Context, iface string, _ []string) (map[string]int, error) {
			directProbeLog = append(directProbeLog, iface)
			return map[string]int{"185.107.56.22": 48}, nil
		},
	})
	defer svcWanFallback.Stop()
	if got := svcWanFallback.resolveDirectProtonProbeIface(context.Background(), "", ""); got != "ppp0" {
		t.Fatalf("expected deleted ScanInterface to fall back to active WAN ppp0, got %q", got)
	}
	if got := svcWanFallback.resolveDirectProtonProbeIface(context.Background(), "eth3", ""); got != "ppp0" {
		t.Fatalf("expected downed secondary WAN eth3 to fall back to active WAN ppp0, got %q", got)
	}

	// 11. probeAndSortProtonBestEffort falls back to usedIface when preferredIface fails/returns 0 replies.
	var fallbackTried []string
	svcFallbackProbe := New(Deps{
		Store: store,
		ProtonPinger: func(_ context.Context, iface string, _ []string) (map[string]int, error) {
			fallbackTried = append(fallbackTried, iface)
			if iface == "opkgtun-dead" {
				return nil, errors.New("ENODEV")
			}
			return map[string]int{"185.107.56.22": 62, "185.107.56.11": 85}, nil
		},
	})
	defer svcFallbackProbe.Stop()
	probeList := []ProtonServer{
		{ID: "s1", Name: "NL-FREE#1", ExitCountry: "NL", Load: 40, Status: 1, EntryIP: "185.107.56.11", PublicKey: pk1},
		{ID: "s2", Name: "NO-FREE#1", ExitCountry: "NO", Load: 20, Status: 1, EntryIP: "185.107.56.22", PublicKey: pk2},
	}
	usedPingIface, usedPingAt := svcFallbackProbe.probeAndSortProtonBestEffort(context.Background(), "opkgtun-dead", "opkgtun11", "", probeList)
	if usedPingIface != "opkgtun11" || usedPingAt.IsZero() || probeList[0].ID != "s2" || probeList[0].PingMs != 62 {
		t.Fatalf("expected fallback to usedIface opkgtun11, got iface=%q at=%v tried=%v list=%+v", usedPingIface, usedPingAt, fallbackTried, probeList)
	}
}

type fakeProtonTunnelOps struct {
	listFn   func() []TunnelRef
	getFn    func(TargetMode, string) (*TunnelRef, error)
	createFn func(TargetMode, string, string, CreateOptions) (*TunnelRef, error)
	swapFn   func(TargetMode, string, string, SwapOptions) error
}

func (f *fakeProtonTunnelOps) List(context.Context) ([]TunnelRef, error) { return f.listFn(), nil }
func (f *fakeProtonTunnelOps) Get(_ context.Context, m TargetMode, id string) (*TunnelRef, error) {
	return f.getFn(m, id)
}
func (f *fakeProtonTunnelOps) Create(_ context.Context, m TargetMode, name, conf string, opts CreateOptions) (*TunnelRef, error) {
	return f.createFn(m, name, conf, opts)
}
func (f *fakeProtonTunnelOps) SwapEndpoint(_ context.Context, m TargetMode, id, ep string, opts SwapOptions) error {
	return f.swapFn(m, id, ep, opts)
}
func (f *fakeProtonTunnelOps) Rename(context.Context, TargetMode, string, string) error { return nil }

type fakeProtonProber struct {
	fn func(string) (TraceResult, error)
}

func (f *fakeProtonProber) Trace(_ context.Context, iface string) (TraceResult, error) {
	return f.fn(iface)
}
