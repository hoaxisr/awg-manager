package warpscout

import (
	"context"
	"errors"
	"net/http"
	"strings"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/testutil"
)

func (f *fakeProtonAPI) count(path string) int {
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.hits[path]
}

func (f *fakeProtonAPI) set(fn func()) {
	f.mu.Lock()
	defer f.mu.Unlock()
	fn()
}

const (
	pathSession = "/api/proton/session"
	pathRefresh = "/auth/v4/refresh"
	pathCert    = "/vpn/v1/certificate"
)

// overdue — срок продления прошёл, а новые сертификаты — ещё на неделю.
func overdue(s *Service, api *fakeProtonAPI) {
	s.d.Now = func() time.Time { return time.Unix(protonFar-3600, 0) }
	api.set(func() { api.expires = protonFar + 7*86400 })
}

func tunnelKey(t *testing.T, tun *fakeTunnels) string {
	t.Helper()
	r, err := tun.Get(context.Background(), TargetNative, "pv1")
	if err != nil {
		t.Fatal(err)
	}
	return r.LocalPublicKey
}

// movePending — ключ сменён, а туннель был занят и остался на прежнем.
func movePending(t *testing.T) (*Service, *fakeProtonAPI, *fakeTunnels) {
	t.Helper()
	s, api, tun := protonConnected(t)
	moveKeys(tun)
	addProtonTunnel(s, tun)
	tun.swapErr = errors.New("туннель занят")
	if _, err := s.ProtonConnect(context.Background(), ProtonConnectRequest{AcceptThirdParty: true}); err == nil {
		t.Fatal("ожидался отказ занятого туннеля")
	}
	if st := s.State(); len(st.Proton.OldKeys) != 1 || !strings.Contains(st.ProtonMoveError, "туннель занят") {
		t.Fatalf("незаконченный перевод не виден: %q", st.ProtonMoveError)
	}
	tun.swapErr = nil
	return s, api, tun
}

func wantMoved(t *testing.T, s *Service, tun *fakeTunnels) {
	t.Helper()
	st := s.State()
	if tunnelKey(t, tun) != st.Proton.PublicKey || len(st.Proton.OldKeys) != 0 || st.ProtonMoveError != "" {
		t.Fatalf("перевод не доведён: старых ключей %d, ошибка %q", len(st.Proton.OldKeys), st.ProtonMoveError)
	}
}

func TestProtonMove_FinishedByCheck(t *testing.T) {
	s, _, tun := movePending(t)
	pr := &fakeProber{err: errors.New("timeout")}
	s.d.Prober = pr
	p := protonProfile()
	p.FailThreshold = 1
	st := &watcherState{}
	s.protonRetry()
	s.checkOnce(context.Background(), p, st)
	wantMoved(t, s, tun)
	// Рукопожатия с новым ключом ещё не было: проверка не судит и не меняет сервер.
	if len(tun.swaps) != 1 || st.fails != 0 {
		t.Fatalf("сразу после смены ключа сменён сервер: правок %d, сбоев %d", len(tun.swaps), st.fails)
	}
}

func TestProtonMove_FinishedAfterRestart(t *testing.T) {
	old := watchStartDelay
	watchStartDelay = time.Millisecond
	t.Cleanup(func() { watchStartDelay = old })
	s, _, tun := movePending(t)
	s2 := New(s.d)
	t.Cleanup(s2.Stop)
	s2.Start()
	testutil.WaitFor(t, func() bool { return !s2.protonMovePending() }, "перевод не доведён после перезапуска")
	wantMoved(t, s2, tun)
}

func TestProtonMove_FinishedByRenewal(t *testing.T) {
	s, api, tun := movePending(t)
	overdue(s, api)
	if _, err := s.ProtonRefresh(context.Background(), ProtonIfaceRequest{}); err != nil {
		t.Fatal(err)
	}
	wantMoved(t, s, tun)
}

// Туннель освободился — перевод продолжается, не дожидаясь часовой сверки.
func TestProtonMove_WokenByFreedTunnel(t *testing.T) {
	old := watchStartDelay
	watchStartDelay = time.Millisecond
	t.Cleanup(func() { watchStartDelay = old })
	s, _, tun := movePending(t)
	s.Start() // неудача помнится: сам по себе запуск цикла её не повторит
	s.ProtonTunnelFreed("pv1")
	testutil.WaitFor(t, func() bool { return !s.protonMovePending() }, "освобождение туннеля не продолжило перевод")
	wantMoved(t, s, tun)
}

