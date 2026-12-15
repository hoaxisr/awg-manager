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

	if err := rt.ConfigureNDMS(ctx, "OpkgTun10", "opkgtun10", "172.16.0.3", warpscout.DefaultMTU, true); err != nil {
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
	if err := failRt.ConfigureNDMS(ctx, "OpkgTun10", "opkgtun10", "172.16.0.3", warpscout.DefaultMTU, true); err == nil {
		t.Fatal("expected error when SetDefaultRoute fails")
	}
}

func TestWarpMasqueRuntime_ConfigureNDMS_DiffsRunningConfigAndRespectsDefaultRouteFalse(t *testing.T) {
	ctx := context.Background()

	// 1. Already matching running-config -> 0 NDMS mutations, only kernel ipRunner.
	fg := ndmsquery.NewFakeGetter()
	fg.SetJSON("/show/interface/", `{"OpkgTun10":{"id":"OpkgTun10","type":"OpkgTun","description":"WARP MASQUE DME","interface-name":"opkgtun10","global":true,"address":"172.16.0.3","mask":"255.255.255.255","mtu":1280}}`)
	fg.SetJSON("/show/running-config", `{"message":[
		"interface OpkgTun10",
		"    description WARP MASQUE DME",
		"    security-level public",
		"    ip address 172.16.0.3 255.255.255.255",
		"    ip mtu 1280",
		"    ip tcp adjust-mss pmtu",
		"    ip global 32767",
		"    up",
		"!",
		"ip route default OpkgTun10 auto"
	]}`)
	queries := ndmsquery.NewQueries(ndmsquery.Deps{Getter: fg, Logger: ndmsquery.NopLogger()})
	poster := &ctxCheckingPoster{}
	cmds := ndmscommand.NewCommands(ndmscommand.Deps{
		Poster:  poster,
		Queries: queries,
		Save:    ndmscommand.NewSaveCoordinator(poster, nil, time.Hour, time.Hour, 0, nil),
	})
	var ipCalls int
	rt := &WarpMasqueRuntime{
		pool:     nil, // also verifies NDMS ops work without pool (used by cleanup)
		commands: cmds,
		queries:  queries,
		isOS5Fn:  func() bool { return true },
		ipRunner: func(context.Context, string, ...string) error { ipCalls++; return nil },
	}
	if err := rt.ConfigureNDMS(ctx, "OpkgTun10", "opkgtun10", "172.16.0.3", warpscout.DefaultMTU, true); err != nil {
		t.Fatalf("ConfigureNDMS matching running-config failed: %v", err)
	}
	if got := poster.snapshot(); len(got) != 0 {
		t.Fatalf("expected 0 NDMS mutations when running-config already matches, got %+v", got)
	}
	if ipCalls != 2 {
		t.Fatalf("expected 2 kernel ip calls (addr+link), got %d", ipCalls)
	}

	// 2. defaultRoute=false on fresh OpkgTun does NOT set ip global or ip route default.
	fg2 := ndmsquery.NewFakeGetter()
	fg2.SetJSON("/show/interface/", `{"OpkgTun11":{"id":"OpkgTun11","type":"OpkgTun","description":"WARP MASQUE NoDef","interface-name":"opkgtun11"}}`)
	fg2.SetJSON("/show/running-config", `{"message":["interface OpkgTun11","    description WARP MASQUE NoDef","!"]}`)
	q2 := ndmsquery.NewQueries(ndmsquery.Deps{Getter: fg2, Logger: ndmsquery.NopLogger()})
	p2 := &ctxCheckingPoster{}
	c2 := ndmscommand.NewCommands(ndmscommand.Deps{
		Poster:  p2,
		Queries: q2,
		Save:    ndmscommand.NewSaveCoordinator(p2, nil, time.Hour, time.Hour, 0, nil),
	})
	rt2 := &WarpMasqueRuntime{
		commands: c2,
		queries:  q2,
		isOS5Fn:  func() bool { return true },
		ipRunner: func(context.Context, string, ...string) error { return nil },
	}
	if err := rt2.ConfigureNDMS(ctx, "OpkgTun11", "opkgtun11", "172.16.0.4", warpscout.DefaultMTU, false); err != nil {
		t.Fatalf("ConfigureNDMS defaultRoute=false failed: %v", err)
	}
	for _, rec := range p2.snapshot() {
		if strings.Contains(rec.body, `"global"`) || strings.Contains(rec.body, `"default":true`) {
			t.Fatalf("defaultRoute=false must not set ip global or default route: %+v", p2.snapshot())
		}
	}

	// 3. DeleteNDMS works with pool=nil (cleanup path).
	if err := rt.DeleteNDMS(ctx, "OpkgTun10", "WARP MASQUE DME", ""); err != nil {
		t.Fatalf("DeleteNDMS with pool=nil failed: %v", err)
	}
	if len(poster.snapshot()) == 0 {
		t.Fatal("expected DeleteNDMS to post NDMS commands when pool=nil")
	}
}

