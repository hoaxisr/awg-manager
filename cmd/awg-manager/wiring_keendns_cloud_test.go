package main

import (
	"context"
	"errors"
	"net"
	"net/http"
	"net/netip"
	"os"
	"reflect"
	"slices"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/keendnscloud"
	ndmsquery "github.com/hoaxisr/awg-manager/internal/ndms/query"
	ndmstransport "github.com/hoaxisr/awg-manager/internal/ndms/transport"
	"github.com/hoaxisr/awg-manager/internal/routing"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

type stubKeenDNSCatalog struct {
	entries     []routing.TunnelEntry
	kernelNames map[string]string
}

func (s *stubKeenDNSCatalog) ListAll(context.Context) []routing.TunnelEntry { return s.entries }
func (s *stubKeenDNSCatalog) ResolveInterface(context.Context, string) (string, error) {
	return "", nil
}
func (s *stubKeenDNSCatalog) Exists(context.Context, string) bool { return false }
func (s *stubKeenDNSCatalog) GetKernelIface(context.Context, string) (string, bool) {
	return "", false
}
func (s *stubKeenDNSCatalog) SnapshotAll(context.Context) *routing.RoutingSnapshot { return nil }
func (s *stubKeenDNSCatalog) GetKernelIfaceName(_ context.Context, tunnelID string) (string, error) {
	if name, ok := s.kernelNames[tunnelID]; ok {
		return name, nil
	}
	return "", errors.New("unresolvable")
}

func TestBuildKeenDNSCloudCandidatesResolvesSystemKernelIfaces(t *testing.T) {
	cat := &stubKeenDNSCatalog{
		entries: []routing.TunnelEntry{
			{ID: "awg10", Name: "WARP HEL", Iface: "opkgtun10", Type: "managed", Status: "running"},
			{ID: "system:OpkgTun11", Name: "WARP MASQUE DME", Iface: "OpkgTun11", Type: "system", Status: "up"},
			{ID: "system:Proxy0", Name: "123", Iface: "Proxy0", Type: "system", Status: "up"},
			{ID: "system:Wireguard0", Name: "WG Home", Iface: "Wireguard0", Type: "system", Status: "up"},
			{ID: "system:Wireguard1", Name: "WG Server", Iface: "Wireguard1", Type: "system", Server: true},
			{ID: "system:OpenVPN0", Name: "Unresolved VPN", Iface: "OpenVPN0", Type: "system", Status: "up"},
			{ID: "system:OpkgTun12", Name: "Bad name", Iface: "OpkgTun12", Type: "system", Status: "up"},
			{ID: "wan:eth3", Name: "WAN", Iface: "eth3", Type: "wan", Status: "up"},
		},
		kernelNames: map[string]string{
			"system:OpkgTun11":  "opkgtun11",
			"system:Proxy0":     "t2s0",
			"system:Wireguard0": "nwg0",
			"system:OpkgTun12":  "opkgtun12 -j ACCEPT",
		},
	}
	netIfaces := []net.Interface{
		{Name: "t2s0", Flags: net.FlagUp | net.FlagRunning},      // already covered by system:Proxy0
		{Name: "tunvless0", Flags: net.FlagUp | net.FlagRunning}, // AWGM Route extra
		{Name: "t2s1", Flags: net.FlagUp | net.FlagRunning},      // extra sing-box proxy without ProxyN
		{Name: "t2s2", Flags: net.FlagUp},                        // поднят, но непригоден: без адреса
		{Name: "eth3", Flags: net.FlagUp | net.FlagRunning},      // non-tunnel ignored
	}
	usableSet := map[string]bool{
		"opkgtun10": true,
		"opkgtun11": true,
		"t2s0":      true,
		"nwg0":      false, // stopped system WG: still shown as down
		"tunvless0": true,
		"t2s1":      true,
	}

	got := buildKeenDNSCloudCandidates(context.Background(), cat, netIfaces, func(name string) bool {
		return usableSet[name]
	})
	want := []api.KeenDNSCloudCandidate{
		{Iface: "opkgtun10", Label: "WARP HEL", Up: true},
		{Iface: "opkgtun11", Label: "WARP MASQUE DME", Up: true},
		{Iface: "t2s0", Label: "123", Up: true},
		{Iface: "nwg0", Label: "WG Home", Up: false},
		{Iface: "t2s1", Label: "sing-box · t2s1", Up: true},
		{Iface: "t2s2", Label: "sing-box · t2s2", Up: false},
		{Iface: "tunvless0", Label: "AWGM Route · tunvless0", Up: true},
	}
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("candidates mismatch:\ngot:  %+v\nwant: %+v", got, want)
	}
}

func TestKeenDNSCloudCandidatesNilCatalogDoesNotPanic(t *testing.T) {
	a := &app{}
	_ = a.keendnsCloudCandidates(context.Background())
}

