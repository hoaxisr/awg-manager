package firc

import (
	"context"
	"errors"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"
)

type onOffHost struct {
	engine      string
	busy        bool
	startErr    error
	stopErr     error
	commitErr   map[string]error
	parks       int
	releases    int
	starts      int
	stops       int
	commits     []string
	runtimeRuns bool
}

func newOnOffOperator(t *testing.T, h *onOffHost) *Operator {
	t.Helper()
	mock, handler := newMockFircHandler()
	srv := httptest.NewServer(handler)
	t.Cleanup(srv.Close)
	mock.mu.Lock()
	mock.failHealth = true
	mock.mu.Unlock()
	setAlive := func(alive bool) {
		mock.mu.Lock()
		mock.failHealth = !alive
		mock.mu.Unlock()
		h.runtimeRuns = alive
	}

	op := NewOperator(Options{ConfigDir: t.TempDir()})
	op.SetClient(NewHTTPClient(srv.URL, srv.Client()))
	op.SetLifecycleHooks(
		func(context.Context) error {
			if h.startErr != nil {
				return h.startErr
			}
			h.starts++
			setAlive(true)
			return nil
		},
		func(context.Context) error {
			if h.stopErr != nil {
				return h.stopErr
			}
			h.stops++
			setAlive(false)
			return nil
		},
	)
	if err := op.StopByUser(context.Background()); err != nil {
		t.Fatalf("StopByUser: %v", err)
	}
	op.SetDefaultEngineHooks(EngineSwitchHooks{
		GetCurrentEngine: func(context.Context) (string, error) { return h.engine, nil },
		CommitSettings: func(_ context.Context, engine string) error {
			if err := h.commitErr[engine]; err != nil {
				return err
			}
			h.commits = append(h.commits, engine)
			h.engine = engine
			return nil
		},
		StopEngine:     func(context.Context, string) error { h.parks++; return nil },
		SingboxBusy:    func(context.Context) bool { return h.busy },
		ReleaseSingbox: func(context.Context) error { h.releases++; return nil },
	})
	return op
}

type refusingGuard struct{ err error }

func (g refusingGuard) CheckTarget(string) error { return g.err }
func (refusingGuard) Release()                   {}

func TestEnable_RefusesWhenSingboxBusy(t *testing.T) {
	h := &onOffHost{engine: "sing-box", busy: true}
	op := newOnOffOperator(t, h)

	if err := op.Enable(context.Background()); !errors.Is(err, ErrSingboxActive) {
		t.Fatalf("err = %v, want ErrSingboxActive", err)
	}
	if h.parks != 0 || len(h.commits) != 0 || h.runtimeRuns || !op.ManuallyDisabled() {
		t.Fatalf("refusal changed state: %+v disabled=%v", h, op.ManuallyDisabled())
	}
}

func TestEnable_RefusesUplinkPolicyOfOtherEngine(t *testing.T) {
	h := &onOffHost{engine: "sing-box"}
	op := newOnOffOperator(t, h)
	conflict := errors.New("policy protects sing-box")

	err := op.Enable(context.Background(), EngineSwitchHooks{
		AcquireTransition: func(context.Context) (EngineTransitionGuard, error) { return refusingGuard{conflict}, nil },
	})
	if !errors.Is(err, conflict) {
		t.Fatalf("err = %v, want %v", err, conflict)
	}
	if h.parks != 0 || len(h.commits) != 0 || h.runtimeRuns {
		t.Fatalf("refusal changed state: %+v", h)
	}
}

func TestEnable_StartsAndCommits(t *testing.T) {
	h := &onOffHost{engine: "sing-box"}
	op := newOnOffOperator(t, h)

	if err := op.Enable(context.Background()); err != nil {
		t.Fatalf("Enable: %v", err)
	}
	if h.engine != "firc" || !h.runtimeRuns || h.parks != 1 || op.ManuallyDisabled() {
		t.Fatalf("after enable: %+v disabled=%v", h, op.ManuallyDisabled())
	}
}

