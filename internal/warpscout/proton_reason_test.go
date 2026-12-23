package warpscout

import (
	"context"
	"errors"
	"path/filepath"
	"testing"
	"time"
)

// hours — часы работы панели: пять проверок автопилота и одна сверка в час.
func hours(s *Service, n int) {
	st := &watcherState{}
	for range n {
		for range 5 {
			s.checkOnce(context.Background(), protonProfile(), st)
		}
		s.protonTick(context.Background())
	}
}

// Выключенный туннель — не причина повторять продление; включение — одна.
func TestProtonMaintain_StoppedTunnelIsNotAReason(t *testing.T) {
	for name, turn := range map[string]func(*TunnelRef, bool){
		"туннель": func(r *TunnelRef, on bool) { r.Running = on },
		"маршрут": func(r *TunnelRef, on bool) { r.ViaRunning = on },
	} {
		t.Run(name, func(t *testing.T) {
			s, api, tun := protonConnected(t)
			ref := addProtonTunnel(s, tun)
			ref.ViaIface, ref.ViaRunning = "nwg1", true
			overdue(s, api)
			api.set(func() { api.downNext[pathCert] = 1000 })
			before := api.count(pathCert)
			hours(s, 1)
			first := api.count(pathCert)
			if first != before+1 {
				t.Fatalf("наступивший срок дал попыток: %d", first-before)
			}
			turn(ref, false)
			if hours(s, 6); api.count(pathCert) != first {
				t.Fatalf("лишних попыток за 6 часов: %d", api.count(pathCert)-first)
			}
			turn(ref, true)
			if hours(s, 6); api.count(pathCert) != first+1 {
				t.Fatalf("включение дало попыток: %d", api.count(pathCert)-first)
			}
		})
	}
}

// Неудавшийся перевод ждёт причины, и каждая даёт ровно одну попытку.
func TestProtonMove_OneAttemptPerReason(t *testing.T) {
	s, _, tun := movePending(t)
	tun.swapErr = errors.New("туннель занят")
	ref := tun.refs[key(TargetNative, "pv1")]
	ref.ViaIface, ref.ViaRunning = "nwg1", true
	wan := true
	s.d.WAN = func(context.Context) (string, bool) { return "eth3", wan }
	ctx := context.Background()
	later := func() { // след собственной правки уже прошёл
		s.mu.Lock()
		s.protonMoveAt = time.Now().Add(-time.Minute)
		s.mu.Unlock()
	}
	up := func(iface string) { s.ProtonRouteUp(func() string { return iface }) }
	for _, c := range []struct {
		name string
		want int
		do   func()
	}{
		{"только время", 0, func() {}},
		{"освободился туннель", 1, func() { s.ProtonTunnelFreed("pv1") }},
		{"освободился чужой туннель", 0, func() { s.ProtonTunnelFreed("awg10") }},
		{"WAN упал и вернулся", 1, func() {
			wan = false
			s.ProtonWANChanged()
			hours(s, 2)
			wan = true
			s.ProtonWANChanged()
		}},
		{"WAN вернулся без события", 1, func() { wan = false; hours(s, 2); wan = true }},
		{"туннель выключен", 0, func() { ref.Running = false }},
		{"туннель включён", 1, func() { ref.Running = true }},
		{"маршрут выключен", 0, func() { ref.ViaRunning = false }},
		{"маршрут включён", 1, func() { ref.ViaRunning = true }},
		{"поднялся интерфейс туннеля", 1, func() { later(); up("nwg5") }},
		{"след своей же правки", 0, func() { up("nwg5") }},
		{"поднялся маршрут", 1, func() { up("nwg1") }},
		{"поднялся посторонний интерфейс", 0, func() { later(); up("nwg7") }},
		{"туннель включён, и событие пришло", 1, func() {
			ref.Running = false
			hours(s, 1)
			ref.Running = true
			later()
			up("nwg5")
		}},
		{"кнопка", 1, func() {
			if _, err := s.ProtonRefresh(ctx, ProtonIfaceRequest{}); err == nil {
				t.Error("неудача перевода не показана")
			}
		}},
	} {
		n := tun.swapCalls
		c.do()
		hours(s, 3)
		if got := tun.swapCalls - n; got != c.want {
			t.Errorf("%s: попыток %d, ждали %d", c.name, got, c.want)
		}
	}
	// Запуск панели — тоже причина, одна.
	s2 := New(s.d)
	t.Cleanup(s2.Stop)
	n := tun.swapCalls
	if hours(s2, 3); tun.swapCalls != n+1 {
		t.Errorf("запуск: попыток %d", tun.swapCalls-n)
	}
}

