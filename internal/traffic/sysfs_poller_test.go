package traffic

import (
	"os"
	"path/filepath"
	"sync"
	"sync/atomic"
	"testing"
	"testing/synctest"
	"time"
)

type fakeTunnelLister struct {
	mu    sync.Mutex
	items []RunningTunnel
}

func (f *fakeTunnelLister) set(items ...RunningTunnel) {
	f.mu.Lock()
	f.items = append([]RunningTunnel(nil), items...)
	f.mu.Unlock()
}

func (f *fakeTunnelLister) TrafficIfaces() []RunningTunnel {
	f.mu.Lock()
	defer f.mu.Unlock()
	out := make([]RunningTunnel, len(f.items))
	copy(out, f.items)
	return out
}

type spyPublisher struct {
	mu     sync.Mutex
	events []map[string]any
}

func (s *spyPublisher) Publish(evt string, data any) {
	_ = evt
	s.mu.Lock()
	defer s.mu.Unlock()
	if m, ok := data.(map[string]any); ok {
		s.events = append(s.events, m)
	}
}

func (s *spyPublisher) len() int {
	s.mu.Lock()
	defer s.mu.Unlock()
	return len(s.events)
}

type fakeLog struct{ warns atomic.Int32 }

func (f *fakeLog) Warnf(string, ...any) { f.warns.Add(1) }

func writeSysfsIface(t *testing.T, root, iface string, rx, tx string) {
	t.Helper()
	dir := filepath.Join(root, iface, "statistics")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	// UP|POINTOPOINT|NOARP — как у живого туннеля.
	if err := os.WriteFile(filepath.Join(root, iface, "flags"), []byte("0x1091\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "rx_bytes"), []byte(rx), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "tx_bytes"), []byte(tx), 0o644); err != nil {
		t.Fatal(err)
	}
}

func TestSysfsPoller_FeedsHistoryAndPublishes(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		root := t.TempDir()
		writeSysfsIface(t, root, "nwg0", "1000", "100")

		lister := &fakeTunnelLister{}
		lister.set(RunningTunnel{ID: "awg0", BackendType: "nativewg", IfaceName: "nwg0"})

		hist := New()
		t.Cleanup(hist.Stop)
		defer hist.Stop()
		pub := &spyPublisher{}

		p := newSysfsPoller(lister, hist, pub, &fakeLog{}, nil, root, 20*time.Millisecond)
		p.Start()
		defer p.Stop()

		// First tick stores baseline; subsequent ticks produce rate points.
		// History.Feed requires dt>0 unix seconds between ticks to emit a
		// point, so the deadline must be generous enough to cover a one-
		// second boundary rollover regardless of when the test starts within
		// the current wall-clock second.
		time.Sleep(50 * time.Millisecond)
		writeSysfsIface(t, root, "nwg0", "2000", "200")
		deadline := time.Now().Add(1500 * time.Millisecond)
		for time.Now().Before(deadline) {
			if pub.len() >= 2 && len(hist.Get("awg0", time.Hour, 0)) >= 1 {
				break
			}
			time.Sleep(10 * time.Millisecond)
		}
		if got := pub.len(); got < 2 {
			t.Fatalf("publisher events: want >=2, got %d", got)
		}
		pts := hist.Get("awg0", time.Hour, 0)
		if len(pts) == 0 {
			t.Fatalf("history points: want >=1, got 0")
		}
	})
}

func TestSysfsPoller_MissingIfaceSkippedQuietly(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		root := t.TempDir()
		// No iface files on disk.

		lister := &fakeTunnelLister{}
		lister.set(RunningTunnel{ID: "awg0", BackendType: "kernel", IfaceName: "opkgtun0"})

		hist := New()
		t.Cleanup(hist.Stop)
		defer hist.Stop()
		pub := &spyPublisher{}
		lg := &fakeLog{}

		p := newSysfsPoller(lister, hist, pub, lg, nil, root, 20*time.Millisecond)
		p.Start()
		time.Sleep(80 * time.Millisecond)
		p.Stop()

		if pub.len() != 0 {
			t.Errorf("publisher: want 0 events for missing iface, got %d", pub.len())
		}
		if lg.warns.Load() != 0 {
			t.Errorf("log warnings: want 0 (quiet skip), got %d", lg.warns.Load())
		}
	})
}

