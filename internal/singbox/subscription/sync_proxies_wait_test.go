package subscription

import (
	"context"
	"errors"
	"sync/atomic"
	"testing"
	"time"
)

// syncWhileSubLocked запускает SyncProxies, пока подписка «обновляется», и
// выполняет change до освобождения лока.
func syncWhileSubLocked(t *testing.T, ctx context.Context, svc *Service, id string, change func()) error {
	t.Helper()
	mu := svc.lockSub(id)
	mu.Lock()
	done := make(chan error, 1)
	go func() { done <- svc.SyncProxies(ctx) }()
	select {
	case err := <-done:
		mu.Unlock()
		t.Fatalf("SyncProxies не дождался лока: %v", err)
	case <-time.After(100 * time.Millisecond):
	}
	change()
	mu.Unlock()
	return <-done
}

func TestSyncProxies_RechecksAfterWaitingForSubscription(t *testing.T) {
	for _, tc := range []struct {
		name   string
		change func(svc *Service, id string, enabled *atomic.Bool, cancel context.CancelFunc)
		want   error
	}{
		{"режим NDMS Proxy выключили", func(_ *Service, _ string, enabled *atomic.Bool, _ context.CancelFunc) { enabled.Store(false) }, nil},
		{"досоздание отменили", func(_ *Service, _ string, _ *atomic.Bool, cancel context.CancelFunc) { cancel() }, context.Canceled},
		{"подписку удалили", func(svc *Service, id string, _ *atomic.Bool, _ context.CancelFunc) {
			if err := svc.store.Delete(id); err != nil {
				t.Fatalf("Delete: %v", err)
			}
		}, nil},
	} {
		t.Run(tc.name, func(t *testing.T) {
			svc, mut := newTestService(t)
			sub := createInlineSubWithTwoMembers(t, svc)
			var enabled atomic.Bool
			enabled.Store(true)
			svc.ndmsProxyEnabled = enabled.Load
			mut.ensuredProxies = nil
			ctx, cancel := context.WithCancel(context.Background())
			defer cancel()
			err := syncWhileSubLocked(t, ctx, svc, sub.ID, func() { tc.change(svc, sub.ID, &enabled, cancel) })
			if !errors.Is(err, tc.want) {
				t.Fatalf("SyncProxies = %v, want %v", err, tc.want)
			}
			if len(mut.ensuredProxies) != 0 {
				t.Fatalf("ProxyN созданы после ожидания: %+v", mut.ensuredProxies)
			}
		})
	}
}
