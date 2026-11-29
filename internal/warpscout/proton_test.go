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