// Закрытая вкладка после сохранения записи не обрывает перевод.
func TestProtonConnect_CancelAfterSaveStillMoves(t *testing.T) {
	s, _, tun := protonConnected(t)
	moveKeys(tun)
	addProtonTunnel(s, tun)
	ctx, cancel := context.WithCancel(context.Background())
	s.d.Store.testSaveHook = func() error { cancel(); return nil }
	s.d.Tunnels = ctxTunnels{tun}
	if _, err := s.ProtonConnect(ctx, ProtonConnectRequest{AcceptThirdParty: true}); err != nil {
		t.Fatalf("отмена запроса оборвала перевод: %v", err)
	}
	wantMoved(t, s, tun)
}

// ctxTunnels отказывает по отменённому контексту, как настоящие операции.
type ctxTunnels struct{ *fakeTunnels }

func (c ctxTunnels) SwapEndpoint(ctx context.Context, m TargetMode, id, ep string, o SwapOptions) error {
	if ctx.Err() != nil {
		return ctx.Err()
	}
	return c.fakeTunnels.SwapEndpoint(ctx, m, id, ep, o)
}

// Ключ в туннель записан, упал перезапуск: говорить «остался на прежнем» нельзя.
func TestProtonConnect_RestartFailureIsNotOldKey(t *testing.T) {
	s, _, tun := protonConnected(t)
	moveKeys(tun)
	addProtonTunnel(s, tun)
	tun.restartErr = errors.New("интерфейс не поднялся")
	_, err := s.ProtonConnect(context.Background(), ProtonConnectRequest{AcceptThirdParty: true})
	if err == nil || strings.Contains(err.Error(), "остался на прежнем") || !strings.Contains(err.Error(), "перезапустите") {
		t.Fatalf("неверный совет: %v", err)
	}
	wantMoved(t, s, tun)
}

// Прежнего сервера в списке нет: новый — из стран профиля автопилота.
func TestProtonMove_ServerFromProfileCountries(t *testing.T) {
	s, _, tun := protonConnected(t)
	moveKeys(tun)
	addProtonTunnel(s, tun).Endpoint = "203.0.113.99:51820"
	p := protonProfile()
	p.Filters.AllowedCountries = []string{"US"}
	cfg := s.d.Store.Config()
	cfg.Profiles = append(cfg.Profiles, p)
	if err := s.d.Store.SetConfig(cfg); err != nil {
		t.Fatal(err)
	}
	if _, err := s.ProtonConnect(context.Background(), ProtonConnectRequest{AcceptThirdParty: true}); err != nil {
		t.Fatal(err)
	}
	if len(tun.swaps) != 1 || tun.swaps[0] != "203.0.113.30:51820" {
		t.Fatalf("сервер не из разрешённой страны: %v", tun.swaps)
	}
}

// Мигание связи через туннель — не повод регистрировать запись за записью.
func TestProtonMaintain_FailedRegistrationWaitsForButton(t *testing.T) {
	s, api, tun := protonConnected(t)
	moveKeys(tun)
	addProtonTunnel(s, tun)
	overdue(s, api)
	api.set(func() { api.failNext[pathCert], api.failNext[pathRefresh] = 1000, 1000 })
	pr := &fakeProber{def: TraceResult{Loc: "NL"}}
	s.d.Prober = pr
	check := func(s *Service, n int) {
		st := &watcherState{}
		for i := range n {
			pr.mu.Lock()
			pr.err = nil
			if i%2 == 1 {
				pr.err = errors.New("timeout")
			}
			pr.mu.Unlock()
			s.protonRetry()
			s.checkOnce(context.Background(), protonProfile(), st)
		}
	}
	check(s, 10)
	if n := api.count(pathSession); n != 2 { // подключение и одна автоматическая попытка
		t.Fatalf("регистраций у стороннего сервиса: %d", n)
	}
	// Отметка переживает перезапуск.
	s2 := New(s.d)
	t.Cleanup(s2.Stop)
	check(s2, 2)
	if n := api.count(pathSession); n != 2 {
		t.Fatalf("после перезапуска регистрация повторена: %d", n)
	}
	if e := s2.State().ProtonError; !strings.Contains(e, "Сменить ключ") {
		t.Fatalf("карточка не говорит, что делать: %q", e)
	}
	api.set(func() { api.failNext = map[string]int{} })
	if _, err := s2.ProtonConnect(context.Background(), ProtonConnectRequest{AcceptThirdParty: true}); err != nil {
		t.Fatal(err)
	}
	wantMoved(t, s2, tun)
	if e := s2.State().ProtonError; e != "" {
		t.Fatalf("кнопка не сняла отметку: %q", e)
	}
}

