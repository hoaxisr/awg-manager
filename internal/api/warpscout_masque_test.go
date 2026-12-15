package api

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"testing"
	"time"

	ndms "github.com/hoaxisr/awg-manager/internal/ndms"
	ndmscommand "github.com/hoaxisr/awg-manager/internal/ndms/command"
	ndmsquery "github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/opkgtun"
	"github.com/hoaxisr/awg-manager/internal/storage"
	awgtesting "github.com/hoaxisr/awg-manager/internal/testing"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/service"
	"github.com/hoaxisr/awg-manager/internal/warpscout"
)

type failingRoutePoster struct {
	inner      *ctxCheckingPoster
	failSubstr string
}

func (p *failingRoutePoster) Post(ctx context.Context, payload any) (json.RawMessage, error) {
	b, _ := json.Marshal(payload)
	if p.failSubstr != "" && strings.Contains(string(b), p.failSubstr) {
		return nil, errors.New("route boom")
	}
	return p.inner.Post(ctx, payload)
}

func TestWarpMasqueRuntime_ConfigureAndDeleteNDMS_SetsAndRemovesDefaultRoute(t *testing.T) {
	ctx := context.Background()

	fg := ndmsquery.NewFakeGetter()
	fg.SetJSON("/show/interface/", `{"OpkgTun10":{"id":"OpkgTun10","type":"OpkgTun","description":"WARP MASQUE DME","interface-name":"opkgtun10"}}`)
	fg.SetJSON("/show/running-config", `{"message":["!"]}`)
	queries := ndmsquery.NewQueries(ndmsquery.Deps{Getter: fg, Logger: ndmsquery.NopLogger()})

	poster := &ctxCheckingPoster{}
	cmds := ndmscommand.NewCommands(ndmscommand.Deps{
		Poster:  poster,
		Queries: queries,
		Save:    ndmscommand.NewSaveCoordinator(poster, nil, time.Hour, time.Hour, 0, nil),
	})

	rt := &WarpMasqueRuntime{
		pool:     &opkgtun.Pool{},
		commands: cmds,
		queries:  queries,
		isOS5Fn:  func() bool { return true },
		ipRunner: func(context.Context, string, ...string) error { return nil },
	}

	if err := rt.ConfigureNDMS(ctx, "OpkgTun10", "opkgtun10", "172.16.0.3", warpscout.DefaultMTU); err != nil {
		t.Fatalf("ConfigureNDMS failed: %v", err)
	}

	posts := poster.snapshot()
	var idxGlobal, idxAddr, idxMTU, idxUp, idxRoute int = -1, -1, -1, -1, -1
	for i, rec := range posts {
		switch {
		case strings.Contains(rec.body, `"global":{"auto":true}`):
			idxGlobal = i
		case strings.Contains(rec.body, `"address":"172.16.0.3"`):
			idxAddr = i
		case strings.Contains(rec.body, `"mtu":1280`):
			idxMTU = i
		case strings.Contains(rec.body, `"up":true`):
			idxUp = i
		case strings.Contains(rec.body, `"route":{"default":true,"interface":"OpkgTun10"}`):
			idxRoute = i
		}
	}
	if idxGlobal < 0 || idxAddr < 0 || idxMTU < 0 || idxUp < 0 || idxRoute < 0 {
		t.Fatalf("missing expected NDMS commands in ConfigureNDMS: %+v", posts)
	}
	if idxRoute < idxUp {
		t.Fatalf("expected SetDefaultRoute after InterfaceUp, got up=%d route=%d", idxUp, idxRoute)
	}

	// DeleteNDMS must call RemoveDefaultRoute before ClearIPGlobal and DeleteOpkgTun.
	baseLen := len(posts)
	if err := rt.DeleteNDMS(ctx, "OpkgTun10", "WARP MASQUE DME", ""); err != nil {
		t.Fatalf("DeleteNDMS failed: %v", err)
	}
	delPosts := poster.snapshot()[baseLen:]
	var delRoute, delGlobal, delIface int = -1, -1, -1
	for i, rec := range delPosts {
		switch {
		case strings.Contains(rec.body, `"route":{"default":true,"interface":"OpkgTun10","no":true}`):
			delRoute = i
		case strings.Contains(rec.body, "no ip global"):
			delGlobal = i
		case strings.Contains(rec.body, `"OpkgTun10":{"no":true}`):
			delIface = i
		}
	}
	if delRoute < 0 || delGlobal < 0 || delIface < 0 || !(delRoute < delGlobal && delGlobal < delIface) {
		t.Fatalf("expected RemoveDefaultRoute -> ClearIPGlobal -> DeleteOpkgTun order, got route=%d global=%d iface=%d (%+v)", delRoute, delGlobal, delIface, delPosts)
	}

	// SetDefaultRoute failure must surface from ConfigureNDMS.
	failPoster := &failingRoutePoster{
		inner:      &ctxCheckingPoster{},
		failSubstr: `"default":true`,
	}
	failCmds := ndmscommand.NewCommands(ndmscommand.Deps{
		Poster:  failPoster,
		Queries: queries,
		Save:    ndmscommand.NewSaveCoordinator(failPoster, nil, time.Hour, time.Hour, 0, nil),
	})
	failRt := &WarpMasqueRuntime{
		pool:     &opkgtun.Pool{},
		commands: failCmds,
		queries:  queries,
		isOS5Fn:  func() bool { return true },
		ipRunner: func(context.Context, string, ...string) error { return nil },
	}
	if err := failRt.ConfigureNDMS(ctx, "OpkgTun10", "opkgtun10", "172.16.0.3", warpscout.DefaultMTU); err == nil {
		t.Fatal("expected error when SetDefaultRoute fails")
	}
}

