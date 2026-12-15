package orchestrator

import (
	"context"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// ctxRecorder запоминает контекст, под которым его позвали.
type ctxRecorder struct {
	calls int
	got   context.Context
}

func (r *ctxRecorder) OnTunnelStart(ctx context.Context, _, _ string) error {
	r.calls++
	r.got = ctx
	return nil
}
func (r *ctxRecorder) OnTunnelStop(context.Context, string) error   { return nil }
func (r *ctxRecorder) OnTunnelDelete(context.Context, string) error { return nil }
func (r *ctxRecorder) ForgetTunnel(context.Context, string) error   { return nil }

// bootableOrchestrator — один включённый nativewg-туннель: бут стартует его и
// ставит клиентские маршруты, а их исполнитель видит контекст исполнения.
func bootableOrchestrator(t *testing.T, rec *ctxRecorder) *Orchestrator {
	t.Helper()
	o := &Orchestrator{
		state:       newState(),
		store:       lifecycleStore(t, &storage.AWGTunnel{ID: "awg0", Name: "awg0", Backend: "nativewg"}),
		nwgOp:       &fakeNWGOp{},
		clientRoute: rec,
		appLog:      logging.NewScopedLogger(&capturingLog{}, logging.GroupTunnel, logging.SubOrchestrator),
	}
	o.state.tunnels["awg0"] = &tunnelState{ID: "awg0", Backend: "nativewg", Enabled: true, Obfuscated: true}
	return o
}

// Проводка отложенного бута целиком: HandleEvent обязан пройти через
// decideLocked (иначе решение принимает не тот, кто владеет состоянием) и
// исполнить бут под контекстом ЖИЗНИ ДЕМОНА, а не под контекстом вызывающего.
// Вызывающий здесь — горутина NDMS-хука с 60-секундным дедлайном
// (internal/api/hook.go); бут на нескольких туннелях с медленным NDMS в него
// не укладывается и обрывался бы посередине, без повтора.
func TestHandleEvent_DeferredBootRunsUnderDaemonContext(t *testing.T) {
	rec := &ctxRecorder{}
	o := bootableOrchestrator(t, rec)
	o.state.bootPending = true
	o.state.anyWANUpFn = func() bool { return true }

	base, cancelBase := context.WithCancel(context.Background())
	defer cancelBase()
	o.SetBaseContext(base)

	// Контекст вызывающего уже отменён — так выглядит хук, чей дедлайн истёк.
	callerCtx, cancelCaller := context.WithCancel(context.Background())
	cancelCaller()

	if err := o.HandleEvent(callerCtx, Event{Type: EventWANUp, WANIface: "ppp0"}); err != nil {
		t.Fatalf("HandleEvent: %v", err)
	}

	if rec.calls == 0 {
		t.Fatal("действия отложенного бута не доехали до исполнения")
	}
	if rec.got == nil || rec.got.Err() != nil {
		t.Error("бут исполнен под контекстом вызывающего: отменённый хук оборвал бы его посередине")
	}
	if o.state.bootPending {
		t.Error("пометка обязана сниматься состоявшимся бутом")
	}
}

// Обычное событие идёт под контекстом вызывающего: подмена его на baseCtx
// увела бы одиночные операции из-под дедлайна HTTP-запроса.
func TestHandleEvent_OrdinaryEventKeepsCallerContext(t *testing.T) {
	rec := &ctxRecorder{}
	o := bootableOrchestrator(t, rec)
	o.state.anyWANUpFn = func() bool { return true }
	o.SetBaseContext(context.Background())

	type ключ struct{}
	callerCtx := context.WithValue(context.Background(), ключ{}, "вызывающий")

	if err := o.HandleEvent(callerCtx, Event{Type: EventBoot, WANUp: true}); err != nil {
		t.Fatalf("HandleEvent: %v", err)
	}
	if rec.calls == 0 {
		t.Fatal("бут не дошёл до исполнения")
	}
	if rec.got.Value(ключ{}) != "вызывающий" {
		t.Error("обычное событие исполнено не под контекстом вызывающего")
	}
}
