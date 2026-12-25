package orchestrator

import (
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// newTestStore creates a real AWGTunnelStore in a temp directory and saves a
// tunnel with the given ID so that store.Get(id) succeeds.
func newTestStore(t *testing.T) *storage.AWGTunnelStore {
	t.Helper()
	dir := t.TempDir()
	store := storage.NewAWGTunnelStoreWithLockDir(dir, dir)
	tunnel := &storage.AWGTunnel{
		ID:       "awg0",
		Backend:  "nativewg",
		NWGIndex: 0,
	}
	if err := store.Create(tunnel); err != nil {
		t.Fatalf("newTestStore: Create failed: %v", err)
	}
	return store
}

// RefreshTunnelState must preserve the runtime-only quiescentUntil window,
// otherwise a settings mutation during boot silently defeats the
// boot-quiescence guard in decideNDMSHook.
func TestRefreshTunnelState_PreservesQuiescentUntil(t *testing.T) {
	store := newTestStore(t)
	o := &Orchestrator{store: store, clock: time.Now}
	o.state = newState()

	q := time.Unix(5000, 0)
	o.state.tunnels["awg0"] = &tunnelState{
		ID: "awg0", Backend: "nativewg", Running: true, quiescentUntil: q,
	}

	o.RefreshTunnelState("awg0")

	got := o.state.tunnels["awg0"]
	if got == nil {
		t.Fatal("tunnel missing after refresh")
	}
	if !got.quiescentUntil.Equal(q) {
		t.Fatalf("quiescentUntil not preserved across RefreshTunnelState: want %v, got %v", q, got.quiescentUntil)
	}
}

// Пир работающего туннеля поставлен заново — открывается окно подъёма и уходит
// событие, по которому connectivity.Monitor ждёт рукопожатие. Остановленному
// подниматься некуда.
func TestNotePeerRenewed(t *testing.T) {
	now := time.Unix(5000, 0)
	for _, running := range []bool{true, false} {
		o := &Orchestrator{store: newTestStore(t), clock: func() time.Time { return now }, bus: events.NewBus(), state: newState()}
		o.state.tunnels["awg0"] = &tunnelState{ID: "awg0", Backend: "nativewg", Running: running, recheckScheduled: true}
		_, ch, unsub := o.bus.Subscribe()
		defer unsub()

		o.NotePeerRenewed("awg0")
		o.NotePeerRenewed("нет такого")

		want := time.Time{}
		if running {
			want = now.Add(bootQuiescenceWindow)
		}
		if got := o.QuiescentUntil("awg0"); !got.Equal(want) || o.state.tunnels["awg0"].recheckScheduled == running {
			t.Fatalf("running=%v: окно до %v, ожидалось %v", running, got, want)
		}
		if len(ch) > 0 != running {
			t.Fatalf("running=%v: событий %d", running, len(ch))
		}
		if running {
			if e, ok := (<-ch).Data.(events.TunnelStateEvent); !ok || e.ID != "awg0" || e.State != "running" {
				t.Fatalf("событие %+v", e)
			}
		}
	}
}
