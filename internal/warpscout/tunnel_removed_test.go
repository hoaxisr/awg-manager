package warpscout

import (
	"context"
	"errors"
	"fmt"
	"slices"
	"strings"
	"testing"
	"time"
)

type busSpy struct{ watched []string }

func (b *busSpy) Publish(topic string, data any) {
	if ws, ok := data.(WatchStatus); ok && topic == TopicWatchdog {
		b.watched = append(b.watched, ws.ProfileID)
	}
}

// watched сохраняет профили и отдаёт контекст сторожа первого: его отменяет
// то же, что и настоящего.
func watched(t *testing.T, s *Service, ps ...Profile) context.Context {
	t.Helper()
	if _, err := s.SaveConfig(context.Background(), Config{ProfileMode: ProfileModeSingle, ActiveProfileID: ps[0].ID, Profiles: ps,
		AWG: AWGParams{SignatureProfile: "none"}}); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	t.Cleanup(cancel)
	s.mu.Lock()
	defer s.mu.Unlock()
	w := s.watchers[ps[0].ID]
	if w == nil {
		t.Fatal("сторож не запущен")
	}
	orig := w.cancel
	w.cancel = func() { orig(); cancel() }
	return ctx
}

func profileIDs(c Config) []string {
	out := []string{}
	for _, p := range c.Profiles {
		out = append(out, p.ID)
	}
	return out
}

