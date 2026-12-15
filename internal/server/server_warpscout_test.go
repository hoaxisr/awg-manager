package server

import (
	"context"
	"errors"
	"net/http"
	"os"
	"path/filepath"
	"slices"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/backup"
	"github.com/hoaxisr/awg-manager/internal/clientroute"
	"github.com/hoaxisr/awg-manager/internal/dnsroute"
	"github.com/hoaxisr/awg-manager/internal/ndms"
	ndmsquery "github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/opkgtun"
	"github.com/hoaxisr/awg-manager/internal/storage"
	tunnelservice "github.com/hoaxisr/awg-manager/internal/tunnel/service"
	"github.com/hoaxisr/awg-manager/internal/tunnel/systemtunnel"
	"github.com/hoaxisr/awg-manager/internal/warpscout"
)

// После восстановления из резервной копии (маркер post-restore) «WARP Сканер»
// не пишет warpscout.json: до перезапуска демона состояние из памяти легло бы
// поверх восстановленного файла.
func TestWarpScout_NoWritesAfterRestore(t *testing.T) {
	s, _ := newGuardServer(t)
	s.registerRoutes(http.NewServeMux())
	if s.warpScout == nil {
		t.Fatal("сервис WARP Сканер не собран")
	}
	t.Cleanup(s.warpScout.Stop)
	cfg := warpscout.Config{AWG: warpscout.AWGParams{SignatureProfile: "none"}}
	if _, err := s.warpScout.SaveConfig(context.Background(), cfg); err != nil {
		t.Fatalf("до восстановления запись должна проходить: %v", err)
	}
	if err := backup.WritePostRestoreMarker(s.settings.DataDir()); err != nil {
		t.Fatal(err)
	}
	if _, err := s.warpScout.SaveConfig(context.Background(), cfg); !errors.Is(err, warpscout.ErrFrozen) {
		t.Fatalf("после восстановления запись должна отклоняться, err=%v", err)
	}
}

func TestKmodVersionAtLeast(t *testing.T) {
	cases := []struct {
		ver  string
		want bool
	}{
		{"3.1.20260906", true},
		{"v3.1.0", true},
		{"3.2", true},
		{"4.0.0", true},
		{"3.1-rc1", true},
		{"3.0.20260812", false},
		{"3.0", false},
		{"2.0.1", false},
		{"1.0.0", false},
		{"", false},
		{"invalid", false},
		{"3.x", false},
	}
	for _, tc := range cases {
		if got := kmodVersionAtLeast(tc.ver, 3, 1); got != tc.want {
			t.Errorf("kmodVersionAtLeast(%q, 3, 1) = %v, want %v", tc.ver, got, tc.want)
		}
	}
}

func TestBuildWarpScout_DoesNotOpenSecondStoreWhenPoolSetWithoutStore(t *testing.T) {
	emptyPool := func() *opkgtun.Pool {
		return opkgtun.NewPool(16, opkgtun.Source{
			Name: "test",
			Read: func(context.Context) (opkgtun.Taken, error) { return nil, nil },
		})
	}
	s, _ := newGuardServer(t)
	s.SetOpkgTunPool(emptyPool())
	// warpScoutStore intentionally left nil (simulates failed Store init at boot):
	// buildWarpScout must NOT open a second Store invisible to opkgPool.
	s.registerRoutes(http.NewServeMux())
	if s.warpScout != nil {
		t.Cleanup(s.warpScout.Stop)
		t.Fatal("expected warpScout nil when opkgPool is wired without shared warpScoutStore")
	}

	// With shared warpScoutStore wired, buildWarpScout succeeds using that exact store.
	s2, _ := newGuardServer(t)
	s2.SetOpkgTunPool(emptyPool())
	sharedStore, err := warpscout.NewStore(s2.settings.DataDir(), warpscout.NewLocalCipher(s2.settings.DataDir()))
	if err != nil {
		t.Fatal(err)
	}
	s2.SetWarpScoutStore(sharedStore)
	s2.registerRoutes(http.NewServeMux())
	if s2.warpScout == nil {
		t.Fatal("expected warpScout built when shared warpScoutStore is provided")
	}
	t.Cleanup(s2.warpScout.Stop)
}

type stubSysTunnelsForRef struct {
	systemtunnel.Service
	list []ndms.SystemWireguardTunnel
	err  error
}

func (f stubSysTunnelsForRef) List(context.Context) ([]ndms.SystemWireguardTunnel, error) {
	return f.list, f.err
}

func (f stubSysTunnelsForRef) ListFresh(context.Context) ([]ndms.SystemWireguardTunnel, error) {
	return f.list, f.err
}

type stubDNSRoutesForRef struct {
	api.DNSRouteService
	list []dnsroute.DomainList
	err  error
}

func (f stubDNSRoutesForRef) List(context.Context) ([]dnsroute.DomainList, error) {
	return f.list, f.err
}

