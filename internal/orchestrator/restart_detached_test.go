package orchestrator

import (
	"context"
	"errors"
	"fmt"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
)

// stopHookNWG пишет порядок вызовов; onStop — что случилось сразу после остановки.
type stopHookNWG struct {
	fakeNWGOp
	calls   []string
	onStop  func()
	limited bool // запуск идёт со сроком
	hang    bool // роутер молчит: запуск ждёт отмены
}

func (f *stopHookNWG) Stop(context.Context, *storage.AWGTunnel) error {
	f.calls = append(f.calls, "stop")
	if f.onStop != nil {
		f.onStop()
	}
	return nil
}

func (f *stopHookNWG) Start(ctx context.Context, _ *storage.AWGTunnel) error {
	f.calls = append(f.calls, "start")
	_, f.limited = ctx.Deadline()
	if f.hang {
		<-ctx.Done()
	}
	return ctx.Err()
}

func runningNWG(t *testing.T) (*Orchestrator, *stopHookNWG) {
	t.Helper()
	o, _ := reconcileFixture(t, tunnel.StateInfo{})
	o.appLog = logging.NewScopedLogger(&capturingLog{}, logging.GroupTunnel, logging.SubOrchestrator)
	op := &stopHookNWG{}
	o.nwgOp = op
	o.state.tunnels["awg0"] = &tunnelState{ID: "awg0", Backend: "nativewg", Enabled: true, Running: true}
	return o, op
}

// Вызвавший ушёл между остановкой и запуском: перезапуск доходит до конца.
// Остановка сама по себе отвязанной не становится.
func TestRestart_CallerGoneAfterStop(t *testing.T) {
	o, op := runningNWG(t)
	ctx, cancel := context.WithCancel(context.Background())
	op.onStop = cancel
	if err := o.HandleEvent(ctx, Event{Type: EventRestart, Tunnel: "awg0"}); err != nil {
		t.Fatal(err)
	}
	if fmt.Sprint(op.calls) != "[stop start]" || !op.limited {
		t.Fatalf("вызовы %v, срок у запуска %v", op.calls, op.limited)
	}
	if st, _ := o.store.Get("awg0"); !st.Enabled || st.StartedAt == "" || !o.state.tunnels["awg0"].Running {
		t.Fatalf("туннель не поднят: %+v", st)
	}

	o, op = runningNWG(t)
	ctx, cancel = context.WithCancel(context.Background())
	op.onStop = cancel
	if err := o.HandleEvent(ctx, Event{Type: EventStop, Tunnel: "awg0"}); !errors.Is(err, context.Canceled) {
		t.Fatalf("остановка: err = %v, ждали прежний обрыв", err)
	}
}

// Отмена до замка — туннель не тронут, свободен замок или занят.
func TestRestart_CancelledBeforeLockDoesNothing(t *testing.T) {
	for _, busy := range []bool{false, true} {
		o, op := runningNWG(t)
		if busy {
			if err := o.lockTunnel(context.Background(), "awg0", "test"); err != nil {
				t.Fatal(err)
			}
		}
		ctx, cancel := context.WithCancel(context.Background())
		cancel()
		// Свободный замок select отдаёт отменённому через раз.
		for range 30 {
			if err := o.HandleEvent(ctx, Event{Type: EventRestart, Tunnel: "awg0"}); err == nil {
				t.Fatalf("busy=%v: отменённый перезапуск прошёл", busy)
			}
		}
		if len(op.calls) != 0 {
			t.Fatalf("busy=%v: туннель тронут: %v", busy, op.calls)
		}
	}
}

// «Перезапустить все»: ушли на первом туннеле — он поднят, второй не тронут.
func TestRestart_QueueStopsBetweenTunnels(t *testing.T) {
	o, op := runningNWG(t)
	if err := o.store.Create(&storage.AWGTunnel{ID: "awg1", Name: "awg1", Backend: "nativewg"}); err != nil {
		t.Fatal(err)
	}
	o.state.tunnels["awg1"] = &tunnelState{ID: "awg1", Backend: "nativewg", Enabled: true, Running: true}
	ctx, cancel := context.WithCancel(context.Background())
	op.onStop = cancel
	first := o.HandleEvent(ctx, Event{Type: EventRestart, Tunnel: "awg0"})
	second := o.HandleEvent(ctx, Event{Type: EventRestart, Tunnel: "awg1"})
	if first != nil || second == nil || fmt.Sprint(op.calls) != "[stop start]" {
		t.Fatalf("первый %v, второй %v, вызовы %v", first, second, op.calls)
	}
}

// Остановка демона прерывает перезапуск, даже если роутер молчит: иначе он
// держался бы до предела.
func TestRestart_DaemonShutdownInterrupts(t *testing.T) {
	o, op := runningNWG(t)
	base, shutdown := context.WithCancel(context.Background())
	o.SetBaseContext(base)
	op.onStop, op.hang = shutdown, true
	done := make(chan error, 1)
	go func() { done <- o.HandleEvent(context.Background(), Event{Type: EventRestart, Tunnel: "awg0"}) }()
	select {
	case err := <-done:
		if !errors.Is(err, context.Canceled) {
			t.Fatalf("err = %v, ждали обрыв", err)
		}
	case <-time.After(30 * time.Second):
		t.Fatal("перезапуск пережил остановку демона")
	}
}
