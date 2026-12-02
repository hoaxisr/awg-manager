package router

import (
	"context"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// Ручной стоп и снятый перехват: Enable ждал бы выключенный процесс всё окно
// загрузки. Живой обход KeenDNS (пресет по умолчанию) — не повод поднимать.
func TestReconcile_ManualStopWithoutInterceptionDoesNotEnable(t *testing.T) {
	store := storage.NewSettingsStore(t.TempDir())
	if err := store.Update(func(s *storage.Settings) error {
		s.SingboxManuallyStopped = true
		s.SingboxRouter = storage.SingboxRouterSettings{Enabled: true, RoutingMode: "tproxy", DeviceMode: "all", WANAutoDetect: true}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	svc := newTestService(t, Deps{Settings: store, Singbox: newTestSingbox(t), IPTables: NewNoopIPTables()})
	svc.setKeenDNSBypass([]string{"203.0.113.7"})

	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
	defer cancel()
	if err := svc.Reconcile(ctx); err != nil {
		t.Fatalf("Reconcile: %v", err)
	}
}

// Ветки «перехват есть»: ранний выход их пропускать не должен.
func TestInterceptionPresent(t *testing.T) {
	ctx := context.Background()
	svc := newTestService(t, Deps{IPTables: NewNoopIPTables()})
	if svc.interceptionPresent(ctx, &storage.Settings{}) {
		t.Fatal("пустая система: перехвата нет")
	}
	held := &storage.Settings{OpkgTun: &storage.OpkgTunState{Mode: storage.OpkgTunModeFakeIP, Provisioned: true}}
	if !svc.interceptionPresent(ctx, held) {
		t.Fatal("удержанный OpkgTun режима не замечен")
	}
	spec := RestoreInputSpec{PolicyMark: "0xffffaaa", WANIPs: []string{"203.0.113.2/32"}}
	if err := svc.deps.IPTables.Install(ctx, spec); err != nil {
		t.Fatalf("Install: %v", err)
	}
	if !svc.interceptionPresent(ctx, &storage.Settings{}) {
		t.Fatal("стоящие цепочки не замечены")
	}
}

// Стоп и запуск во всех режимах: тик после стопа снимает режим, тик после
// запуска поднимает его обратно — без смены настроек.
func TestManualStop_ParkAndStartRoundTrip_AllModes(t *testing.T) {
	ctx := context.Background()
	for _, mode := range []string{stateTProxy, stateFakeIPTun, statePolicyTun} {
		t.Run(mode, func(t *testing.T) {
			var svc *ServiceImpl
			var store *storage.SettingsStore
			if mode == statePolicyTun {
				h := newPolicyTunEnableHarness(t, "")
				if err := h.svc.enable(ctx); err != nil {
					t.Fatalf("enable: %v", err)
				}
				svc, store = h.svc, h.store
			} else {
				h := newTransitionHarness(t)
				h.seedState(t, stateOff, false)
				if err := h.svc.SwitchRoutingMode(ctx, mode); err != nil {
					t.Fatalf("SwitchRoutingMode: %v", err)
				}
				svc, store = h.svc, h.store
			}
			engine := svc.deps.Singbox.(*fakeSingbox)
			setManual := func(v, running bool) {
				if err := store.Update(func(s *storage.Settings) error {
					s.SingboxManuallyStopped = v
					return nil
				}); err != nil {
					t.Fatal(err)
				}
				engine.isRunningFn = func() (bool, int) { return running, 1234 }
			}

			before, _ := store.Load()
			held := -1
			if before.OpkgTun != nil {
				held = before.OpkgTun.Index
			}

			setManual(true, false)
			// Второй тик: реап не должен снести удержанный интерфейс.
			for range 2 {
				if err := svc.Reconcile(ctx); err != nil {
					t.Fatalf("Reconcile after stop: %v", err)
				}
			}
			st, _ := store.Get()
			if mode != stateTProxy && (st.OpkgTun == nil || st.OpkgTun.Mode != mode || st.OpkgTun.Index != held) {
				t.Fatalf("интерфейс не удержан (был индекс %d): %+v", held, st.OpkgTun)
			}
			if (st.OpkgTun != nil && st.OpkgTun.Provisioned) || svc.routerSlotEnabled() || svc.slotEnabled(orchestrator.SlotFakeIP) {
				t.Fatalf("режим не снят: opkgtun=%+v router=%v fakeip=%v", st.OpkgTun, svc.routerSlotEnabled(), svc.slotEnabled(orchestrator.SlotFakeIP))
			}
			if !st.SingboxRouter.Enabled || st.SingboxRouter.RoutingMode != mode {
				t.Fatalf("настройки изменены: %+v", st.SingboxRouter)
			}

			setManual(false, true)
			if err := svc.Reconcile(ctx); err != nil {
				t.Fatalf("Reconcile after start: %v", err)
			}
			status, err := svc.GetStatus(ctx)
			slot := orchestrator.SlotRouter
			if mode == stateFakeIPTun {
				slot = orchestrator.SlotFakeIP
			}
			if err != nil || !status.Enabled || !svc.slotEnabled(slot) {
				t.Fatalf("режим не восстановлен: %+v err=%v", status, err)
			}
			st, _ = store.Get()
			if mode != stateTProxy && (st.OpkgTun == nil || !st.OpkgTun.Provisioned || st.OpkgTun.Index != held) {
				t.Fatalf("tun не поднят: %+v", st.OpkgTun)
			}
		})
	}
}

// Ручной стоп снимает перехват: трафик политики не должен уходить в
// остановленный движок. Настройка роутера остаётся включённой.
func TestManualStop_RemovesInterception(t *testing.T) {
	calls := map[string]func(*ServiceImpl, context.Context) error{
		"после стопа": (*ServiceImpl).ParkIfManuallyStopped,
		"тик":         (*ServiceImpl).Reconcile,
	}
	for name, call := range calls {
		t.Run(name, func(t *testing.T) {
			svc, store := stoppedWithInterception(t, true, false)
			ctx := context.Background()
			if err := call(svc, ctx); err != nil {
				t.Fatalf("%v", err)
			}
			st, _ := store.Get()
			if svc.interceptionPresent(ctx, st) {
				t.Fatal("перехват остался")
			}
			if !st.SingboxRouter.Enabled || !st.SingboxManuallyStopped {
				t.Fatalf("настройки изменены: %+v manual=%v", st.SingboxRouter, st.SingboxManuallyStopped)
			}
		})
	}
}

// Падение движка (без ручного стопа) и ещё работающий процесс перехват не снимают.
func TestParkIfManuallyStopped_KeepsInterception(t *testing.T) {
	for name, tc := range map[string]struct{ manual, running bool }{
		"движок упал":          {false, false},
		"процесс ещё работает": {true, true},
	} {
		t.Run(name, func(t *testing.T) {
			svc, store := stoppedWithInterception(t, tc.manual, tc.running)
			ctx := context.Background()
			if err := svc.ParkIfManuallyStopped(ctx); err != nil {
				t.Fatal(err)
			}
			st, _ := store.Get()
			if !svc.interceptionPresent(ctx, st) {
				t.Fatal("перехват снят")
			}
		})
	}
}

func stoppedWithInterception(t *testing.T, manual, running bool) (*ServiceImpl, *storage.SettingsStore) {
	t.Helper()
	store := storage.NewSettingsStore(t.TempDir())
	if err := store.Update(func(s *storage.Settings) error {
		s.SingboxManuallyStopped = manual
		s.SingboxRouter = storage.SingboxRouterSettings{Enabled: true, RoutingMode: "tproxy", DeviceMode: "all", WANAutoDetect: true}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	engine := newTestSingbox(t)
	engine.isRunningFn = func() (bool, int) { return running, 0 }
	svc := newTestService(t, Deps{Settings: store, Singbox: engine, IPTables: NewNoopIPTables()})
	if err := svc.deps.IPTables.Install(context.Background(), RestoreInputSpec{PolicyMark: "0xffffaaa", WANIPs: []string{"203.0.113.2/32"}}); err != nil {
		t.Fatalf("Install: %v", err)
	}
	return svc, store
}

// Тики при ручном стопе не включают обратно пресет KeenDNS, снятый вместе с
// перехватом: каждая такая пара — две записи слота на флеш и два reload.
func TestManualStop_TickDoesNotReenableKeenDNSPreset(t *testing.T) {
	svc, store := stoppedWithInterception(t, true, false)
	if err := store.Update(func(s *storage.Settings) error {
		s.SingboxRouter.BypassPresets = []string{PresetKeenDNS}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	sync := &recordingKeenDNSSync{}
	svc.SetKeenDNSPreset(nil, sync)
	for range 2 {
		if err := svc.Reconcile(context.Background()); err != nil {
			t.Fatal(err)
		}
	}
	for _, c := range sync.calls {
		if c.on {
			t.Fatalf("пресет включён при остановленном движке: %+v", sync.calls)
		}
	}
}