func TestLoadNormalizedKeenDNSCloudConfigCopyOnWriteAndAtomic(t *testing.T) {
	store := storage.NewSettingsStore(t.TempDir())
	if err := store.Update(func(s *storage.Settings) error {
		s.KeenDNSCloud = &storage.KeenDNSCloudSettings{Enabled: true, Interface: "OpkgTun11"}
		return nil
	}); err != nil {
		t.Fatalf("seed settings: %v", err)
	}

	// Snapshot prior pointer before normalization to ensure copy-on-write never mutates it in place.
	before, err := store.Get()
	if err != nil {
		t.Fatalf("store.Get before: %v", err)
	}
	beforePtr := before.KeenDNSCloud

	var warnings []string
	cfg, ok := loadNormalizedKeenDNSCloudConfig(store, func(msg string) {
		warnings = append(warnings, msg)
	})
	if !ok {
		t.Fatal("expected hasCfg=true")
	}
	if len(warnings) != 0 {
		t.Fatalf("unexpected warnings: %v", warnings)
	}
	wantCfg := keendnscloud.Config{Enabled: true, Interface: "opkgtun11"}
	if cfg != wantCfg {
		t.Fatalf("cfg = %+v, want %+v", cfg, wantCfg)
	}
	if beforePtr.Interface != "OpkgTun11" {
		t.Fatalf("shared KeenDNSCloudSettings pointer was mutated in place: %q", beforePtr.Interface)
	}

	after, err := store.Get()
	if err != nil {
		t.Fatalf("store.Get after: %v", err)
	}
	if after.KeenDNSCloud == nil || after.KeenDNSCloud.Interface != "opkgtun11" {
		t.Fatalf("persisted KeenDNSCloud = %+v, want opkgtun11", after.KeenDNSCloud)
	}
	if after.KeenDNSCloud == beforePtr {
		t.Fatal("expected new KeenDNSCloudSettings pointer after copy-on-write")
	}

	// Second call with already-normalized config must be a clean no-op preserving latest state.
	cfg2, ok2 := loadNormalizedKeenDNSCloudConfig(store, func(msg string) {
		warnings = append(warnings, msg)
	})
	if !ok2 || cfg2 != wantCfg || len(warnings) != 0 {
		t.Fatalf("second load = (%+v, %v, warnings=%v), want (%+v, true, [])", cfg2, ok2, warnings, wantCfg)
	}
}

// Запись не удалась (носитель только для чтения) — облако всё равно
// применяется с именем ядра.
func TestLoadNormalizedKeenDNSCloudConfigWriteFailure(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewSettingsStore(dir)
	if err := store.Update(func(s *storage.Settings) error {
		s.KeenDNSCloud = &storage.KeenDNSCloudSettings{Enabled: true, Interface: "OpkgTun11"}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	if err := os.Chmod(dir, 0o500); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.Chmod(dir, 0o700) })
	var warnings int
	cfg, ok := loadNormalizedKeenDNSCloudConfig(store, func(string) { warnings++ })
	if warnings == 0 {
		t.Skip("запись прошла: тест запущен от root")
	}
	if want := (keendnscloud.Config{Enabled: true, Interface: "opkgtun11"}); !ok || cfg != want {
		t.Fatalf("cfg = %+v, %v; ждали %+v", cfg, ok, want)
	}
}

// 404 в окне старта ndm не закрывает реле и адреса облака: следующий сбор
// читает их заново, хотя для остальных потребителей пауза идёт. Источники — из
// той же сборки, что уходит модулю.
func TestKeenDNSCloudSources_FreshAfter404(t *testing.T) {
	g := ndmsquery.NewFakeGetter()
	for _, p := range []string{"/show/ndns", "/show/cloud"} {
		g.SetError(p, &ndmstransport.HTTPError{Method: "GET", Path: p, Status: http.StatusNotFound})
	}
	a := &app{ndmsQueries: ndmsquery.NewQueries(ndmsquery.Deps{Getter: g, Logger: ndmsquery.NopLogger(), IsOS5: func() bool { return true }})}
	deps := a.keendnsCloudDeps("")
	ctx := context.Background()
	_, _ = a.ndmsQueries.KeenDNS.Get(ctx) // другой потребитель поставил паузу
	if _, _, err := deps.Relays(ctx); err == nil {
		t.Error("404 реле принят за ответ")
	}
	if _, err := deps.CloudTargets(ctx); err == nil {
		t.Error("404 облака принят за ответ")
	}

	g.SetError("/show/ndns", nil)
	g.SetError("/show/cloud", nil)
	g.SetRaw("/show/ndns", []byte(`{"booked":"example","domain":"example.io","ttp":{"tunnel":[{"target":"relay.example.io","target-remote":"203.0.113.4:443"}]}}`))
	g.SetRaw("/show/cloud", []byte(`{"agent":{"service":{"state":"ACTIVE","target_list":"203.0.113.1","target_host":"203.0.113.1"}}}`))
	relays, names, err := deps.Relays(ctx)
	if err != nil || !slices.Contains(relays, netip.MustParseAddr("203.0.113.4")) || !slices.Equal(names, []string{"relay.example.io"}) {
		t.Errorf("реле %v %v, ошибка %v", relays, names, err)
	}
	cloud, err := deps.CloudTargets(ctx)
	if err != nil || !slices.Contains(cloud, netip.MustParseAddr("203.0.113.1")) {
		t.Errorf("облако %v, ошибка %v", cloud, err)
	}
}