type stubStaticRoutesForRef struct {
	api.StaticRouteService
	list []storage.StaticRouteList
	err  error
}

func (f stubStaticRoutesForRef) List() ([]storage.StaticRouteList, error) {
	return f.list, f.err
}

type stubClientRoutesForRef struct {
	clientroute.Service
	list []clientroute.ClientRoute
	err  error
}

func (f stubClientRoutesForRef) List() ([]clientroute.ClientRoute, error) {
	return f.list, f.err
}

type stubBoundOutboundsForRef struct {
	byIface map[string][]string
	err     error
}

func (f stubBoundOutboundsForRef) OutboundsBoundTo(iface string) ([]string, error) {
	if f.err != nil {
		return nil, f.err
	}
	return f.byIface[iface], nil
}

func TestCheckMasqueReferences_DetectsAllRefTypesAndFailsClosed(t *testing.T) {
	dir := t.TempDir()
	awgStore := storage.NewAWGTunnelStoreWithLockDir(filepath.Join(dir, "tunnels"), filepath.Join(dir, "locks"))
	if err := awgStore.Create(&storage.AWGTunnel{
		ID: "awg1", Name: "Proton NL", Backend: "nativewg", ISPInterface: "OpkgTun10",
	}); err != nil {
		t.Fatal(err)
	}
	settingsStore := storage.NewSettingsStore(dir)
	if err := settingsStore.Update(func(st *storage.Settings) error {
		st.KeenDNSCloud = &storage.KeenDNSCloudSettings{Enabled: true, Interface: "opkgtun10"}
		return nil
	}); err != nil {
		t.Fatal(err)
	}

	s := &Server{
		tunnels:  awgStore,
		settings: settingsStore,
		systemTunnelService: stubSysTunnelsForRef{
			list: []ndms.SystemWireguardTunnel{{
				ID: "Wireguard4", Description: "SysWG",
				Peer: &ndms.WireguardPeerInfo{Via: "OpkgTun10"},
			}},
		},
		dnsRouteService: stubDNSRoutesForRef{
			list: []dnsroute.DomainList{{
				ID: "d1", Name: "YouTube",
				Routes: []dnsroute.RouteTarget{{TunnelID: "system:OpkgTun10"}},
			}},
		},
		staticRouteService: stubStaticRoutesForRef{
			list: []storage.StaticRouteList{{
				ID: "s1", Name: "Corp Subnets", TunnelID: "system:OpkgTun10",
			}},
		},
		clientRouteService: stubClientRoutesForRef{
			list: []clientroute.ClientRoute{{
				ID: "c1", ClientIP: "192.168.1.50", ClientHostname: "Phone", TunnelID: "system:OpkgTun10",
			}},
		},
		boundOutbounds: stubBoundOutboundsForRef{
			byIface: map[string][]string{
				"opkgtun10": {`15-awg.json: outbounds["masque-out"]`},
			},
		},
	}

	tun := warpscout.MasqueTunnel{ID: "masque-1", Name: "WARP MASQUE", NDMSName: "OpkgTun10", Iface: "opkgtun10"}
	err := s.checkMasqueReferences(context.Background(), tun)
	var refErr tunnelservice.ErrTunnelReferenced
	if !errors.As(err, &refErr) {
		t.Fatalf("expected ErrTunnelReferenced, got %v", err)
	}
	for _, want := range []string{
		"cascade:Proton NL",
		"cascade:SysWG",
		"dns_route:YouTube",
		"static_route:Corp Subnets",
		"client_route:Phone",
		`15-awg.json: outbounds["masque-out"]`,
		"keendns_cloud:OpkgTun10",
	} {
		if !slices.Contains(refErr.RouterOther, want) {
			t.Fatalf("missing reference %q in %v", want, refErr.RouterOther)
		}
	}

	// Unreferenced tunnel returns nil.
	cleanTun := warpscout.MasqueTunnel{ID: "masque-2", Name: "Clean", NDMSName: "OpkgTun15", Iface: "opkgtun15"}
	if err := s.checkMasqueReferences(context.Background(), cleanTun); err != nil {
		t.Fatalf("expected nil for unreferenced tunnel, got %v", err)
	}

	// Read error fails closed (does not allow silent deletion).
	s.dnsRouteService = stubDNSRoutesForRef{err: errors.New("disk read error")}
	if err := s.checkMasqueReferences(context.Background(), cleanTun); err == nil {
		t.Fatal("expected fail-closed error when DNS route listing fails")
	}

	// Corrupt AWG tunnel file fails closed via ListStrict and is NOT quarantined/renamed on disk.
	corruptDir := filepath.Join(t.TempDir(), "tunnels")
	if err := os.MkdirAll(corruptDir, 0o755); err != nil {
		t.Fatal(err)
	}
	corruptPath := filepath.Join(corruptDir, "broken.json")
	if err := os.WriteFile(corruptPath, []byte("{corrupt"), 0o600); err != nil {
		t.Fatal(err)
	}
	sCorrupt := &Server{tunnels: storage.NewAWGTunnelStoreWithLockDir(corruptDir, filepath.Join(t.TempDir(), "locks"))}
	if err := sCorrupt.checkMasqueReferences(context.Background(), cleanTun); err == nil {
		t.Fatal("expected fail-closed error when a tunnel file is corrupt")
	}
	if _, err := os.Stat(corruptPath); err != nil {
		t.Fatalf("expected corrupt file left untouched on disk (no quarantine side effect), stat err=%v", err)
	}
}

