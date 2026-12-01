package singbox

import (
	"context"
	"testing"
	"time"
)

type parkSpyProxies struct {
	fakeProxies
	parked chan string
}

func (f *parkSpyProxies) OwnedProxies(context.Context, map[string]string, map[string]string) ([]ProxyMark, error) {
	return []ProxyMark{{Name: "Proxy1", Desc: "sub"}}, nil
}

func (f *parkSpyProxies) ParkProxy(_ context.Context, name, _, _ string) (MarkedOutcome, error) {
	f.parked <- name
	return MarkedAdopted, nil
}

// startWithStuckSubscriptions запускает sing-box, пока подписки «обновляются»:
// досоздание их ProxyN висит до закрытия release.
func startWithStuckSubscriptions(t *testing.T) (op *Operator, spy *parkSpyProxies, release chan struct{}) {
	t.Helper()
	op = newTestOperator(t, nil)
	sleepingBinary(t, op)
	spy = &parkSpyProxies{parked: make(chan string, 4)}
	op.proxyMgr = spy
	release = make(chan struct{})
	entered := make(chan struct{})
	hooked := false
	op.SetAfterStart(func(context.Context) error { hooked = true; return nil })
	op.SetSubscriptionProxySync(func(ctx context.Context) error {
		close(entered)
		<-release
		return ctx.Err()
	})
	// Запрос отменяется сразу после ответа — досоздание от него не зависит.
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan error, 1)
	go func() { done <- op.Control(ctx, "start") }()
	select {
	case err := <-done:
		if err != nil {
			t.Fatalf("Control(start): %v", err)
		}
	case <-time.After(10 * time.Second):
		close(release)
		t.Fatal("запуск ждёт досоздания ProxyN подписок")
	}
	cancel()
	if !hooked {
		t.Fatal("хук после старта не вызван до ответа")
	}
	<-entered
	return op, spy, release
}

func TestOperator_Start_DoesNotWaitForSubscriptionProxies(t *testing.T) {
	op, spy, release := startWithStuckSubscriptions(t)
	close(release)
	op.proxyRestore.Wait()
	if len(spy.parked) != 0 {
		t.Fatalf("ProxyN погашен без AWGM Route: %s", <-spy.parked)
	}
}

// AWGM Route включили, пока досоздание ещё шло: созданное после парковки
// гасится снова.
func TestOperator_Start_ReparksProxiesCreatedAfterPark(t *testing.T) {
	op, spy, release := startWithStuckSubscriptions(t)
	if err := op.ParkOwnedNDMSProxies(context.Background()); err != nil {
		t.Fatalf("park: %v", err)
	}
	<-spy.parked // сама парковка
	close(release)
	op.proxyRestore.Wait()
	if len(spy.parked) != 1 {
		t.Fatalf("повторных парковок: %d, нужна одна", len(spy.parked))
	}
	if !op.AreProxiesParked() {
		t.Fatal("флаг парковки снят")
	}
}