func TestWarpMasqueRuntime_ConfigureNDMS_UpAfterDownWithStaleRunningConfig(t *testing.T) {
	ctx := context.Background()
	fg := ndmsquery.NewFakeGetter()
	fg.SetJSON("/show/interface/", `{"OpkgTun10":{"id":"OpkgTun10","type":"OpkgTun","description":"WARP MASQUE DME","interface-name":"opkgtun10","global":true,"address":"172.16.0.3","mask":"255.255.255.255","mtu":1280,"conf-layer":"running"}}`)
	fg.SetJSON("/show/running-config", `{"message":[
		"interface OpkgTun10",
		"    description WARP MASQUE DME",
		"    ip address 172.16.0.3 255.255.255.255",
		"    ip mtu 1280",
		"    ip tcp adjust-mss pmtu",
		"    ip global 1000",
		"    up",
		"!",
		"ip route default OpkgTun10 auto"
	]}`)
	queries := ndmsquery.NewQueries(ndmsquery.Deps{Getter: fg, Logger: ndmsquery.NopLogger()})
	poster := &ctxCheckingPoster{}
	commands := ndmscommand.NewCommands(ndmscommand.Deps{
		Poster:  poster,
		Queries: queries,
		Save:    ndmscommand.NewSaveCoordinator(poster, nil, time.Hour, time.Hour, 0, nil),
	})
	rt := &WarpMasqueRuntime{
		commands: commands,
		queries:  queries,
		isOS5Fn:  func() bool { return true },
		ipRunner: func(context.Context, string, ...string) error { return nil },
	}

	// Prime RunningConfig cache while OpkgTun10 is up.
	if _, err := queries.RunningConfig.Lines(ctx); err != nil {
		t.Fatal(err)
	}

	// Stop interface: NDMS Interfaces store switches ConfLayer to "disabled",
	// while RunningConfig stays cached with "up" (no async hook invalidation).
	fg.SetJSON("/show/interface/", `{"OpkgTun10":{"id":"OpkgTun10","type":"OpkgTun","description":"WARP MASQUE DME","interface-name":"opkgtun10","global":true,"address":"172.16.0.3","mask":"255.255.255.255","mtu":1280,"conf-layer":"disabled"}}`)
	if err := rt.DownNDMS(ctx, "OpkgTun10", "WARP MASQUE DME", ""); err != nil {
		t.Fatalf("DownNDMS failed: %v", err)
	}
	beforeStart := len(poster.snapshot())

	// Start again: ConfigureNDMS must NOT trust stale RunningConfig "up" and MUST post InterfaceUp.
	if err := rt.ConfigureNDMS(ctx, "OpkgTun10", "opkgtun10", "172.16.0.3", warpscout.DefaultMTU, true); err != nil {
		t.Fatalf("ConfigureNDMS failed: %v", err)
	}
	after := poster.snapshot()[beforeStart:]
	foundUp := false
	for _, rec := range after {
		if strings.Contains(rec.body, `"up"`) && !strings.Contains(rec.body, `"no":true`) {
			foundUp = true
			break
		}
	}
	if !foundUp {
		t.Fatalf("expected InterfaceUp to be posted despite stale RunningConfig cache, got %+v", after)
	}
}

