package singbox

import (
	"context"
	"errors"
	"testing"
	"time"
)

type parkSpyProxies struct {
	fakeProxies
	parked  chan string
	resumed int
}

func (f *parkSpyProxies) ResumeProxy(context.Context, string, string) (MarkedOutcome, error) {
	f.resumed++
	return MarkedAdopted, nil
}

func (f *parkSpyProxies) OwnedProxies(context.Context, map[string]string, map[string]string) ([]ProxyMark, error) {
	return []ProxyMark{{Name: "Proxy1", Desc: "sub"}}, nil
}

func (f *parkSpyProxies) ParkProxy(ctx context.Context, name, _, _ string) (MarkedOutcome, error) {
	if err := ctx.Err(); err != nil {
		return 0, err
	}
	f.parked <- name
	return MarkedAdopted, nil
}

// startWithStuckSubscriptions запускает sing-box, пока подписки «обновляются»:
// досоздание их ProxyN висит до закрытия release.
// release отпускает досоздание и возвращает ошибку его контекста.
func startWithStuckSubscriptions(t *testing.T) (op *Operator, spy *parkSpyProxies, release func() error) {
	t.Helper()
	op = newTestOperator(t, nil)
	sleepingBinary(t, op)
	spy = &parkSpyProxies{parked: make(chan string, 4)}
	op.proxyMgr = spy
	gate, seen := make(chan struct{}), make(chan error, 1)
	release = func() error { close(gate); return <-seen }
	entered := make(chan struct{})
	hooked := false
	op.SetAfterStart(func(context.Context) error { hooked = true; return nil })
	op.SetSubscriptionProxySync(func(ctx context.Context) error {
		close(entered)
		<-gate
		seen <- ctx.Err()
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
		close(gate)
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
	if err := release(); err != nil {
		t.Fatalf("досоздание отменено вместе с запросом: %v", err)
	}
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
	release()
	op.proxyRestore.Wait()
	if len(spy.parked) != 1 {
		t.Fatalf("повторных парковок: %d, нужна одна", len(spy.parked))
	}
	if !op.AreProxiesParked() {
		t.Fatal("флаг парковки снят")
	}
}

// Удаление движка отменяет идущее досоздание, а парковка после отмены всё
// равно выполняется.
func TestOperator_Uninstall_CancelsProxyRestore(t *testing.T) {
	op, spy, release := startWithStuckSubscriptions(t)
	var cancelled error
	restored := make(chan struct{})
	go func() { op.proxyRestore.Wait(); close(restored) }()
	if err := op.ParkOwnedNDMSProxies(context.Background()); err != nil {
		t.Fatalf("park: %v", err)
	}
	<-spy.parked
	if err := op.Uninstall(context.Background()); err != nil {
		t.Fatalf("Uninstall: %v", err)
	}
	cancelled = release()
	<-restored
	if !errors.Is(cancelled, context.Canceled) {
		t.Fatalf("досоздание не отменено: %v", cancelled)
	}
	if len(spy.parked) != 1 {
		t.Fatalf("повторных парковок: %d, нужна одна", len(spy.parked))
	}
}

// AWGM Route включили между проверкой запрета и подъёмом ProxyN: запуск
// отказывает и ничего не поднимает.
func TestOperator_Start_EngineEnabledMidStart(t *testing.T) {
	var op *Operator
	spy := &parkSpyProxies{parked: make(chan string, 4)}
	op = newTestOperator(t, func(stopped bool) error {
		if stopped {
			return nil
		}
		if err := op.SetStoppedByEngine(true); err != nil {
			return err
		}
		return op.ParkOwnedNDMSProxies(context.Background())
	})
	sleepingBinary(t, op)
	op.proxyMgr = spy
	hooked := false
	op.SetAfterStart(func(context.Context) error { hooked = true; return nil })

	err := op.Control(context.Background(), "start")
	op.proxyRestore.Wait()
	if !errors.Is(err, ErrStoppedByEngine) {
		t.Fatalf("Control(start) = %v", err)
	}
	if spy.resumed != 0 || !op.AreProxiesParked() || hooked {
		t.Fatalf("resumed=%d parked=%v hook=%v", spy.resumed, op.AreProxiesParked(), hooked)
	}
	if running, _ := op.IsRunning(); running {
		t.Fatal("процесс запущен при включённом AWGM Route")
	}
}

// Запрет не возвращается, пока идущий запуск не породил процесс: иначе
// остановка его не увидит и sing-box останется рядом с AWGM Route.
func TestOperator_SetStoppedByEngine_WaitsForSpawnInFlight(t *testing.T) {
	op := newTestOperator(t, nil)
	sleepingBinary(t, op)
	entered, release := make(chan struct{}), make(chan struct{})
	op.validator = &Validator{exec: func(context.Context, string, ...string) ([]byte, error) {
		close(entered)
		<-release
		return nil, nil
	}}
	started := make(chan error, 1)
	go func() { started <- op.Start() }()
	<-entered
	blocked := make(chan error, 1)
	go func() { blocked <- op.SetStoppedByEngine(true) }()
	select {
	case <-blocked:
		close(release)
		<-started
		t.Fatal("запрет вернулся, пока запуск ещё идёт")
	case <-time.After(300 * time.Millisecond):
	}
	close(release)
	if err := <-blocked; err != nil {
		t.Fatalf("SetStoppedByEngine: %v", err)
	}
	if running, _ := op.IsRunning(); !running {
		t.Fatal("после запрета процесс ещё не виден")
	}
	if err := <-started; err != nil {
		t.Fatalf("Start: %v", err)
	}
}