// Диск не пишется: отметки в файле нет, но записи всё равно не плодятся.
func TestProtonMaintain_FailedRegistrationWithBrokenDisk(t *testing.T) {
	s, api, _ := protonConnected(t)
	overdue(s, api)
	api.set(func() { api.failNext[pathCert], api.failNext[pathRefresh] = 1, 1 })
	s.d.Store.testSaveHook = func() error { return errors.New("диск полон") }
	for range 3 {
		s.protonRetry()
		s.protonTick(context.Background())
		api.set(func() { api.failNext[pathCert], api.failNext[pathRefresh] = 1, 1 })
	}
	if n := api.count(pathSession); n != 2 {
		t.Fatalf("регистраций: %d", n)
	}
	if e := s.State().ProtonError; !strings.Contains(e, "диск полон") {
		t.Fatalf("причина не видна: %q", e)
	}
	// Кнопка возвращает и автоматику.
	s.d.Store.testSaveHook = nil
	api.set(func() { api.failNext = map[string]int{} })
	if _, err := s.ProtonConnect(context.Background(), ProtonConnectRequest{AcceptThirdParty: true}); err != nil {
		t.Fatal(err)
	}
	s.d.Now = func() time.Time { return time.Unix(protonFar+7*86400-3600, 0) }
	before := api.count(pathCert)
	if s.protonTick(context.Background()); api.count(pathCert) == before {
		t.Fatal("после смены ключа кнопкой автопродление так и стоит")
	}
}

// «Обновить» продлила прежний ключ — просьба сменить его снимается.
func TestProtonRefresh_ClearsNeedKey(t *testing.T) {
	s, _, _ := protonConnected(t)
	s.protonStopAuto(errors.New("сервис не ответил"))
	if s.d.Store.Proton().NeedKey == "" {
		t.Fatal("отметка не сохранена")
	}
	if _, err := s.ProtonRefresh(context.Background(), ProtonIfaceRequest{}); err != nil {
		t.Fatal(err)
	}
	if e := s.State().ProtonError; e != "" {
		t.Fatalf("удачное продление не сняло отметку: %q", e)
	}
}

// Замок на туннеле — отказ до регистрации: снимут замок, и новый ключ
// зарегистрируется сам.
func TestProtonMaintain_LockedTunnelDoesNotStopAuto(t *testing.T) {
	s, api, tun := protonConnected(t)
	moveKeys(tun)
	ref := addProtonTunnel(s, tun)
	overdue(s, api)
	ref.Protected, ref.ProtectReason = true, "замок"
	api.set(func() { api.failNext[pathCert], api.failNext[pathRefresh] = 1, 1 })
	s.protonTick(context.Background())
	if a := s.d.Store.Proton(); a.NeedKey != "" || api.count(pathSession) != 1 {
		t.Fatalf("замок остановил автоматику: %q", a.NeedKey)
	}
	ref.Protected = false
	api.set(func() { api.failNext[pathCert], api.failNext[pathRefresh] = 1, 1 })
	s.protonRetry()
	s.protonTick(context.Background())
	wantMoved(t, s, tun)
	if n := api.count(pathSession); n != 2 {
		t.Fatalf("регистраций: %d", n)
	}
}

// Мёртвая сессия — только 400, 401, 422 на refresh; остальное значит «позже».
func TestProtonRefresh_WhichStatusKillsSession(t *testing.T) {
	for code, dead := range map[int]bool{
		http.StatusBadRequest: true, http.StatusUnauthorized: true, http.StatusUnprocessableEntity: true,
		http.StatusForbidden: false, http.StatusConflict: false, http.StatusTooManyRequests: false,
		http.StatusInternalServerError: false, http.StatusServiceUnavailable: false,
	} {
		s, api, _ := protonConnected(t)
		api.set(func() { api.failNext[pathCert], api.failNext[pathRefresh], api.refreshCode = 1, 1, code })
		_, err := s.ProtonRefresh(context.Background(), ProtonIfaceRequest{})
		if got := api.count(pathSession) == 2; got != dead || (err == nil) != dead {
			t.Errorf("%d: новая учётная запись=%v, ожидалось %v (%v)", code, got, dead, err)
		}
	}
}

// Proton считает ключ чужим (2500) — продлевать нечего, нужен новый.
func TestProtonRefresh_KeyConflictRegistersNewKey(t *testing.T) {
	s, api, _ := protonConnected(t)
	before := s.d.Store.Proton().PublicKey
	api.set(func() {
		for k := range api.owner {
			api.owner[k] = "чужой"
		}
	})
	a, err := s.ProtonRefresh(context.Background(), ProtonIfaceRequest{})
	if err != nil || a.PublicKey == before || api.count(pathSession) != 2 {
		t.Fatalf("новый ключ не зарегистрирован: %v", err)
	}
}