func TestWarpMasqueRuntime_ConfigureNDMS_DefaultRouteFalseRemovesRouteBeforeClearingGlobal(t *testing.T) {
	ctx := context.Background()
	fg := ndmsquery.NewFakeGetter()
	fg.SetJSON("/show/interface/", `{"OpkgTun10":{"id":"OpkgTun10","type":"OpkgTun","description":"WARP MASQUE DME","interface-name":"opkgtun10","global":true,"address":"172.16.0.3","mask":"255.255.255.255","mtu":1280,"conf-layer":"running"}}`)
	fg.SetJSON("/show/running-config", `{"message":[
		"interface OpkgTun10",
		"    description WARP MASQUE DME",
		"    ip address 172.16.0.3 255.255.255.255",
		"    ip mtu 1280",
		"    ip tcp adjust-mss pmtu",
		"    ip global 1000",
		"    up",
		"!",
		"ip route default OpkgTun10 auto"
	]}`)
	queries := ndmsquery.NewQueries(ndmsquery.Deps{Getter: fg, Logger: ndmsquery.NopLogger()})
	poster := &ctxCheckingPoster{}
	commands := ndmscommand.NewCommands(ndmscommand.Deps{
		Poster:  poster,
		Queries: queries,
		Save:    ndmscommand.NewSaveCoordinator(poster, nil, time.Hour, time.Hour, 0, nil),
	})
	rt := &WarpMasqueRuntime{
		commands: commands,
		queries:  queries,
		isOS5Fn:  func() bool { return true },
		ipRunner: func(context.Context, string, ...string) error { return nil },
	}

	if err := rt.ConfigureNDMS(ctx, "OpkgTun10", "opkgtun10", "172.16.0.3", warpscout.DefaultMTU, false); err != nil {
		t.Fatalf("ConfigureNDMS defaultRoute=false failed: %v", err)
	}

	routeIdx, globalIdx := -1, -1
	for i, rec := range poster.snapshot() {
		if strings.Contains(rec.body, `"route"`) && strings.Contains(rec.body, `"default":true`) {
			routeIdx = i
		}
		if strings.Contains(rec.body, "no ip global") || strings.Contains(rec.body, `"global"`) {
			globalIdx = i
		}
	}
	if routeIdx < 0 || globalIdx < 0 || routeIdx > globalIdx {
		t.Fatalf("expected RemoveDefaultRoute before ClearIPGlobal (routeIdx=%d globalIdx=%d), posts=%+v", routeIdx, globalIdx, poster.snapshot())
	}
}

func TestWarpMasqueRuntime_SetDefaultRouteNDMS_RollbackOnPartialFailure(t *testing.T) {
	ctx := context.Background()

	// 1. Enabling: SetIPGlobal succeeds, SetDefaultRoute fails -> rolls back ClearIPGlobal.
	fg1 := ndmsquery.NewFakeGetter()
	fg1.SetJSON("/show/interface/", `{"OpkgTun10":{"id":"OpkgTun10","type":"OpkgTun","description":"WARP MASQUE DME","interface-name":"opkgtun10","global":false,"conf-layer":"running"}}`)
	fg1.SetJSON("/show/running-config", `{"message":["interface OpkgTun10","    description WARP MASQUE DME","    up","!"]}`)
	q1 := ndmsquery.NewQueries(ndmsquery.Deps{Getter: fg1, Logger: ndmsquery.NopLogger()})
	inner1 := &ctxCheckingPoster{}
	p1 := &failingRoutePoster{inner: inner1, failSubstr: `"default":true`}
	c1 := ndmscommand.NewCommands(ndmscommand.Deps{
		Poster:  p1,
		Queries: q1,
		Save:    ndmscommand.NewSaveCoordinator(p1, nil, time.Hour, time.Hour, 0, nil),
	})
	rt1 := &WarpMasqueRuntime{commands: c1, queries: q1, isOS5Fn: func() bool { return true }}
	if err := rt1.SetDefaultRouteNDMS(ctx, "OpkgTun10", "WARP MASQUE DME", "", true); err == nil {
		t.Fatal("expected error when SetDefaultRoute fails")
	}
	foundRollbackClear := false
	for _, rec := range inner1.snapshot() {
		if strings.Contains(rec.body, "no ip global") {
			foundRollbackClear = true
			break
		}
	}
	if !foundRollbackClear {
		t.Fatalf("expected ClearIPGlobal rollback after SetDefaultRoute failure, posts=%+v", inner1.snapshot())
	}

	// 2. Disabling: RemoveDefaultRoute succeeds, ClearIPGlobal fails -> rolls back SetDefaultRoute.
	fg2 := ndmsquery.NewFakeGetter()
	fg2.SetJSON("/show/interface/", `{"OpkgTun10":{"id":"OpkgTun10","type":"OpkgTun","description":"WARP MASQUE DME","interface-name":"opkgtun10","global":true,"conf-layer":"running"}}`)
	fg2.SetJSON("/show/running-config", `{"message":["interface OpkgTun10","    description WARP MASQUE DME","    ip global 1000","    up","!","ip route default OpkgTun10 auto"]}`)
	q2 := ndmsquery.NewQueries(ndmsquery.Deps{Getter: fg2, Logger: ndmsquery.NopLogger()})
	inner2 := &ctxCheckingPoster{}
	p2 := &failingRoutePoster{inner: inner2, failSubstr: "no ip global"}
	c2 := ndmscommand.NewCommands(ndmscommand.Deps{
		Poster:  p2,
		Queries: q2,
		Save:    ndmscommand.NewSaveCoordinator(p2, nil, time.Hour, time.Hour, 0, nil),
	})
	rt2 := &WarpMasqueRuntime{commands: c2, queries: q2, isOS5Fn: func() bool { return true }}
	if err := rt2.SetDefaultRouteNDMS(ctx, "OpkgTun10", "WARP MASQUE DME", "", false); err == nil {
		t.Fatal("expected error when ClearIPGlobal fails")
	}
	foundRollbackSetRoute := false
	for _, rec := range inner2.snapshot() {
		if strings.Contains(rec.body, `"default":true`) && !strings.Contains(rec.body, `"no":true`) {
			foundRollbackSetRoute = true
			break
		}
	}
	if !foundRollbackSetRoute {
		t.Fatalf("expected SetDefaultRoute rollback after ClearIPGlobal failure, posts=%+v", inner2.snapshot())
	}
}