// Туннель был выключен, когда перевод отказал: включение в первые же секунды —
// причина, а не след правки.
func TestProtonMove_TunnelTurnedOnRightAfterRefusal(t *testing.T) {
	s, _, tun := protonConnected(t)
	moveKeys(tun)
	ref := addProtonTunnel(s, tun)
	ref.Running = false
	tun.swapErr = errors.New("туннель занят")
	if _, err := s.ProtonConnect(context.Background(), ProtonConnectRequest{AcceptThirdParty: true}); err == nil {
		t.Fatal("ожидался отказ")
	}
	n := tun.swapCalls
	ref.Running = true
	s.ProtonRouteUp(func() string { return "nwg5" })
	select {
	case <-s.protonWake:
	default:
		t.Fatal("включение туннеля принято за след правки")
	}
	for range 24 {
		s.protonTick(context.Background())
	}
	if got := tun.swapCalls - n; got != 1 {
		t.Fatalf("включение дало попыток: %d", got)
	}
}

// Маршрут поднялся, пока первая попытка продления ещё висит: один повтор.
func TestProtonMaintain_RouteUpDuringAttempt(t *testing.T) {
	s, api, tun := protonConnected(t)
	ref := addProtonTunnel(s, tun)
	ref.ViaIface, ref.ViaRunning = "nwg1", true
	overdue(s, api)
	before := api.count(pathCert)
	api.set(func() {
		api.downNext[pathCert] = 1000
		api.onDown = func() { api.onDown = nil; s.ProtonRouteUp(func() string { return "nwg1" }) }
	})
	s.protonTick(context.Background())
	select {
	case <-s.protonWake:
	default:
		t.Fatal("подъём маршрута во время попытки потерян")
	}
	for range 24 {
		s.protonTick(context.Background())
	}
	if got := api.count(pathCert) - before; got != 2 {
		t.Fatalf("попыток %d, ждали первую и один повтор", got)
	}
	// Удача: ждать подъёма больше нечего.
	api.set(func() { api.downNext[pathCert] = 0 })
	s.protonRetry()
	s.protonTick(context.Background())
	s.ProtonRouteUp(func() string {
		t.Error("после удачи имя спрашивать незачем")
		return "nwg1"
	})
}

// Причина, пришедшая во время попытки, не теряется.
func TestProtonMove_ReasonDuringAttempt(t *testing.T) {
	s, _, tun := movePending(t)
	tun.swapErr = errors.New("туннель занят")
	tun.swapHold = func() { tun.swapHold = nil; s.ProtonTunnelFreed("pv1") }
	s.protonRetry()
	n := tun.swapCalls
	if hours(s, 3); tun.swapCalls != n+2 {
		t.Fatalf("попыток %d, ждали 2", tun.swapCalls-n)
	}
}