// Смена сервера идёт под замком записи: иначе вернула бы туннелю прежний ключ.
func TestProtonSwitch_HoldsAccountLock(t *testing.T) {
	s, _, tun := protonConnected(t)
	addProtonTunnel(s, tun)
	free := false
	tun.onSwap = func(*TunnelRef) {
		if s.protonMu.TryLock() {
			free = true
			s.protonMu.Unlock()
		}
	}
	if _, err := s.protonSwitch(context.Background(), TargetNative, "pv1", "203.0.113.20:51820"); err != nil {
		t.Fatal(err)
	}
	if len(tun.swaps) != 1 || free {
		t.Fatalf("смена сервера без замка: правок %d", len(tun.swaps))
	}
}

func TestProtonSwitch_RefusedOnExpiredKey(t *testing.T) {
	s, _, tun := protonConnected(t)
	addProtonTunnel(s, tun)
	swap := ApplyRequest{Action: "swap", Provider: ProviderProton, Mode: TargetNative, TargetID: "pv1", Endpoint: "203.0.113.20:51820"}
	s.d.Now = func() time.Time { return time.Unix(protonFar+1, 0) }
	_, err := s.Apply(context.Background(), swap)
	if !errors.Is(err, ErrInvalidInput) || !strings.Contains(err.Error(), "Сменить ключ") || len(tun.swaps) != 0 {
		t.Fatalf("сервер сменён на истёкшем ключе: правок %d, %v", len(tun.swaps), err)
	}
	s.d.Now = func() time.Time { return time.Unix(protonFar-1, 0) }
	if _, err := s.Apply(context.Background(), swap); err != nil || len(tun.swaps) != 1 {
		t.Fatalf("действующий ключ: правок %d, %v", len(tun.swaps), err)
	}
}

func TestProtonCreate_RefusedOnExpiredKey(t *testing.T) {
	s, _, tun := protonConnected(t)
	s.d.Now = func() time.Time { return time.Unix(protonFar+1, 0) }
	_, err := s.Apply(context.Background(), ApplyRequest{Action: "create", Provider: ProviderProton, Mode: TargetNative, Endpoint: "203.0.113.20:51820"})
	if !errors.Is(err, ErrInvalidInput) || !strings.Contains(err.Error(), "Сменить ключ") || len(tun.created) != 0 {
		t.Fatalf("туннель на истёкшем ключе: создано %d, %v", len(tun.created), err)
	}
}

// Туннель выключали и включили — неудачное продление пробуется снова.
func TestProtonMaintain_RetriesAfterTunnelToggle(t *testing.T) {
	s, api, tun := protonConnected(t)
	ref := addProtonTunnel(s, tun)
	overdue(s, api)
	api.set(func() { api.downNext[pathCert] = 1000 })
	check := func() int {
		s.checkOnce(context.Background(), protonProfile(), &watcherState{})
		return api.count(pathCert)
	}
	first := check()
	ref.Running = false
	check()
	ref.Running = true
	if check() == first {
		t.Fatal("после включения туннеля продление не повторено")
	}
}

// Start следит за сроком ключа; интернет вернулся — повтор сразу, а не через час.
func TestProtonRenewal_StartedAndWokenByWAN(t *testing.T) {
	old := watchStartDelay
	watchStartDelay = time.Millisecond
	t.Cleanup(func() { watchStartDelay = old })
	s, api, _ := protonConnected(t)
	overdue(s, api)
	api.set(func() { api.downNext[pathCert] = 1000 })
	s.Start()
	failed := func() bool { return s.State().ProtonError != "" }
	testutil.WaitFor(t, failed, "Start не запустил продление")
	api.set(func() { api.downNext[pathCert] = 0 })
	s.ProtonWANChanged()
	testutil.WaitFor(t, func() bool { return !failed() && s.d.Store.Proton().CertExpires.Unix() > protonFar },
		"возвращение интернета не дало повтора")
}

// Повтор — по подъёму туннеля, через который шло продление, и только его.
func TestProtonRenewal_WokenByRouteUp(t *testing.T) {
	s, api, tun := protonConnected(t)
	addProtonTunnel(s, tun).ViaIface = "nwg1"
	overdue(s, api)
	asked := 0
	up := func(name string) bool {
		s.ProtonRouteUp(func() string { asked++; return name })
		select {
		case <-s.protonWake:
			return true
		default:
			return false
		}
	}
	if up("nwg1") || asked != 0 {
		t.Fatal("без неудачи будить незачем")
	}
	api.set(func() { api.downNext[pathCert] = 1000 })
	s.protonTick(context.Background())
	n := api.count(pathCert)
	if up("nwg7") {
		t.Fatal("разбудил посторонний интерфейс")
	}
	if s.protonTick(context.Background()); api.count(pathCert) != n {
		t.Fatal("часовая сверка повторила ту же неудачу")
	}
	if !up("nwg1") {
		t.Fatal("подъём маршрута не разбудил продление")
	}
	if s.protonTick(context.Background()); api.count(pathCert) == n {
		t.Fatal("после подъёма маршрута продление не повторено")
	}
}