func TestWarpMasqueRuntime_RefreshesStaleRunningConfigOnExternalEdit(t *testing.T) {
	ctx := context.Background()
	fg := ndmsquery.NewFakeGetter()
	fg.SetJSON("/show/interface/", `{"OpkgTun10":{"id":"OpkgTun10","type":"OpkgTun","description":"WARP MASQUE DME","interface-name":"opkgtun10","global":true,"address":"172.16.0.3","mask":"255.255.255.255","mtu":1280,"conf-layer":"running"}}`)
	fg.SetJSON("/show/running-config", `{"message":[
		"interface OpkgTun10",
		"    description WARP MASQUE DME",
		"    ip address 172.16.0.3 255.255.255.255",
		"    ip mtu 1280",
		"    ip tcp adjust-mss pmtu",
		"    ip global 1000",
		"    up",
		"!",
		"ip route default OpkgTun10 auto"
	]}`)
	q := ndmsquery.NewQueries(ndmsquery.Deps{Getter: fg, Logger: ndmsquery.NopLogger()})
	p := &ctxCheckingPoster{}
	c := ndmscommand.NewCommands(ndmscommand.Deps{
		Poster:  p,
		Queries: q,
		Save:    ndmscommand.NewSaveCoordinator(p, nil, time.Hour, time.Hour, 0, nil),
	})
	rt := &WarpMasqueRuntime{
		commands: c,
		queries:  q,
		isOS5Fn:  func() bool { return true },
		ipRunner: func(context.Context, string, ...string) error { return nil },
	}

	// Prime the 60-minute RunningConfig cache with ip global + default route present.
	if _, err := q.RunningConfig.Lines(ctx); err != nil {
		t.Fatal(err)
	}

	// External edit in Keenetic UI removes ip global and default route without invalidating cache.
	fg.SetJSON("/show/interface/", `{"OpkgTun10":{"id":"OpkgTun10","type":"OpkgTun","description":"WARP MASQUE DME","interface-name":"opkgtun10","global":false,"address":"172.16.0.3","mask":"255.255.255.255","mtu":1280,"conf-layer":"running"}}`)
	fg.SetJSON("/show/running-config", `{"message":[
		"interface OpkgTun10",
		"    description WARP MASQUE DME",
		"    ip address 172.16.0.3 255.255.255.255",
		"    ip mtu 1280",
		"    ip tcp adjust-mss pmtu",
		"    up",
		"!"
	]}`)

	// ConfigureNDMS detects rec.Global (false) != cached RunningConfig (true), fetches fresh RC,
	// and re-applies both SetIPGlobal and SetDefaultRoute.
	if err := rt.ConfigureNDMS(ctx, "OpkgTun10", "opkgtun10", "172.16.0.3", warpscout.DefaultMTU, true); err != nil {
		t.Fatalf("ConfigureNDMS failed: %v", err)
	}
	var sawGlobal, sawRoute bool
	for _, rec := range p.snapshot() {
		if strings.Contains(rec.body, `"global":{"auto":true}`) {
			sawGlobal = true
		}
		if strings.Contains(rec.body, `"route":{"default":true,"interface":"OpkgTun10"}`) {
			sawRoute = true
		}
	}
	if !sawGlobal || !sawRoute {
		t.Fatalf("expected ConfigureNDMS to re-apply global (%v) and default route (%v) after external edit, posts=%+v", sawGlobal, sawRoute, p.snapshot())
	}
}

