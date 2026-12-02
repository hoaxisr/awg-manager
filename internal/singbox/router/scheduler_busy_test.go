package router

import (
	"context"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// Проход, пропущенный под чужим переходом, повторяется сразу, а не через тик:
// иначе после запуска sing-box перехват молча ждал бы полминуты.
func TestScheduler_BusyPassIsRetried(t *testing.T) {
	store := storage.NewSettingsStore(t.TempDir())
	if err := store.Update(func(s *storage.Settings) error {
		s.SingboxRouter = storage.SingboxRouterSettings{Enabled: true, RoutingMode: "tproxy"}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	svc := newTestService(t, Deps{Settings: store})
	sch := NewScheduler(svc, store)
	svc.transitionMu.Lock()
	defer svc.transitionMu.Unlock()

	sch.tickPolicySync(context.Background())
	select {
	case <-sch.urgent:
	case <-time.After(10 * time.Second):
		t.Fatal("пропущенный проход не повторён")
	}
}
