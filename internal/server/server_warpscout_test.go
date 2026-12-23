package server

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"slices"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/backup"
	ndmsevents "github.com/hoaxisr/awg-manager/internal/ndms/events"
	ndmsquery "github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/testutil"
	"github.com/hoaxisr/awg-manager/internal/tunnel/wan"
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

type protonEventsSpy struct{ got chan string }

func (p protonEventsSpy) ProtonWANChanged()             { p.got <- "wan" }
func (p protonEventsSpy) ProtonRouteUp(f func() string) { p.got <- "up " + f() }
func (p protonEventsSpy) ProtonTunnelFreed(id string)   { p.got <- "freed " + id }

type wanModelSvc struct {
	api.TunnelService
	m *wan.Model
}

func (s wanModelSvc) WANModel() *wan.Model { return s.m }

type ifaceListGetter struct{ ndmsquery.Getter }

func (ifaceListGetter) Get(_ context.Context, _ string, out any) error {
	return json.Unmarshal([]byte(`{"Wireguard1":{"id":"Wireguard1","type":"Wireguard"}}`), out)
}

// Проводка причин до ключа ProtonVPN: хук NDMS (переход WAN, подъём
// интерфейса) и освобождение туннеля оркестратором.
func TestRegisterRoutes_ProtonEventsWired(t *testing.T) {
	s, _ := newGuardServer(t)
	model := wan.NewModel()
	model.Populate([]wan.Interface{{Name: "eth3", ID: "ISP"}})
	s.tunnelService = wanModelSvc{m: model}
	s.ndmsQueries.Interfaces = ndmsquery.NewInterfaceStore(ifaceListGetter{}, nil)
	s.orch = orchestrator.New(s.tunnels, nil, nil, nil, model, nil)
	s.hookSink = api.NewHookSink(nil, nil)
	s.registerRoutes(http.NewServeMux())
	t.Cleanup(s.warpScout.Stop)
	if s.protonEvents != protonEvents(s.warpScout) {
		t.Fatal("события идут не в собранный сканер")
	}
	spy := protonEventsSpy{got: make(chan string, 8)}
	s.protonEvents = spy
	want := func(event string) {
		t.Helper()
		select {
		case got := <-spy.got:
			if got != event {
				t.Fatalf("дошло %q вместо %q", got, event)
			}
		case <-time.After(20 * time.Second):
			t.Fatalf("%q не дошло", event)
		}
	}
	s.hookSink.Handle(ndmsevents.Event{Type: ndmsevents.EventIfLayerChanged, ID: "ISP", SystemName: "eth3", Layer: "ipv4", Level: "pending"})
	model.SetUp("eth3", true)
	s.hookSink.Handle(ndmsevents.Event{Type: ndmsevents.EventIfLayerChanged, ID: "ISP", SystemName: "eth3", Layer: "ipv4", Level: "pending"})
	want("wan")
	s.hookSink.Handle(ndmsevents.Event{Type: ndmsevents.EventIfLayerChanged, ID: "Wireguard1", SystemName: "nwg1", Layer: "ipv4", Level: "running"})
	want("up nwg1")
	err := s.orch.WithTunnelLock(context.Background(), "awg12", "держатель", func() error {
		ctx, cancel := context.WithCancel(context.Background())
		cancel()
		_ = s.orch.WithTunnelLock(ctx, "awg12", "перевод", func() error { return nil })
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
	want("freed awg12")
}

// Удаление туннеля доходит до автопилота общими путями: запись туннеля (все
// способы удаления и создание с тем же id) и хук NDMS о снятом интерфейсе.
func TestRegisterRoutes_TunnelRemovalDropsAutopilot(t *testing.T) {
	s, _ := newGuardServer(t)
	s.tunnels = storage.NewAWGTunnelStoreWithLockDir(t.TempDir(), t.TempDir())
	s.hookSink = api.NewHookSink(nil, nil)
	s.registerRoutes(http.NewServeMux())
	t.Cleanup(s.warpScout.Stop)
	profiles := func() []string {
		ids := []string{}
		for _, p := range s.warpScout.State().Config.Profiles {
			ids = append(ids, p.TargetID)
		}
		return ids
	}
	if err := s.tunnels.Create(&storage.AWGTunnel{ID: "awg20", Name: "VPN", Backend: "nativewg"}); err != nil {
		t.Fatal(err)
	}
	cfg := warpscout.Config{AWG: warpscout.AWGParams{SignatureProfile: "none"}}
	for mode, id := range map[warpscout.TargetMode]string{warpscout.TargetNative: "awg20", warpscout.TargetKernel: "awg12", warpscout.TargetSystem: "Wireguard3"} {
		cfg.Profiles = append(cfg.Profiles, warpscout.Profile{TargetMode: mode, TargetID: id})
	}
	if _, err := s.warpScout.SaveConfig(context.Background(), cfg); err != nil {
		t.Fatal(err)
	}

	s.hookSink.Handle(ndmsevents.Event{Type: ndmsevents.EventIfDestroyed, ID: "Wireguard3"})
	testutil.WaitFor(t, func() bool { return !slices.Contains(profiles(), "Wireguard3") }, "профиль снятого интерфейса остался")
	// Профиль пережил удаление, о котором не узнали: новому не достаётся.
	if err := s.tunnels.Create(&storage.AWGTunnel{ID: "awg12", Name: "новый"}); err != nil {
		t.Fatal(err)
	}
	if got := profiles(); !slices.Equal(got, []string{"awg20"}) {
		t.Fatalf("после создания awg12: %v", got)
	}
	// Настройки сканера писать нельзя — туннель всё равно удаляется.
	if err := backup.WritePostRestoreMarker(s.settings.DataDir()); err != nil {
		t.Fatal(err)
	}
	if err := s.tunnels.Delete("awg20"); err != nil {
		t.Fatalf("удаление туннеля: %v", err)
	}
	if got := profiles(); len(got) != 0 {
		t.Fatalf("после удаления awg20: %v", got)
	}
}