func assertForgotten(t *testing.T, s *Service, id string) {
	t.Helper()
	if slices.Contains(profileIDs(s.d.Store.Config()), id) {
		t.Errorf("профиль %s остался", id)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.watchers[id] != nil || s.watch[id] != nil || s.stats[id] != nil {
		t.Errorf("состояние профиля %s осталось: сторож=%v статус=%+v счётчики=%+v", id, s.watchers[id] != nil, s.watch[id], s.stats[id])
	}
}

func TestTunnelRemoved_DropsItsProfileOnly(t *testing.T) {
	s, _, _, _ := newTestService(t)
	bus, lists := &busSpy{}, 0
	s.d.Bus, s.d.OnWatchChanged = bus, func() { lists++ }
	other := testProfile()
	other.ID, other.Enabled, other.TargetMode, other.TargetID = "p2", false, TargetKernel, "awg0"
	ctx := watched(t, s, testProfile(), other)
	bus.watched, lists = nil, 0

	s.TunnelRemoved("awg10")

	assertForgotten(t, s, "p1")
	if ctx.Err() == nil {
		t.Error("сторож удалённого туннеля работает")
	}
	if got := s.d.Store.Config().ActiveProfileID; got != "" {
		t.Errorf("активным остался удалённый профиль %q", got)
	}
	disk := &Store{path: s.d.Store.path, cipher: plainCipher{}}
	if err := disk.load(); err != nil {
		t.Fatal(err)
	}
	if got := disk.Config(); !slices.Equal(profileIDs(got), []string{"p2"}) {
		t.Errorf("на диске: %v", profileIDs(got))
	}
	if !slices.Equal(bus.watched, []string{"p1"}) || lists != 1 {
		t.Errorf("панель не узнала: события %v, списков %d", bus.watched, lists)
	}
}

type warnSpy struct{ warns []string }

func (w *warnSpy) Info(_, _, _ string)   {}
func (w *warnSpy) Warn(_, _, msg string) { w.warns = append(w.warns, msg) }

// Диск не пишется — удаление всё равно действует, отказ виден в журнале.
func TestTunnelRemoved_SaveFailure(t *testing.T) {
	s, _, _, _ := newTestService(t)
	log := &warnSpy{}
	s.d.Log = log
	ctx := watched(t, s, testProfile())
	s.d.Store.setTestSaveHook(func() error { return errors.New("диск полон") })
	s.TunnelRemoved("awg10")
	assertForgotten(t, s, "p1")
	if ctx.Err() == nil {
		t.Error("сторож удалённого туннеля работает")
	}
	if len(log.warns) != 1 || !strings.Contains(log.warns[0], "диск полон") {
		t.Errorf("журнал: %v", log.warns)
	}
}

// Туннель удалили посреди проверки: её итог некуда записывать.
func TestTunnelRemoved_DuringCheck(t *testing.T) {
	for name, res := range map[string]error{"исправен": nil, "нет связи": errors.New("timeout")} {
		t.Run(name, func(t *testing.T) {
			s, _, tun, _ := newTestService(t)
			p := testProfile()
			p.FailThreshold = 1
			ctx := watched(t, s, p)
			s.d.Prober = proberFunc(func() (TraceResult, error) {
				s.TunnelRemoved("awg10")
				return TraceResult{Colo: "HEL", Loc: "FI", Warp: "on"}, res
			})
			s.checkOnce(ctx, p, &watcherState{})
			assertForgotten(t, s, "p1")
			if tun.swapCalls != 0 || len(s.d.Store.History()) != 0 {
				t.Errorf("подмена у удалённого туннеля: %d, журнал %+v", tun.swapCalls, s.d.Store.History())
			}
		})
	}
}

// Туннель удалили посреди перебора серверов, и его id сразу достался другому
// туннелю ProtonVPN: оставшиеся серверы перебора его не касаются.
func TestTunnelRemoved_DuringProtonSwap(t *testing.T) {
	s, _, tun := movePending(t)
	p := protonProfile()
	p.FailThreshold = 1
	ctx := watched(t, s, p)
	s.d.Prober = proberFunc(func() (TraceResult, error) { return TraceResult{}, errors.New("timeout") })
	tun.swapErr = errors.New("туннель удаляют")
	tun.swapHold = func() { tun.swapHold = nil; s.TunnelRemoved("pv1") }
	before := tun.swapCalls
	s.swapProton(ctx, p, tun.refs[key(TargetNative, "pv1")], "нет связи", &watcherState{})
	if got := tun.swapCalls - before; got != 1 {
		t.Errorf("правок туннеля %d, ждали одну — начатую до удаления", got)
	}
	assertForgotten(t, s, "pp")
	if h := s.d.Store.History(); len(h) != 0 {
		t.Errorf("журнал: %+v", h)
	}
}

type tunnelsGet struct {
	*fakeTunnels
	get func()
}

func (f tunnelsGet) Get(ctx context.Context, m TargetMode, id string) (*TunnelRef, error) {
	ref, err := f.fakeTunnels.Get(ctx, m, id)
	f.get()
	return ref, err
}

// Удаление пришло между проверкой туннеля и записью настроек.
func TestTunnelRemoved_DuringSaveConfig(t *testing.T) {
	s, _, tun, _ := newTestService(t)
	done := make(chan struct{})
	s.d.Tunnels = tunnelsGet{tun, func() {
		go func() { defer close(done); s.TunnelRemoved("awg10") }()
		select {
		case <-done: // удаление не ждёт сохранения — оно легло бы поверх
		case <-time.After(200 * time.Millisecond):
		}
	}}
	if _, err := s.SaveConfig(context.Background(), Config{Profiles: []Profile{testProfile()}, AWG: AWGParams{SignatureProfile: "none"}}); err != nil {
		t.Fatal(err)
	}
	<-done
	assertForgotten(t, s, "p1")
}

// Удаление, о котором никто не сказал, видит проверка: туннеля нет — профиля
// тоже; туннель не прочитался — профиль ждёт.
func TestCheck_TunnelGoneDropsProfile(t *testing.T) {
	s, _, tun, _ := newTestService(t)
	p := testProfile()
	ctx := watched(t, s, p)

	tun.getErr = errors.New("NDMS не отвечает")
	s.checkOnce(ctx, p, &watcherState{})
	if got := profileIDs(s.d.Store.Config()); !slices.Equal(got, []string{"p1"}) {
		t.Fatalf("непрочитанный туннель удалил профиль: %v", got)
	}
	if ws := s.State().Watch[0]; ws.State != WatchTargetMissing {
		t.Fatalf("статус %+v", ws)
	}

	tun.getErr = fmt.Errorf("%w: awg10", ErrTunnelGone)
	// Сторож снят, пока проверка шла: id уже мог достаться новому туннелю с
	// новым профилем.
	old, cancel := context.WithCancel(ctx)
	cancel()
	s.checkOnce(old, p, &watcherState{})
	if got := profileIDs(s.d.Store.Config()); !slices.Equal(got, []string{"p1"}) {
		t.Fatalf("снятый сторож удалил чужой профиль: %v", got)
	}

	s.checkOnce(ctx, p, &watcherState{})
	assertForgotten(t, s, "p1")
}

// Старая вкладка присылает обратно профиль удалённого туннеля.
func TestSaveConfig_RefusesProfileOfRemovedTunnel(t *testing.T) {
	save := func(s *Service, p Profile) error {
		_, err := s.SaveConfig(context.Background(), Config{Profiles: []Profile{p}, AWG: AWGParams{SignatureProfile: "none"}})
		return err
	}
	off := testProfile()
	off.Enabled = false

	t.Run("id достался новому туннелю", func(t *testing.T) {
		for _, p := range []Profile{off, testProfile()} {
			s, _, _, _ := newTestService(t)
			if err := save(s, p); err != nil {
				t.Fatal(err)
			}
			s.TunnelRemoved("awg10")
			if err := save(s, p); !errors.Is(err, ErrInvalidInput) {
				t.Fatalf("включён=%v: %v", p.Enabled, err)
			}
			assertForgotten(t, s, "p1")
			p.ID = "p2" // новый профиль того же туннеля — можно
			if err := save(s, p); err != nil {
				t.Fatal(err)
			}
		}
	})
	t.Run("после перезапуска", func(t *testing.T) {
		s, _, tun, _ := newTestService(t)
		tun.getErr = fmt.Errorf("%w: awg10", ErrTunnelGone)
		for _, p := range []Profile{off, testProfile()} {
			if err := save(s, p); !errors.Is(err, ErrInvalidInput) {
				t.Fatalf("включён=%v: %v", p.Enabled, err)
			}
		}
		tun.getErr = errors.New("NDMS не отвечает")
		if err := save(s, off); err != nil {
			t.Fatalf("непрочитанный туннель принят за удалённый: %v", err)
		}
		// Уже сохранённый выключенный профиль не мешает сохранять остальное.
		tun.getErr = fmt.Errorf("%w: awg10", ErrTunnelGone)
		if err := save(s, off); err != nil {
			t.Fatal(err)
		}
	})
}