func TestWarpScoutHandler_MasqueDeleteReturns409OnErrTunnelReferenced(t *testing.T) {
	wsStore, err := warpscout.NewStore(t.TempDir(), apiPlainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	if err := wsStore.SaveMasqueTunnel(warpscout.MasqueTunnel{
		ID: "masque-ref-1", Name: "WARP MASQUE DME", OpkgIndex: 10,
		Iface: "opkgtun10", NDMSName: "OpkgTun10", DefaultRoute: true,
		Masque: warpscout.MasqueParams{Transport: warpscout.MasqueTransportHTTP3, SNI: "yandex.ru", Port: 443},
	}); err != nil {
		t.Fatal(err)
	}
	svc := warpscout.New(warpscout.Deps{
		Store: wsStore,
		MasqueRefChecker: func(_ context.Context, tun warpscout.MasqueTunnel) error {
			return service.ErrTunnelReferenced{
				TunnelID:    tun.ID,
				RouterOther: []string{"cascade:Proton NL", "dns_route:YouTube"},
			}
		},
	})
	t.Cleanup(svc.Stop)
	h := NewWarpScoutHandler(svc, nil)

	rec := httptest.NewRecorder()
	h.MasqueDelete(rec, httptest.NewRequest(http.MethodPost, "/api/warpscout/masque/tunnels/delete",
		bytes.NewBufferString(`{"id":"masque-ref-1"}`)))
	if rec.Code != http.StatusConflict {
		t.Fatalf("expected 409 Conflict, got %d %s", rec.Code, rec.Body.String())
	}
	var body TunnelReferencedResponse
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatalf("decode 409 response: %v", err)
	}
	if body.Error != "tunnel_referenced" || body.Details.TunnelID != "masque-ref-1" || len(body.Details.RouterOther) != 2 {
		t.Fatalf("unexpected 409 payload: %+v", body)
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

	// Pre-seed orchestrator-owned ActiveWAN to verify API SetVia/BackupVia NEVER mutates it.
	if err := store.Update("awg10", func(tun *storage.AWGTunnel) error {
		tun.ActiveWAN = "eth3"
		return nil
	}); err != nil {
		t.Fatal(err)
	}

	// 1. Switch NativeWG to MASQUE OpkgTun10 via HTTP handler
	rec := httptest.NewRecorder()
	h.SetTunnelVia(rec, httptest.NewRequest(http.MethodPost, "/api/warpscout/tunnel/via",
		bytes.NewBufferString(`{"mode":"native","targetId":"awg10","viaMode":"masque","viaId":"masque-1"}`)))
	if rec.Code != http.StatusOK {
		t.Fatalf("SetTunnelVia native->masque failed: %d %s", rec.Code, rec.Body.String())
	}
	updated, err := store.Get("awg10")
	if err != nil || updated.ISPInterface != "OpkgTun10" || updated.ISPInterfaceLabel != "Через WARP MASQUE DME" || updated.ActiveWAN != "eth3" {
		t.Fatalf("unexpected store after SetVia (ActiveWAN must stay orchestrator-owned): %+v err=%v", updated, err)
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
	if updated.ISPInterface != "" || updated.ISPInterfaceLabel != "" || updated.ActiveWAN != "eth3" {
		t.Fatalf("expected empty ISPInterface and untouched ActiveWAN after direct SetVia, got %+v", updated)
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
	if afterRollback.ISPInterface != "" || afterRollback.ActiveWAN != "eth3" {
		t.Fatalf("expected store rolled back to empty ISPInterface with untouched ActiveWAN, got %+v", afterRollback)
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