// Запись не сохранилась: в памяти и в туннеле остаётся прежний ключ.
func TestProtonConnect_SaveFailureKeepsOldKey(t *testing.T) {
	s, _, tun := protonConnected(t)
	moveKeys(tun)
	addProtonTunnel(s, tun)
	before := s.d.Store.Proton().PublicKey
	s.d.Store.testSaveHook = func() error { return errors.New("диск полон") }
	if _, err := s.ProtonConnect(context.Background(), ProtonConnectRequest{AcceptThirdParty: true}); err == nil || !strings.Contains(err.Error(), "диск полон") {
		t.Fatalf("отказ записи проглочен: %v", err)
	}
	if err := s.d.Store.SetProton(nil); err == nil {
		t.Fatal("удаление без записи на диск прошло")
	}
	if a := s.d.Store.Proton(); a == nil || a.PublicKey != before || tunnelKey(t, tun) != before {
		t.Fatal("память разошлась с диском")
	}
	s.d.Store.mu.Lock()
	onDisk := s.d.Store.state.Proton
	s.d.Store.mu.Unlock()
	if onDisk == nil || onDisk.PublicKey != before {
		t.Fatal("следующее сохранение запишет непринятую запись")
	}
}

// Смена сервера довела перевод, а запись не сохранилась — ошибка не глотается.
func TestProtonSwitch_ReportsSaveFailure(t *testing.T) {
	s, _, tun := movePending(t)
	s.d.Store.testSaveHook = func() error { return errors.New("диск полон") }
	_, err := s.Apply(context.Background(), ApplyRequest{Action: "swap", Provider: ProviderProton, Mode: TargetNative, TargetID: "pv1", Endpoint: "203.0.113.20:51820"})
	if err == nil || !strings.Contains(err.Error(), "диск полон") {
		t.Fatalf("ошибка сохранения проглочена: %v", err)
	}
	if len(tun.swaps) != 1 || !s.protonMovePending() {
		t.Fatalf("правок %d, перевод ещё не записан=%v", len(tun.swaps), s.protonMovePending())
	}
}

// Ключ сменили, пока шёл trace: его итог относится к прежнему ключу.
func TestWatchdog_IgnoresTraceAcrossRekey(t *testing.T) {
	s, _, tun := protonConnected(t)
	moveKeys(tun)
	addProtonTunnel(s, tun)
	s.d.Prober = proberFunc(func() (TraceResult, error) {
		if _, err := s.ProtonConnect(context.Background(), ProtonConnectRequest{AcceptThirdParty: true}); err != nil {
			t.Error(err)
		}
		return TraceResult{}, errors.New("timeout")
	})
	p := protonProfile()
	p.FailThreshold = 1
	st := &watcherState{}
	s.checkOnce(context.Background(), p, st)
	if st.fails != 0 || len(tun.swaps) != 1 {
		t.Fatalf("сбой прежнего ключа засчитан новому: сбоев %d, правок %d", st.fails, len(tun.swaps))
	}
}

type proberFunc func() (TraceResult, error)

func (f proberFunc) Trace(context.Context, string) (TraceResult, error) { return f() }

// Часы роутера впереди больше чем на неделю: продлённый ключ «уже истёк».
func TestProtonMaintain_ClockAheadRenewsOnce(t *testing.T) {
	s, api, tun := protonConnected(t)
	addProtonTunnel(s, tun)
	at := time.Unix(protonFar+30*86400, 0)
	s.d.Now = func() time.Time { return at }
	before := api.count(pathCert)
	for range 4 {
		s.checkOnce(context.Background(), protonProfile(), &watcherState{})
	}
	if n := api.count(pathCert) - before; n != 1 {
		t.Fatalf("продлений %d вместо одного", n)
	}
	if e := s.State().ProtonError; !strings.Contains(e, "время роутера") {
		t.Fatalf("причина не названа: %q", e)
	}
	at = time.Unix(protonFar-10*86400, 0)
	if e := s.State().ProtonError; e != "" {
		t.Fatalf("время исправлено, а совет остался: %q", e)
	}
}