// Работающим поллер считает только поднятый интерфейс: остановленный
// nativewg-туннель держит устройство с опущенным линком, и его неподвижные
// счётчики не идут ни в историю, ни в событие — как раньше по состоянию.
func TestSysfsPoller_DownIfaceSkipped(t *testing.T) {
	root := t.TempDir()
	writeSysfsIface(t, root, "nwg1", "1000", "100")
	if err := os.WriteFile(filepath.Join(root, "nwg1", "flags"), []byte("0x1090\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	writeSysfsIface(t, root, "nwg0", "1000", "100")

	lister := &fakeTunnelLister{}
	lister.set(
		RunningTunnel{ID: "awg1", IfaceName: "nwg1"},
		RunningTunnel{ID: "awg0", IfaceName: "nwg0"},
	)
	hist := New()
	t.Cleanup(hist.Stop)
	pub := &spyPublisher{}

	p := newSysfsPoller(lister, hist, pub, &fakeLog{}, nil, root, time.Second)
	p.tick()

	pub.mu.Lock()
	defer pub.mu.Unlock()
	if len(pub.events) != 1 || pub.events[0]["id"] != "awg0" {
		t.Fatalf("события %v, want только awg0", pub.events)
	}
}

func TestSysfsPoller_NoRunningTunnelsIsNoop(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		root := t.TempDir()
		lister := &fakeTunnelLister{}
		hist := New()
		t.Cleanup(hist.Stop)
		defer hist.Stop()
		pub := &spyPublisher{}

		p := newSysfsPoller(lister, hist, pub, &fakeLog{}, nil, root, 20*time.Millisecond)
		p.Start()
		time.Sleep(60 * time.Millisecond)
		p.Stop()

		if pub.len() != 0 {
			t.Errorf("publisher: want 0 events when no tunnels, got %d", pub.len())
		}
	})
}

// TestSysfsPoller_StopWithoutStart guards the error-path in main.go where
// wiring may fail before the poller is ever Start()ed. Stop() must not
// block waiting for doneCh (the goroutine was never launched).
func TestSysfsPoller_StopWithoutStart(t *testing.T) {
	hist := New()
	t.Cleanup(hist.Stop)
	p := newSysfsPoller(&fakeTunnelLister{}, hist, &spyPublisher{}, &fakeLog{}, nil, t.TempDir(), 20*time.Millisecond)
	done := make(chan struct{})
	go func() {
		p.Stop()
		close(done)
	}()
	select {
	case <-done:
	case <-time.After(10 * time.Second):
		t.Fatal("Stop() on never-Started poller blocked")
	}
}

// TestSysfsPoller_DoubleStartStop verifies sync.Once protection works
// for both lifecycle entry points.
func TestSysfsPoller_DoubleStartStop(t *testing.T) {
	hist := New()
	t.Cleanup(hist.Stop)
	p := newSysfsPoller(&fakeTunnelLister{}, hist, &spyPublisher{}, &fakeLog{}, nil, t.TempDir(), 20*time.Millisecond)
	p.Start()
	p.Start() // must be no-op
	p.Stop()
	p.Stop() // must be no-op
}

// fakeClients — сколько панелей «открыто».
type fakeClients struct{ n atomic.Int64 }

func (f *fakeClients) ClientCount() int { return int(f.n.Load()) }