// Запись на диск не прошла, а прежний refresh-токен уже погашен: новый
// остаётся в памяти и попадает в файл со следующей удачной записью.
func TestProtonRefresh_TokenSurvivesSaveFailure(t *testing.T) {
	s, api, _ := protonConnected(t)
	api.set(func() { api.failNext[pathCert] = 1 })
	s.d.Store.testSaveHook = func() error { return errors.New("диск полон") }
	if _, err := s.ProtonRefresh(context.Background(), ProtonIfaceRequest{}); err == nil {
		t.Fatal("отказ записи проглочен")
	}
	if got := s.d.Store.Proton().sec.RefreshToken; got != "rtR1" {
		t.Fatalf("в памяти погашенный токен %q", got)
	}
	s.d.Store.testSaveHook = nil
	if err := s.d.Store.SetConfig(s.d.Store.Config()); err != nil {
		t.Fatal(err)
	}
	re, err := NewStore(filepath.Dir(s.d.Store.path), plainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	if got := re.Proton().sec.RefreshToken; got != "rtR1" {
		t.Fatalf("на диске погашенный токен %q", got)
	}
}

func stopLimits(t *testing.T, grace, wait time.Duration) {
	t.Helper()
	g, w := stopGrace, stopWait
	stopGrace, stopWait = grace, wait
	t.Cleanup(func() { stopGrace, stopWait = g, w })
}

// Остановка во время запроса: ответ успевает дойти, токен и ключ сохраняются.
func TestStop_KeepsIssuedTokenAndKey(t *testing.T) {
	stopLimits(t, time.Minute, time.Minute)
	t.Run("токен", func(t *testing.T) {
		s, api, _ := protonConnected(t)
		asked := make(chan struct{})
		api.set(func() {
			api.failNext[pathCert] = 1
			api.onRefresh = func() { close(asked); <-s.rootCtx.Done() }
		})
		go func() { _, _ = s.ProtonRefresh(context.Background(), ProtonIfaceRequest{}) }()
		<-asked
		s.Stop()
		if got := s.d.Store.Proton().sec.RefreshToken; got != "rtR1" {
			t.Fatalf("выданный токен потерян: %q", got)
		}
	})
	t.Run("ключ", func(t *testing.T) {
		s, api, _ := protonConnected(t)
		before := s.d.Store.Proton().PublicKey
		overdue(s, api)
		asked := make(chan struct{})
		api.set(func() {
			api.failNext[pathCert], api.failNext[pathRefresh] = 1, 1
			api.onSession = func() { close(asked); <-s.rootCtx.Done() }
		})
		go s.protonTick(context.Background())
		<-asked
		s.Stop()
		if s.d.Store.Proton().PublicKey == before {
			t.Fatal("зарегистрированная запись потеряна")
		}
	})
}

// Proton молчит или туннель не отпускает — остановка всё равно ограничена.
func TestStop_IsBounded(t *testing.T) {
	bounded := func(t *testing.T, s *Service) {
		t.Helper()
		at := time.Now()
		if s.Stop(); time.Since(at) > 20*time.Second {
			t.Fatalf("остановка заняла %s", time.Since(at))
		}
	}
	t.Run("запрос обрывается", func(t *testing.T) {
		stopLimits(t, time.Millisecond, time.Minute)
		s, api, _ := protonConnected(t)
		asked, release := make(chan struct{}), make(chan struct{})
		t.Cleanup(func() { close(release) })
		api.set(func() {
			api.failNext[pathCert] = 1
			api.onRefresh = func() { close(asked); <-release }
		})
		go func() { _, _ = s.ProtonRefresh(context.Background(), ProtonIfaceRequest{}) }()
		<-asked
		bounded(t, s)
	})
	t.Run("правка туннеля не отвечает", func(t *testing.T) {
		stopLimits(t, time.Millisecond, time.Millisecond)
		s, _, tun := movePending(t)
		asked, release, done := make(chan struct{}), make(chan struct{}), make(chan struct{})
		tun.swapHold = func() { close(asked); <-release }
		s.protonRetry()
		go func() { defer close(done); s.protonTick(context.Background()) }()
		<-asked
		stopped := make(chan struct{})
		go func() { s.Stop(); close(stopped) }()
		select {
		case <-stopped:
		case <-time.After(20 * time.Second):
			t.Error("остановка ждёт правку без срока")
		}
		close(release)
		<-done
		if !s.protonMovePending() && s.State().ProtonMoveError != "" {
			t.Error("состояние перевода противоречиво")
		}
	})
}

// После остановки новых правок туннелей не начинаем: их доведёт следующий запуск.
func TestStop_StartsNoNewMove(t *testing.T) {
	s, _, tun := movePending(t)
	s.Stop()
	s.protonRetry()
	n := tun.swapCalls
	if hours(s, 1); tun.swapCalls != n || !s.protonMovePending() {
		t.Fatalf("после остановки правок %d", tun.swapCalls-n)
	}
}
