package orchestrator

import (
	"context"
	"path/filepath"
	"sync/atomic"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
)

// fakeNWGOp — счётчик вызовов вместо реального оператора: NativeWGExecutor
// целиком, чтобы фейк годился и соседним execute-действиям.
type fakeNWGOp struct {
	state tunnel.StateInfo
	// Счётчики атомарны по той же причине, что у fakeKernelOp: Start умеет
	// парковаться в отдельной горутине.
	starts   atomic.Int64
	restores atomic.Int64

	// Парковка Start: закрыть entered и ждать release. nil — не парковаться.
	entered chan struct{}
	release chan struct{}

	peerLost bool
	pings    int // настроек ping-check

	// trackedIP — адрес, который оператор зарезолвил на старте.
	trackedIP string
}

func (f *fakeNWGOp) Start(context.Context, *storage.AWGTunnel) error {
	f.starts.Add(1)
	park(f.entered, f.release)
	return nil
}
func (f *fakeNWGOp) Stop(context.Context, *storage.AWGTunnel) error         { return nil }
func (f *fakeNWGOp) Delete(context.Context, *storage.AWGTunnel) error       { return nil }
func (f *fakeNWGOp) SuspendProxy(context.Context, *storage.AWGTunnel) error { return nil }
func (f *fakeNWGOp) RestoreKmodTunnel(context.Context, *storage.AWGTunnel) error {
	f.restores.Add(1)
	return nil
}
func (f *fakeNWGOp) PeerLost(context.Context, *storage.AWGTunnel) bool { return f.peerLost }
func (f *fakeNWGOp) GetState(context.Context, *storage.AWGTunnel) tunnel.StateInfo {
	return f.state
}
func (f *fakeNWGOp) ResolveActiveWAN(context.Context, *storage.AWGTunnel) string { return "" }
func (f *fakeNWGOp) GetTrackedEndpointIP(string) string                          { return f.trackedIP }
func (f *fakeNWGOp) ConfigurePingCheck(context.Context, *storage.AWGTunnel, ndms.PingCheckConfig) error {
	f.pings++
	return nil
}
func (f *fakeNWGOp) RemovePingCheck(context.Context, *storage.AWGTunnel) error { return nil }

// reconcileFixture — оркестратор с одним nativewg-туннелем в хранилище.
func reconcileFixture(t *testing.T, info tunnel.StateInfo) (*Orchestrator, *fakeNWGOp) {
	t.Helper()
	dir := t.TempDir()
	store := storage.NewAWGTunnelStoreWithLockDir(dir, filepath.Join(dir, "locks"))
	if err := store.Create(&storage.AWGTunnel{ID: "awg0", Name: "awg0", Backend: "nativewg"}); err != nil {
		t.Fatalf("save tunnel: %v", err)
	}
	op := &fakeNWGOp{state: info}
	return &Orchestrator{state: newState(), store: store, nwgOp: op}, op
}

// Работающий туннель с хендшейком разрушительный рестарт не получает, но и
// без присмотра не остаётся: слот в ядре надо усыновить, иначе не встанет
// endpoint-страж, а RemoveTunnel на остановке будет no-op (#702).
func TestReconcileNativeWG_RunningWithHandshakeAdoptsSlotWithoutRestart(t *testing.T) {
	o, op := reconcileFixture(t, tunnel.StateInfo{State: tunnel.StateRunning, HasHandshake: true})

	if err := o.executeReconcileNativeWG(context.Background(), Action{Type: ActionReconcileNativeWG, Tunnel: "awg0"}); err != nil {
		t.Fatalf("executeReconcileNativeWG: %v", err)
	}

	if op.starts.Load() != 0 {
		t.Errorf("полный старт при живом хендшейке: Start вызван %d раз, ожидалось 0", op.starts.Load())
	}
	if op.restores.Load() != 1 {
		t.Errorf("усыновление слота вызвано %d раз, ожидалось ровно 1", op.restores.Load())
	}
}

// Обратная сторона: без хендшейка (случай #183 — NDMS поднял интерфейс мимо
// нашего прокси) идёт полный Start, а не усыновление.
func TestReconcileNativeWG_NoHandshakeRunsFullStart(t *testing.T) {
	o, op := reconcileFixture(t, tunnel.StateInfo{State: tunnel.StateRunning})

	if err := o.executeReconcileNativeWG(context.Background(), Action{Type: ActionReconcileNativeWG, Tunnel: "awg0"}); err != nil {
		t.Fatalf("executeReconcileNativeWG: %v", err)
	}

	if op.starts.Load() != 1 {
		t.Errorf("Start вызван %d раз, ожидалось 1", op.starts.Load())
	}
	if op.restores.Load() != 0 {
		t.Errorf("усыновление слота на пути полного старта вызвано %d раз, ожидалось 0", op.restores.Load())
	}
}

// Загрузка роутера, ASC: туннель поднимает сам NDMS, и мы его не трогаем — кроме
// потерявшего пира (правка оборвалась вместе с демоном): его запускаем.
func TestBoot_ASC_PeerLost_Started(t *testing.T) {
	for _, lost := range []bool{true, false} {
		o, op := reconcileFixture(t, tunnel.StateInfo{})
		op.peerLost = lost
		if err := o.store.Update("awg0", func(r *storage.AWGTunnel) error {
			r.Enabled, r.Peer.Endpoint = true, "198.51.100.1:51820"
			r.PingCheck = &storage.TunnelPingCheck{Enabled: true}
			return nil
		}); err != nil {
			t.Fatal(err)
		}
		o.state.loadFromStore(o.store)
		o.state.supportsASC, o.state.tunnels["awg0"].ViaProxy = true, false
		o.state.anyWANUpFn = func() bool { return true }
		if err := o.HandleEvent(context.Background(), Event{Type: EventBoot, WANUp: true}); err != nil {
			t.Fatal(err)
		}
		if got := op.starts.Load() == 1; got != lost {
			t.Errorf("пир потерян=%v: запусков %d", lost, op.starts.Load())
		}
		if got := op.pings == 1; got != lost {
			t.Errorf("пир потерян=%v: действия после запуска %v", lost, got)
		}
		if got := !o.QuiescentUntil("awg0").IsZero(); got != lost {
			t.Errorf("пир потерян=%v: окно подъёма %v", lost, got)
		}
		saved, _ := o.store.Get("awg0")
		if got := saved.StartedAt != ""; got != lost {
			t.Errorf("пир потерян=%v: StartedAt %q", lost, saved.StartedAt)
		}
	}
}