// При закрытой панели публикация уходит в никуда, поэтому шаг разрежается —
// иначе это круглосуточная работа ради данных, которых никто не видит.
func TestSysfsPoller_IdleThrottles(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		root := t.TempDir()
		writeSysfsIface(t, root, "nwg0", "1000", "100")

		lister := &fakeTunnelLister{}
		lister.set(RunningTunnel{ID: "awg0", BackendType: "nativewg", IfaceName: "nwg0"})
		hist := New()
		t.Cleanup(hist.Stop)
		pub := &spyPublisher{}

		p := newSysfsPoller(lister, hist, pub, &fakeLog{}, nil, root, 20*time.Millisecond)
		p.idleInterval = 10 * time.Second  // в окне теста недостижим
		p.SetClientCounter(&fakeClients{}) // ноль зрителей
		p.Start()
		defer p.Stop()

		time.Sleep(250 * time.Millisecond)

		if got := pub.len(); got != 1 {
			t.Errorf("публикаций %d, ожидалась 1 (только стартовый тик)", got)
		}
	})
}

// Открытая панель возвращает обычный шаг.
func TestSysfsPoller_ClientRestoresRate(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		root := t.TempDir()
		writeSysfsIface(t, root, "nwg0", "1000", "100")

		lister := &fakeTunnelLister{}
		lister.set(RunningTunnel{ID: "awg0", BackendType: "nativewg", IfaceName: "nwg0"})
		hist := New()
		t.Cleanup(hist.Stop)
		pub := &spyPublisher{}

		clients := &fakeClients{}
		clients.n.Store(1)

		p := newSysfsPoller(lister, hist, pub, &fakeLog{}, nil, root, 20*time.Millisecond)
		p.idleInterval = 10 * time.Second
		p.SetClientCounter(clients)
		p.Start()
		defer p.Stop()

		time.Sleep(250 * time.Millisecond)

		if got := pub.len(); got < 3 {
			t.Errorf("публикаций %d, ожидалось ≥3: с открытой панелью шаг обычный", got)
		}
	})
}

// F983: штамп рукопожатия едет в tunnel:traffic, чтобы фронт не опрашивал
// /api/tunnels/all. Чтение — exec awg/wg на туннель, поэтому не чаще раза в
// shakeEvery и только при открытой панели.
func TestSysfsPoller_PublishesHandshakeThrottled(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		root := t.TempDir()
		writeSysfsIface(t, root, "opkgtun0", "1000", "100")

		lister := &fakeTunnelLister{}
		lister.set(RunningTunnel{ID: "awg0", BackendType: "kernel", IfaceName: "opkgtun0"})
		hist := New()
		t.Cleanup(hist.Stop)
		pub := &spyPublisher{}
		clients := &fakeClients{}
		clients.n.Store(1)

		shake := time.Now().Add(-time.Minute).UTC().Truncate(time.Second)
		var reads atomic.Int32
		p := newSysfsPoller(lister, hist, pub, &fakeLog{}, nil, root, 10*time.Second)
		p.SetClientCounter(clients)
		p.handshake = func(backend, iface string) time.Time {
			if backend != "kernel" || iface != "opkgtun0" {
				t.Errorf("handshake(%q, %q)", backend, iface)
			}
			reads.Add(1)
			return shake
		}
		p.Start()
		defer p.Stop()

		time.Sleep(65 * time.Second) // тики 0,10..60 → чтения на 0,30,60

		if got := reads.Load(); got != 3 {
			t.Errorf("handshake reads: want 3, got %d", got)
		}
		pub.mu.Lock()
		first := pub.events[0]
		second := pub.events[1]
		pub.mu.Unlock()
		if first["lastHandshake"] != shake.Format(time.RFC3339) {
			t.Errorf("first event lastHandshake = %v, want %s", first["lastHandshake"], shake.Format(time.RFC3339))
		}
		if _, ok := second["lastHandshake"]; ok {
			t.Errorf("handshake published on a non-read tick: %v", second)
		}

		clients.n.Store(0)
		before := reads.Load()
		time.Sleep(10 * time.Minute)
		if got := reads.Load(); got != before {
			t.Errorf("handshake read with nobody watching: %d → %d", before, got)
		}
	})
}