func TestCheckMasqueReferences_SystemWGBypassesStaleCacheAndFailsClosed(t *testing.T) {
	ctx := context.Background()
	fg := ndmsquery.NewFakeGetter()
	fg.SetJSON("/show/interface/", `{
		"Wireguard4": {
			"id": "Wireguard4",
			"type": "Wireguard",
			"description": "SysWG",
			"wireguard": {"peer": [{"public-key": "k1", "via": "OpkgTun10"}]}
		}
	}`)
	fg.SetJSON("/show/rc/interface/", `{}`)
	queries := ndmsquery.NewQueries(ndmsquery.Deps{Getter: fg, Logger: ndmsquery.NopLogger()})
	sysSvc := systemtunnel.New(queries, nil, nil, nil)
	s := &Server{
		ndmsQueries:         queries,
		systemTunnelService: sysSvc,
	}
	tun := warpscout.MasqueTunnel{ID: "masque-1", Name: "WARP MASQUE", NDMSName: "OpkgTun10", Iface: "opkgtun10"}

	// Prime the 5-minute WGServers sysList cache with via=OpkgTun10.
	if _, err := sysSvc.List(ctx); err != nil {
		t.Fatal(err)
	}

	// 1. User clears connect via in Keenetic UI (without invalidating sysList cache):
	// checkMasqueReferences must see fresh NDMS state and NOT false-409.
	fg.SetJSON("/show/interface/", `{
		"Wireguard4": {
			"id": "Wireguard4",
			"type": "Wireguard",
			"description": "SysWG",
			"wireguard": {"peer": [{"public-key": "k1", "via": ""}]}
		}
	}`)
	if err := s.checkMasqueReferences(ctx, tun); err != nil {
		t.Fatalf("expected nil after connect via removed in NDMS despite warm cache, got %v", err)
	}

	// 2. User adds connect via on a second peer while caches are warm:
	// checkMasqueReferences must detect it immediately.
	fg.SetJSON("/show/interface/", `{
		"Wireguard4": {
			"id": "Wireguard4",
			"type": "Wireguard",
			"description": "SysWG",
			"wireguard": {"peer": [{"public-key": "k1", "via": ""}, {"public-key": "k2", "via": "OpkgTun10"}]}
		}
	}`)
	var refErr tunnelservice.ErrTunnelReferenced
	if err := s.checkMasqueReferences(ctx, tun); !errors.As(err, &refErr) || !slices.Contains(refErr.RouterOther, "cascade:SysWG") {
		t.Fatalf("expected ErrTunnelReferenced with cascade:SysWG, got %v", err)
	}

	// 3. Stopped/disabled system WireGuard omits runtime "wireguard" block in /show/interface/,
	// but persists connect.via in /show/rc/interface/: must still return 409 ErrTunnelReferenced.
	fg.SetJSON("/show/interface/", `{
		"Wireguard5": {
			"id": "Wireguard5",
			"type": "Wireguard",
			"state": "down",
			"description": "StoppedSysWG"
		}
	}`)
	fg.SetJSON("/show/rc/interface/", `{
		"Wireguard5": {
			"wireguard": {"peer": [{"key": "k5", "connect": true}, {"key": "k6", "connect": {"via": "OpkgTun10"}}]}
		}
	}`)
	var stoppedRefErr tunnelservice.ErrTunnelReferenced
	if err := s.checkMasqueReferences(ctx, tun); !errors.As(err, &stoppedRefErr) || !slices.Contains(stoppedRefErr.RouterOther, "cascade:StoppedSysWG") {
		t.Fatalf("expected ErrTunnelReferenced with cascade:StoppedSysWG from /show/rc/interface/, got %v", err)
	}

	// 4. RCI outage on /show/rc/interface/ fails closed.
	fg.SetError("/show/rc/interface/", errors.New("rc unavailable"))
	if err := s.checkMasqueReferences(ctx, tun); err == nil {
		t.Fatal("expected fail-closed error when RCI /show/rc/interface/ fails")
	}
	fg.SetError("/show/rc/interface/", nil)

	// 5. RCI outage on /show/interface/ while caches are warm must fail closed (never stale-on-error allow).
	fg.SetError("/show/interface/", errors.New("rci unavailable"))
	if err := s.checkMasqueReferences(ctx, tun); err == nil {
		t.Fatal("expected fail-closed error when RCI /show/interface/ fails")
	}
}