func TestWarpScoutHandler_MasqueProbe(t *testing.T) {
	wsStore, err := warpscout.NewStore(t.TempDir(), apiPlainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	if err := wsStore.SaveMasqueTunnel(warpscout.MasqueTunnel{
		ID:        "masque-test-1",
		Name:      "WARP MASQUE DME",
		Enabled:   false,
		OpkgIndex: 10,
		Iface:     "opkgtun10",
		NDMSName:  "OpkgTun10",
		AddressV4: "172.16.0.3",
		Endpoint:  "162.159.198.2:443",
		Masque:    warpscout.MasqueParams{Transport: warpscout.MasqueTransportHTTP3, SNI: "yandex.ru", Port: 443},
	}); err != nil {
		t.Fatal(err)
	}

	svc := warpscout.New(warpscout.Deps{Store: wsStore})
	t.Cleanup(svc.Stop)
	h := NewWarpScoutHandler(svc, nil)

	// GET must return 405
	rec := httptest.NewRecorder()
	h.MasqueProbe(rec, httptest.NewRequest(http.MethodGet, "/api/warpscout/masque/tunnels/probe", nil))
	if rec.Code != http.StatusMethodNotAllowed {
		t.Fatalf("expected 405 for GET, got %d", rec.Code)
	}

	// Empty/unknown ID must return 400
	rec = httptest.NewRecorder()
	h.MasqueProbe(rec, httptest.NewRequest(http.MethodPost, "/api/warpscout/masque/tunnels/probe", bytes.NewBufferString(`{"id":""}`)))
	if rec.Code != http.StatusBadRequest {
		t.Fatalf("expected 400 for empty id, got %d %s", rec.Code, rec.Body.String())
	}

	rec = httptest.NewRecorder()
	h.MasqueProbe(rec, httptest.NewRequest(http.MethodPost, "/api/warpscout/masque/tunnels/probe", bytes.NewBufferString(`{"id":"masque-missing"}`)))
	if rec.Code != http.StatusBadRequest {
		t.Fatalf("expected 400 for unknown id, got %d %s", rec.Code, rec.Body.String())
	}

	// Stopped tunnel returns HTTP 200 with ok=false and human-readable error
	rec = httptest.NewRecorder()
	h.MasqueProbe(rec, httptest.NewRequest(http.MethodPost, "/api/warpscout/masque/tunnels/probe", bytes.NewBufferString(`{"id":"masque-test-1"}`)))
	if rec.Code != http.StatusOK {
		t.Fatalf("expected 200 for stopped tunnel probe, got %d %s", rec.Code, rec.Body.String())
	}
	var env struct {
		OK   bool `json:"ok"`
		Data struct {
			OK    bool   `json:"ok"`
			Error string `json:"error"`
		} `json:"data"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &env); err != nil {
		t.Fatalf("decode response failed: %v", err)
	}
	if env.Data.OK || env.Data.Error == "" {
		t.Fatalf("expected ok=false with error for stopped tunnel, got %+v", env.Data)
	}
}

func TestWarpScoutHandler_MasqueTestEndpoints(t *testing.T) {
	wsStore, err := warpscout.NewStore(t.TempDir(), apiPlainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	if err := wsStore.SaveMasqueTunnel(warpscout.MasqueTunnel{
		ID:        "masque-test-diag",
		Name:      "WARP MASQUE DME",
		Enabled:   false,
		OpkgIndex: 10,
		Iface:     "opkgtun10",
		NDMSName:  "OpkgTun10",
		AddressV4: "172.16.0.3",
		Endpoint:  "162.159.198.2:443",
		Masque:    warpscout.MasqueParams{Transport: warpscout.MasqueTransportHTTP3, SNI: "yandex.ru", Port: 443},
	}); err != nil {
		t.Fatal(err)
	}

	svc := warpscout.New(warpscout.Deps{Store: wsStore})
	t.Cleanup(svc.Stop)
	h := NewWarpScoutHandler(svc, nil)

	// Method checks
	for _, tc := range []struct {
		name string
		fn   http.HandlerFunc
		path string
	}{
		{"connectivity", h.MasqueTestConnectivity, "/api/warpscout/masque/tunnels/test-connectivity?id=masque-test-diag"},
		{"ip", h.MasqueTestIP, "/api/warpscout/masque/tunnels/test-ip?id=masque-test-diag"},
		{"speed", h.MasqueTestSpeed, "/api/warpscout/masque/tunnels/test-speed?id=masque-test-diag&server=1.1.1.1&port=5201&direction=download"},
	} {
		rec := httptest.NewRecorder()
		tc.fn(rec, httptest.NewRequest(http.MethodPost, tc.path, nil))
		if rec.Code != http.StatusMethodNotAllowed {
			t.Fatalf("%s: expected 405 for POST, got %d", tc.name, rec.Code)
		}
	}

	// Missing / unknown ID returns 400
	rec := httptest.NewRecorder()
	h.MasqueTestConnectivity(rec, httptest.NewRequest(http.MethodGet, "/api/warpscout/masque/tunnels/test-connectivity", nil))
	if rec.Code != http.StatusBadRequest {
		t.Fatalf("expected 400 for missing id, got %d", rec.Code)
	}
	rec = httptest.NewRecorder()
	h.MasqueTestIP(rec, httptest.NewRequest(http.MethodGet, "/api/warpscout/masque/tunnels/test-ip?id=missing", nil))
	if rec.Code != http.StatusBadRequest {
		t.Fatalf("expected 400 for unknown id, got %d", rec.Code)
	}

	// Stopped tunnel returns ReasonTunnelNotRunning for connectivity and TUNNEL_NOT_RUNNING for IP/speed
	rec = httptest.NewRecorder()
	h.MasqueTestConnectivity(rec, httptest.NewRequest(http.MethodGet, "/api/warpscout/masque/tunnels/test-connectivity?id=masque-test-diag", nil))
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), awgtesting.ReasonTunnelNotRunning) {
		t.Fatalf("expected 200 ReasonTunnelNotRunning, got %d %s", rec.Code, rec.Body.String())
	}

	rec = httptest.NewRecorder()
	h.MasqueTestIP(rec, httptest.NewRequest(http.MethodGet, "/api/warpscout/masque/tunnels/test-ip?id=masque-test-diag", nil))
	if !strings.Contains(rec.Body.String(), "TUNNEL_NOT_RUNNING") {
		t.Fatalf("expected TUNNEL_NOT_RUNNING for stopped test-ip, got %d %s", rec.Code, rec.Body.String())
	}

	rec = httptest.NewRecorder()
	h.MasqueTestSpeed(rec, httptest.NewRequest(http.MethodGet, "/api/warpscout/masque/tunnels/test-speed?id=masque-test-diag&server=1.1.1.1&port=5201&direction=download", nil))
	if rec.Code != http.StatusOK || !strings.Contains(rec.Header().Get("Content-Type"), "text/event-stream") ||
		!strings.Contains(rec.Body.String(), "event: error") || !strings.Contains(rec.Body.String(), "tunnel not running") {
		t.Fatalf("expected SSE error 'tunnel not running' for stopped test-speed, got %d ct=%q body=%s",
			rec.Code, rec.Header().Get("Content-Type"), rec.Body.String())
	}
}

type failRestartSvc struct {
	*stubTunnelSvc
	restartErr error
}

func (f *failRestartSvc) Restart(context.Context, string) error {
	return f.restartErr
}

func TestWarpTunnelOps_SetVia_AndHandler(t *testing.T) {
	ctx := context.Background()
	peerPub := "l8ruMGOv1tAle4+JixNxgnYI2dMCcFMl6ljEZQ0iAFg="
	sysPeerPub := "sysPeerKey12345678901234567890123456789012="

	fg := ndmsquery.NewFakeGetter()
	fg.SetJSON("/show/interface/", `{
		"Wireguard1":{"id":"Wireguard1","interface-name":"nwg1","type":"Wireguard","description":"Proton Native","state":"up","link":"up","wireguard":{"public-key":"PUB1=","peer":[]}},
		"Wireguard7":{"id":"Wireguard7","interface-name":"nwg7","type":"Wireguard","description":"Proton Sys","state":"up","link":"up","wireguard":{"public-key":"PUB7=","peer":[{"key":"`+sysPeerPub+`"}]}},
		"OpkgTun10":{"id":"OpkgTun10","interface-name":"opkgtun10","type":"OpkgTun","state":"up","link":"up"}
	}`)
	fg.SetRC("Wireguard1", `{"wireguard":{"peer":[{"key":"`+peerPub+`","comment":"proton"}]}}`)
	fg.SetRC("Wireguard7", `{"wireguard":{"peer":[{"key":"`+sysPeerPub+`","comment":"sys"}]}}`)
	fg.SetJSON("/show/running-config", `{"message":["!"]}`)

	queries := ndmsquery.NewQueries(ndmsquery.Deps{Getter: fg, Logger: ndmsquery.NopLogger()})
	poster := &ctxCheckingPoster{}
	cmds := ndmscommand.NewCommands(ndmscommand.Deps{
		Poster:  poster,
		Queries: queries,
		Save:    ndmscommand.NewSaveCoordinator(poster, nil, time.Hour, time.Hour, 0, nil),
	})

	dir := t.TempDir()
	store := storage.NewAWGTunnelStoreWithLockDir(dir, filepath.Join(dir, "locks"))
	if err := store.Create(&storage.AWGTunnel{
		ID:       "awg10",
		Name:     "Proton Native",
		Enabled:  true,
		Backend:  "nativewg",
		NWGIndex: 1,
		Interface: storage.AWGInterface{
			PrivateKey: "gZwP6wviWSsSUhp4AbX0iLuzKKVVTwlB5asMAQ+BWBE=",
			Address:    "10.2.0.2/32",
			MTU:        1220,
		},
		Peer: storage.AWGPeer{
			PublicKey: peerPub,
			Endpoint:  "185.183.34.165:51820",
		},
	}); err != nil {
		t.Fatal(err)
	}

	svc := &stubTunnelSvc{
		getFn: func(_ context.Context, id string) (*service.TunnelWithStatus, error) {
			tun, _ := store.Get(id)
			return &service.TunnelWithStatus{
				ID:            tun.ID,
				Name:          tun.Name,
				Backend:       tun.Backend,
				InterfaceName: "nwg1",
				ISPInterface:  tun.ISPInterface,
				State:         tunnel.StateRunning,
			}, nil
		},
	}

	sysSvc := &stubSystemTunnelSvc{
		tunnel: &ndms.SystemWireguardTunnel{
			ID:            "Wireguard7",
			InterfaceName: "nwg7",
			Description:   "Proton Sys",
			Status:        "up",
			Peer: &ndms.WireguardPeerInfo{
				PublicKey: sysPeerPub,
				Endpoint:  "95.173.205.167:5060",
			},
		},
	}

	ops := &WarpTunnelOps{
		Svc:      svc,
		Store:    store,
		System:   sysSvc,
		Commands: cmds,
		Queries:  queries,
		MasqueStatuses: func() []warpscout.MasqueTunnelStatus {
			return []warpscout.MasqueTunnelStatus{{
				ID:        "masque-1",
				Name:      "WARP MASQUE DME",
				Enabled:   true,
				Running:   true,
				OpkgIndex: 10,
				Iface:     "opkgtun10",
				NDMSName:  "OpkgTun10",
				AddressV4: "172.16.0.3",
				Endpoint:  "162.159.198.2:443",
			}}
		},
	}

	wsStore, err := warpscout.NewStore(t.TempDir(), apiPlainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	wsSvc := warpscout.New(warpscout.Deps{Store: wsStore, Tunnels: ops})
	t.Cleanup(wsSvc.Stop)
	h := NewWarpScoutHandler(wsSvc, nil)

	// 1. Switch NativeWG to MASQUE OpkgTun10 via HTTP handler
	rec := httptest.NewRecorder()
	h.SetTunnelVia(rec, httptest.NewRequest(http.MethodPost, "/api/warpscout/tunnel/via",
		bytes.NewBufferString(`{"mode":"native","targetId":"awg10","viaMode":"masque","viaId":"masque-1"}`)))
	if rec.Code != http.StatusOK {
		t.Fatalf("SetTunnelVia native->masque failed: %d %s", rec.Code, rec.Body.String())
	}
	updated, err := store.Get("awg10")
	if err != nil || updated.ISPInterface != "OpkgTun10" || updated.ISPInterfaceLabel != "Через WARP MASQUE DME" || updated.ActiveWAN != "opkgtun10" {
		t.Fatalf("unexpected store after SetVia: %+v err=%v", updated, err)
	}
	posts := poster.snapshot()
	if len(posts) == 0 || !strings.Contains(posts[len(posts)-1].body, `"via":"OpkgTun10"`) {
		t.Fatalf("expected NDMS peer connect via OpkgTun10, got %+v", posts)
	}

	// 2. Switch NativeWG back to direct WAN ("")
	basePosts := len(posts)
	if err := ops.SetVia(ctx, warpscout.TargetNative, "awg10", "", ""); err != nil {
		t.Fatalf("SetVia direct failed: %v", err)
	}
	updated, _ = store.Get("awg10")
	if updated.ISPInterface != "" || updated.ISPInterfaceLabel != "" || updated.ActiveWAN != "" {
		t.Fatalf("expected empty ISPInterface and ActiveWAN after direct SetVia, got %+v", updated)
	}
	directPosts := poster.snapshot()[basePosts:]
	if len(directPosts) == 0 || !strings.Contains(directPosts[len(directPosts)-1].body, `"connect":true`) {
		t.Fatalf("expected connect:true after direct SetVia, got %+v", directPosts)
	}

	// 3. Switch System WG to MASQUE OpkgTun10
	basePosts = len(poster.snapshot())
	if err := ops.SetVia(ctx, warpscout.TargetSystem, "Wireguard7", warpscout.TargetMasque, "masque-1"); err != nil {
		t.Fatalf("SetVia system->masque failed: %v", err)
	}
	sysPosts := poster.snapshot()[basePosts:]
	if len(sysPosts) == 0 || !strings.Contains(sysPosts[len(sysPosts)-1].body, `"via":"OpkgTun10"`) {
		t.Fatalf("expected system peer connect via OpkgTun10, got %+v", sysPosts)
	}

	// 4. Reject routing through an already-cascaded outer tunnel (Wireguard7 already goes via OpkgTun10).
	sysSvc.tunnel.Peer.Via = "OpkgTun10"
	sysSvc.tunnel.Peer.Endpoint = "162.159.192.1:2408"
	sysSvc.tunnel.Peer.PublicKey = warpscout.WarpPeerPublicKey
	if err := ops.SetVia(ctx, warpscout.TargetNative, "awg10", warpscout.TargetSystem, "Wireguard7"); !errors.Is(err, warpscout.ErrInvalidInput) {
		t.Fatalf("expected ErrInvalidInput when routing via already-cascaded outer tunnel, got %v", err)
	}
	// Reset Wireguard7 before remaining checks.
	sysSvc.tunnel.Peer.Via = ""
	sysSvc.tunnel.Peer.PublicKey = sysPeerPub

	// 5. UsesProxyPath tunnel triggers Svc.Restart on SetVia change.
	// Plain AWG without ASC firmware support uses proxy path in test env; verify Restart fires once.
	beforeRestarts := svc.restartCalls
	if err := ops.SetVia(ctx, warpscout.TargetNative, "awg10", warpscout.TargetMasque, "masque-1"); err != nil {
		t.Fatalf("SetVia native->masque failed: %v", err)
	}
	if svc.restartCalls != beforeRestarts+1 {
		t.Fatalf("expected proxy-path SetVia to call Restart once, before=%d after=%d", beforeRestarts, svc.restartCalls)
	}
	_ = ops.SetVia(ctx, warpscout.TargetNative, "awg10", "", "")

	// 4. Invalid modes / self-cascade reject with ErrInvalidInput (400)
	for _, body := range []string{
		`{"mode":"kernel","targetId":"awg10","viaMode":"masque","viaId":"masque-1"}`,
		`{"mode":"native","targetId":"awg10","viaMode":"native","viaId":"awg10"}`,
	} {
		rec = httptest.NewRecorder()
		h.SetTunnelVia(rec, httptest.NewRequest(http.MethodPost, "/api/warpscout/tunnel/via", bytes.NewBufferString(body)))
		if rec.Code != http.StatusBadRequest {
			t.Fatalf("expected 400 for %s, got %d %s", body, rec.Code, rec.Body.String())
		}
	}

	// 5. Rollback store if NDMS fails during SetPeerConnectVia
	failPoster := &failingRoutePoster{inner: &ctxCheckingPoster{}, failSubstr: `"connect"`}
	failCmds := ndmscommand.NewCommands(ndmscommand.Deps{
		Poster:  failPoster,
		Queries: queries,
		Save:    ndmscommand.NewSaveCoordinator(failPoster, nil, time.Hour, time.Hour, 0, nil),
	})
	opsFail := &WarpTunnelOps{
		Svc:            svc,
		Store:          store,
		Commands:       failCmds,
		Queries:        queries,
		MasqueStatuses: ops.MasqueStatuses,
	}
	if err := opsFail.SetVia(ctx, warpscout.TargetNative, "awg10", warpscout.TargetMasque, "masque-1"); err == nil {
		t.Fatal("expected SetVia to fail when NDMS command fails")
	}
	afterRollback, _ := store.Get("awg10")
	if afterRollback.ISPInterface != "" || afterRollback.ActiveWAN != "" {
		t.Fatalf("expected store rolled back to empty ISPInterface/ActiveWAN, got %+v", afterRollback)
	}

	// 6. BackupVia preserves raw WAN pinning (e.g. "ISP" / "eth3") across SetVia -> rollback
	if err := store.Update("awg10", func(tun *storage.AWGTunnel) error {
		tun.ISPInterface = "ISP"
		tun.ISPInterfaceLabel = "Ethernet"
		tun.ActiveWAN = "eth3"
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	restoreVia, err := ops.BackupVia(ctx, warpscout.TargetNative, "awg10")
	if err != nil {
		t.Fatalf("BackupVia failed: %v", err)
	}
	if err := ops.SetVia(ctx, warpscout.TargetNative, "awg10", warpscout.TargetMasque, "masque-1"); err != nil {
		t.Fatalf("SetVia before BackupVia restore failed: %v", err)
	}
	if err := restoreVia(ctx); err != nil {
		t.Fatalf("BackupVia restore failed: %v", err)
	}
	restored, _ := store.Get("awg10")
	if restored.ISPInterface != "ISP" || restored.ISPInterfaceLabel != "Ethernet" || restored.ActiveWAN != "eth3" {
		t.Fatalf("expected BackupVia to restore raw WAN pinning, got %+v", restored)
	}

	// 7. BackupVia captures and restores TargetSystem Peer.Via
	sysSvc.tunnel.Peer.Via = "OpkgTun10"
	restoreSysVia, err := ops.BackupVia(ctx, warpscout.TargetSystem, "Wireguard7")
	if err != nil {
		t.Fatalf("BackupVia system tunnel failed: %v", err)
	}
	sysSvc.tunnel.Peer.Via = ""
	beforeSysRestore := len(poster.snapshot())
	if err := restoreSysVia(ctx); err != nil {
		t.Fatalf("restoreSysVia failed: %v", err)
	}
	sysRestorePosts := poster.snapshot()[beforeSysRestore:]
	if len(sysRestorePosts) == 0 || !strings.Contains(sysRestorePosts[len(sysRestorePosts)-1].body, `"via":"OpkgTun10"`) {
		t.Fatalf("expected system BackupVia to restore via OpkgTun10, got %+v", sysRestorePosts)
	}

	// 8. applyViaRaw rolls back Store and NDMS SetPeerConnectVia if proxy-path Svc.Restart fails
	opsFailRestart := &WarpTunnelOps{
		Svc:            &failRestartSvc{stubTunnelSvc: svc, restartErr: errors.New("restart busy")},
		Store:          store,
		Commands:       cmds,
		Queries:        queries,
		MasqueStatuses: ops.MasqueStatuses,
	}
	beforeRestartPosts := len(poster.snapshot())
	if err := opsFailRestart.SetVia(ctx, warpscout.TargetNative, "awg10", warpscout.TargetMasque, "masque-1"); err == nil {
		t.Fatal("expected SetVia to fail when Restart fails")
	}
	afterRestartRollback, _ := store.Get("awg10")
	if afterRestartRollback.ISPInterface != "ISP" || afterRestartRollback.ActiveWAN != "eth3" {
		t.Fatalf("expected store rolled back to ISP/eth3 on Restart failure, got %+v", afterRestartRollback)
	}
	rbPosts := poster.snapshot()[beforeRestartPosts:]
	if len(rbPosts) < 2 || !strings.Contains(rbPosts[len(rbPosts)-1].body, `"via":"ISP"`) {
		t.Fatalf("expected NDMS SetPeerConnectVia rollback to ISP, got %+v", rbPosts)
	}
}
