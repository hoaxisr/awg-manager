package router

import (
	"context"
	"testing"
	"time"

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

type countingIndices struct{ calls int }

func (c *countingIndices) LiveOpkgTunIndices(context.Context) (map[int]bool, error) {
	c.calls++
	return map[int]bool{0: true}, nil
}

// Ручной стоп при удержанном перехвате (режим провижинен): reconcile обязан
// пройти дальше раннего выхода и разобрать режим.
func TestReconcile_ManualStopWithInterceptionContinues(t *testing.T) {
	store := storage.NewSettingsStore(t.TempDir())
	if err := store.Update(func(s *storage.Settings) error {
		s.SingboxManuallyStopped = true
		s.SingboxRouter = storage.SingboxRouterSettings{Enabled: true, RoutingMode: "fakeip-tun", DeviceMode: "all", WANAutoDetect: true}
		s.OpkgTun = &storage.OpkgTunState{Mode: storage.OpkgTunModeFakeIP, Provisioned: true}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	live := &countingIndices{}
	svc := newTestService(t, Deps{Settings: store, Singbox: newTestSingbox(t), IPTables: NewNoopIPTables(), OpkgTunIndices: live})

	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
	defer cancel()
	_ = svc.Reconcile(ctx) // исход разбора режима здесь не важен — важно, что он был
	if live.calls == 0 {
		t.Fatal("reconcile вышел раньше разбора режима при удержанном перехвате")
	}
}