// Включённый, но упавший демон поднимается той же кнопкой: занятость sing-box
// при engine=firc не спрашивается — он и так заблокирован.
func TestEnable_RestartsWhenAlreadySelected(t *testing.T) {
	h := &onOffHost{engine: "firc", busy: true}
	op := newOnOffOperator(t, h)

	if err := op.Enable(context.Background()); err != nil {
		t.Fatalf("Enable: %v", err)
	}
	if !h.runtimeRuns || op.ManuallyDisabled() {
		t.Fatalf("after enable: %+v", h)
	}
}

func TestEnable_FailureRollsBackToDisabled(t *testing.T) {
	h := &onOffHost{engine: "sing-box", startErr: errors.New("boom")}
	op := newOnOffOperator(t, h)

	err := op.Enable(context.Background())
	if !errors.Is(err, h.startErr) {
		t.Fatalf("err = %v, want boom", err)
	}
	if h.engine != "sing-box" || h.releases != 1 || !op.ManuallyDisabled() {
		t.Fatalf("rollback: %+v disabled=%v", h, op.ManuallyDisabled())
	}
}

func TestDisable_StopsAndReleases(t *testing.T) {
	h := &onOffHost{engine: "sing-box"}
	op := newOnOffOperator(t, h)
	if err := op.Enable(context.Background()); err != nil {
		t.Fatalf("Enable: %v", err)
	}

	if err := op.Disable(context.Background()); err != nil {
		t.Fatalf("Disable: %v", err)
	}
	if h.engine != "sing-box" || h.releases != 1 || h.runtimeRuns || !op.ManuallyDisabled() {
		t.Fatalf("after disable: %+v disabled=%v", h, op.ManuallyDisabled())
	}
}

// Стоп при выбранном sing-box не трогает его: иначе «Стоп» лишнего демона
// ставил бы работающий sing-box на ручную паузу.
func TestDisable_NotSelectedLeavesSingboxAlone(t *testing.T) {
	h := &onOffHost{engine: "sing-box"}
	op := newOnOffOperator(t, h)

	if err := op.Disable(context.Background()); err != nil {
		t.Fatalf("Disable: %v", err)
	}
	if h.releases != 0 || len(h.commits) != 0 {
		t.Fatalf("sing-box touched: %+v", h)
	}
}

