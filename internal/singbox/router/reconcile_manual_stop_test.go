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