func TestDisable_ForeignFircLeavesFiles(t *testing.T) {
	h := &onOffHost{engine: "firc"}
	op := newOnOffOperator(t, h)
	if err := os.Remove(op.disabledPath()); err != nil {
		t.Fatal(err)
	}
	root := t.TempDir()
	bin := filepath.Join(root, "opt/bin/fircd")
	if err := os.MkdirAll(filepath.Dir(bin), 0755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(bin, []byte("elf"), 0755); err != nil {
		t.Fatal(err)
	}
	op.foreign = NewForeignDetector(root)

	if err := op.Disable(context.Background()); err != nil {
		t.Fatalf("Disable: %v", err)
	}
	if h.engine != "sing-box" || h.releases != 1 || op.ManuallyDisabled() {
		t.Fatalf("after disable: %+v disabled=%v", h, op.ManuallyDisabled())
	}
}

func requireRecovery(t *testing.T, op *Operator) {
	t.Helper()
	if err := op.SetRecoveryRequiredWithMeta(RecoveryMarker{Reason: "x", TargetEngine: "firc", PreviousEngine: "firc"}); err != nil {
		t.Fatal(err)
	}
}

// «Стоп» разрешён и при recovery_required; «Восстановить» после него обязано
// снять и метку остановки, иначе выхода из восстановления нет.
func TestReconcileRecovery_AfterStopEnablesAgain(t *testing.T) {
	h := &onOffHost{engine: "sing-box"}
	op := newOnOffOperator(t, h)
	requireRecovery(t, op)

	if _, err := op.ReconcileRecovery(context.Background(), "firc"); err != nil {
		t.Fatalf("ReconcileRecovery: %v", err)
	}
	if op.IsRecoveryRequired() || op.ManuallyDisabled() || h.engine != "firc" || !h.runtimeRuns {
		t.Fatalf("after reconcile: recovery=%v disabled=%v %+v", op.IsRecoveryRequired(), op.ManuallyDisabled(), h)
	}
}

func TestReconcileRecovery_RefusesWhileSingboxBusy(t *testing.T) {
	h := &onOffHost{engine: "sing-box", busy: true}
	op := newOnOffOperator(t, h)
	requireRecovery(t, op)

	if _, err := op.ReconcileRecovery(context.Background(), "firc"); !errors.Is(err, ErrSingboxActive) {
		t.Fatalf("err = %v, want ErrSingboxActive", err)
	}
	if h.parks != 0 || h.runtimeRuns || !op.ManuallyDisabled() || !op.IsRecoveryRequired() {
		t.Fatalf("refusal changed state: %+v", h)
	}
}

func TestReconcileRecovery_FailureLeavesStopped(t *testing.T) {
	h := &onOffHost{engine: "sing-box", startErr: errors.New("boom")}
	op := newOnOffOperator(t, h)
	requireRecovery(t, op)

	if _, err := op.ReconcileRecovery(context.Background(), "firc"); err == nil {
		t.Fatal("ожидался отказ")
	}
	if !op.ManuallyDisabled() {
		t.Fatal("метка остановки потеряна")
	}
}

// Откат не смог остановить демон: AWGM Route остаётся включённым — в панели
// есть «Стоп», а sing-box не остаётся заблокированным без способа это снять.
func TestEnable_FailedRollbackStaysEnabled(t *testing.T) {
	h := &onOffHost{engine: "sing-box"}
	op := newOnOffOperator(t, h)
	boom := errors.New("netfilter failed")
	op.SetNetfilterStrictHook(func(context.Context, ExtConfig, []Group) error { return boom })
	stuck := errors.New("daemon would not stop")
	h.stopErr = stuck

	err := op.Enable(context.Background())
	if !errors.Is(err, boom) || !errors.Is(err, stuck) {
		t.Fatalf("err = %v", err)
	}
	if h.engine != "firc" || h.releases != 0 {
		t.Fatalf("после неудачного отката: %+v", h)
	}
}

// Откат дошёл до отпускания sing-box и не записал выбор: AWGM Route остаётся
// включённым, значит sing-box обязан быть заблокирован снова.
func TestEnable_FailedRollbackCommitParksSingboxAgain(t *testing.T) {
	boom := errors.New("disk full")
	h := &onOffHost{engine: "sing-box", startErr: errors.New("start"), commitErr: map[string]error{"sing-box": boom}}
	op := newOnOffOperator(t, h)

	if err := op.Enable(context.Background()); !errors.Is(err, boom) {
		t.Fatalf("err = %v", err)
	}
	if h.engine != "firc" || h.releases != 1 || h.parks != 2 {
		t.Fatalf("после отката: %+v", h)
	}
}

// Уже включённый AWGM Route сбой запуска не выключает.
func TestEnable_FailureKeepsAlreadyEnabled(t *testing.T) {
	h := &onOffHost{engine: "firc", startErr: errors.New("boom")}
	op := newOnOffOperator(t, h)

	if err := op.Enable(context.Background()); err == nil {
		t.Fatal("ожидался отказ")
	}
	if h.engine != "firc" || h.releases != 0 {
		t.Fatalf("после сбоя: %+v", h)
	}
}

// «Перезапустить» перезапускает и работающий демон: SIGHUP под init-скриптом
// не делал ничего.
func TestRestart_RestartsRunningDaemon(t *testing.T) {
	h := &onOffHost{engine: "sing-box"}
	op := newOnOffOperator(t, h)
	if err := op.Enable(context.Background()); err != nil {
		t.Fatal(err)
	}
	h.stops, h.starts = 0, 0
	if err := op.Restart(context.Background()); err != nil {
		t.Fatalf("Restart: %v", err)
	}
	if h.stops != 1 || h.starts != 1 || !h.runtimeRuns || op.ManuallyDisabled() || h.parks != 2 {
		t.Fatalf("после перезапуска: %+v", h)
	}
}

// Опоздавший «Перезапустить» не включает то, что уже остановили.
func TestRestart_RefusesAfterStop(t *testing.T) {
	h := &onOffHost{engine: "sing-box"}
	op := newOnOffOperator(t, h)

	if err := op.Restart(context.Background()); !errors.Is(err, ErrNotSelected) {
		t.Fatalf("err = %v, want ErrNotSelected", err)
	}
	if h.runtimeRuns || !op.ManuallyDisabled() || h.parks != 0 {
		t.Fatalf("отказ изменил состояние: %+v", h)
	}
}
