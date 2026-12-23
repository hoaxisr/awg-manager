package warpscout

import (
	"context"
	"errors"
	"slices"
	"strings"
	"testing"
	"time"
)

func protonConnected(t *testing.T) (*Service, *fakeProtonAPI, *fakeTunnels) {
	t.Helper()
	api := newFakeProtonAPI(t)
	s, _, tun, _ := newTestService(t)
	if _, err := s.ProtonConnect(context.Background(), ProtonConnectRequest{AcceptThirdParty: true}); err != nil {
		t.Fatal(err)
	}
	return s, api, tun
}

// Продление на ту же учётную запись — с Renew: без него Proton считает ключ занятым.
func TestProtonRefresh_RenewsSameKey(t *testing.T) {
	s, api, _ := protonConnected(t)
	before := s.d.Store.Proton().PublicKey
	if _, err := s.ProtonRefresh(context.Background(), ProtonIfaceRequest{}); err != nil {
		t.Fatalf("продление отклонено: %v", err)
	}
	if s.d.Store.Proton().PublicKey != before || api.sessions != 1 || len(api.certPEM) != 2 {
		t.Fatalf("продление сменило ключ или сессию: сессий=%d сертификатов=%d", api.sessions, len(api.certPEM))
	}
}

// Повторное подключение берёт новую учётную запись — ключ обязан быть новым.
func TestProtonConnect_AgainRegistersNewKey(t *testing.T) {
	s, api, _ := protonConnected(t)
	before := s.d.Store.Proton().PublicKey
	a, err := s.ProtonConnect(context.Background(), ProtonConnectRequest{AcceptThirdParty: true})
	if err != nil {
		t.Fatalf("новый ключ не зарегистрирован: %v", err)
	}
	if a.PublicKey == before || s.d.Store.Proton().PublicKey != a.PublicKey || api.sessions != 2 {
		t.Fatalf("ключ прежний=%v сессий=%d", a.PublicKey == before, api.sessions)
	}
}

// Refresh-токен одноразовый: новый сохраняется, даже если запрос после него не прошёл.
func TestProtonRefresh_KeepsRotatedTokenOnLaterFailure(t *testing.T) {
	s, api, _ := protonConnected(t)
	api.failNext["/vpn/v1/logicals"] = 1
	api.logicals = `{"Code":2000,"Error":"broken"}`
	if _, err := s.ProtonRefresh(context.Background(), ProtonIfaceRequest{}); err == nil {
		t.Fatal("ожидался отказ")
	}
	if got := s.d.Store.Proton().sec.RefreshToken; got != "rtR1" {
		t.Fatalf("использованный refresh-токен остался в хранилище: %q", got)
	}
}

// Обрыв связи при обновлении токена — не повод заводить новую учётную запись.
func TestProtonRefresh_NetworkFailureKeepsAccount(t *testing.T) {
	s, api, _ := protonConnected(t)
	before := s.d.Store.Proton().PublicKey
	api.failNext["/vpn/v1/certificate"] = 1
	api.downNext["/auth/v4/refresh"] = 5
	if _, err := s.ProtonRefresh(context.Background(), ProtonIfaceRequest{}); err == nil {
		t.Fatal("ожидалась ошибка связи")
	}
	if api.sessions != 1 || s.d.Store.Proton().PublicKey != before {
		t.Fatalf("на обрыв связи заведена новая учётная запись: сессий=%d", api.sessions)
	}
}

func protonProfile() Profile {
	return normalizeProfile(Profile{ID: "pp", Name: "ProtonVPN", Enabled: true, TargetMode: TargetNative, TargetID: "pv1", Provider: ProviderProton})
}

func addProtonTunnel(s *Service, tun *fakeTunnels) *TunnelRef {
	r := &TunnelRef{Mode: TargetNative, ID: "pv1", Name: "ProtonVPN", Iface: "nwg5", Endpoint: "203.0.113.10:51820",
		LocalPublicKey: s.d.Store.Proton().PublicKey, IsProton: true, Running: true}
	tun.refs[key(TargetNative, "pv1")] = r
	return r
}

// Неудачное продление не повторяется каждой проверкой: только по новой причине.
func TestProtonMaintain_RetriesOnReasonNotOnTimer(t *testing.T) {
	s, api, tun := protonConnected(t)
	addProtonTunnel(s, tun)
	at := time.Unix(protonFar-3600, 0) // срок продления прошёл, сертификат ещё действует
	s.d.Now = func() time.Time { return at }
	api.downNext["/vpn/v1/certificate"] = 1000
	up := true
	s.d.WAN = func(context.Context) (string, bool) { return "eth3", up }
	st, p := &watcherState{}, protonProfile()
	check := func() int {
		s.checkOnce(context.Background(), p, st)
		api.mu.Lock()
		defer api.mu.Unlock()
		return api.hits["/vpn/v1/certificate"]
	}
	first := check()
	if n := check(); n != first {
		t.Fatalf("повтор по таймеру: запросов %d → %d", first, n)
	}
	up = false
	check()
	up = true
	afterWAN := check()
	if afterWAN == first {
		t.Fatal("после возвращения интернета продление не повторено")
	}
	at = time.Unix(protonFar+1, 0) // сертификат истёк — новая причина
	if n := check(); n == afterWAN {
		t.Fatal("истечение сертификата не дало попытки продления")
	}
}

// moveKeys — SwapEndpoint подмены, который меняет и ключ туннеля.
func moveKeys(tun *fakeTunnels) {
	tun.onSwap = func(r *TunnelRef) {
		if pk := tun.swapOpts[len(tun.swapOpts)-1].PrivateKey; pk != "" {
			r.LocalPublicKey, _ = PublicKeyOf(pk)
		}
	}
}

// Смена ключа переводит на него живой туннель, сервер остаётся прежним.
func TestProtonConnect_MovesTunnelToNewKey(t *testing.T) {
	s, _, tun := protonConnected(t)
	moveKeys(tun)
	ref := addProtonTunnel(s, tun)
	a, err := s.ProtonConnect(context.Background(), ProtonConnectRequest{AcceptThirdParty: true})
	if err != nil {
		t.Fatalf("смена ключа при живом туннеле: %v", err)
	}
	if ref.LocalPublicKey != a.PublicKey {
		t.Fatal("туннель остался на прежнем ключе")
	}
	if ref.Endpoint != "203.0.113.10:51820" || tun.swapOpts[0].PeerPublicKey != testKey(1) {
		t.Fatalf("сервер туннеля сменился: %s", ref.Endpoint)
	}
	if k := s.d.Store.ProtonKeys(); len(k) != 1 || k[0] != a.PublicKey {
		t.Fatalf("прежний ключ не забыт: %v", k)
	}
}

// Proton отдаёт каждый раз другую часть серверов. Смена ключа не уводит туннель
// с сервера, которого нет в свежем списке; снятый с работы сервер меняется.
func TestProtonConnect_ServerMissingFromFreshList(t *testing.T) {
	const own = "203.0.113.10:51820"
	for name, tc := range map[string]struct {
		prep func(*Service, *fakeProtonAPI)
		keep bool
		name string
	}{
		"выпал при этой смене": {keep: true, name: "NL-FREE#1"},
		"выпал при обновлении списка": {keep: true, name: "NL-FREE#1", prep: func(s *Service, _ *fakeProtonAPI) {
			if _, err := s.ProtonRefresh(context.Background(), ProtonIfaceRequest{}); err != nil {
				t.Fatal(err)
			}
		}},
		"потерян прежней версией": {keep: true, name: own, prep: func(s *Service, _ *fakeProtonAPI) {
			a := s.d.Store.Proton()
			a.Servers = slices.DeleteFunc(a.Servers, func(p ProtonServer) bool { return p.Endpoint == own })
			if err := s.d.Store.SetProton(a); err != nil {
				t.Fatal(err)
			}
		}},
		"снят в одной записи, работает в другой": {keep: true, name: "NL-FREE#1", prep: func(_ *Service, api *fakeProtonAPI) {
			api.set(func() {
				api.logicals = strings.Replace(api.logicals, `"203.0.113.50"`, `"203.0.113.10"`, 1) // у неработающего DE-FREE#4
				api.logicals = strings.Replace(api.logicals, `"203.0.113.11"`, `"203.0.113.10"`, 1) // второй в NL-FREE#1, в список не попадает
			})
		}},
		"снят с работы": {prep: func(_ *Service, api *fakeProtonAPI) {
			api.set(func() {
				api.logicals = strings.Replace(api.logicals, `{"EntryIP":"203.0.113.77","X25519PublicKey":"`+testKey(1)+`","Status":1}`,
					`{"EntryIP":"203.0.113.10","X25519PublicKey":"`+testKey(1)+`","Status":0}`, 1)
			})
		}},
	} {
		t.Run(name, func(t *testing.T) {
			s, api, tun := protonConnected(t)
			moveKeys(tun)
			ref := addProtonTunnel(s, tun)
			ref.PeerPublicKey = testKey(1)
			api.set(func() { api.logicals = strings.ReplaceAll(api.logicals, "203.0.113.10", "203.0.113.77") })
			if tc.prep != nil {
				tc.prep(s, api)
			}
			a, err := s.ProtonConnect(context.Background(), ProtonConnectRequest{AcceptThirdParty: true})
			if err != nil {
				t.Fatal(err)
			}
			if ref.LocalPublicKey != a.PublicKey {
				t.Fatal("туннель остался на прежнем ключе")
			}
			if (ref.Endpoint == own) != tc.keep || tc.keep && tun.swapOpts[0].PeerPublicKey != testKey(1) {
				t.Fatalf("сервер туннеля: %s", ref.Endpoint)
			}
			if srv, _ := a.server(own); srv.Name != tc.name {
				t.Fatalf("в списке сервер назван %q", srv.Name)
			}
			delete(tun.refs, key(TargetNative, "pv1"))
			if a, err = s.ProtonRefresh(context.Background(), ProtonIfaceRequest{}); err != nil {
				t.Fatal(err)
			}
			if _, ok := a.server(own); ok {
				t.Fatal("сервер без туннеля остался в списке")
			}
		})
	}
}

// Переход со своих конфигов на Free: сервер из конфига бесплатному ключу не подходит.
func TestProtonConnect_CustomServerNotAdded(t *testing.T) {
	const custom = "198.51.100.7:51820"
	s, _, tun := protonConnected(t)
	moveKeys(tun)
	a := s.d.Store.Proton()
	a.Source, a.Servers = ProtonSourceCustom, []ProtonServer{{Name: "NL#7", Endpoint: custom, PublicKey: testKey(8)}}
	if err := s.d.Store.SetProton(a); err != nil {
		t.Fatal(err)
	}
	ref := addProtonTunnel(s, tun)
	ref.Endpoint, ref.PeerPublicKey = custom, testKey(8)
	a, err := s.ProtonConnect(context.Background(), ProtonConnectRequest{AcceptThirdParty: true})
	if err != nil {
		t.Fatal(err)
	}
	if _, ok := a.server(custom); ok || ref.Endpoint == custom {
		t.Fatalf("туннель остался на сервере своих конфигов: %s", ref.Endpoint)
	}
}

// Туннель ещё на ключе своих конфигов: их сервер в список Free не попадает.
func TestProtonRefresh_ForeignServerNotAdded(t *testing.T) {
	s, _, tun := protonConnected(t)
	ref := addProtonTunnel(s, tun)
	ref.Endpoint, ref.PeerPublicKey, ref.LocalPublicKey = "198.51.100.7:51820", testKey(8), testKey(7)
	a, err := s.ProtonRefresh(context.Background(), ProtonIfaceRequest{})
	if err != nil {
		t.Fatal(err)
	}
	if _, ok := a.server(ref.Endpoint); ok {
		t.Fatal("чужой сервер попал в список Free")
	}
}

// Туннель не дал сменить ключ: он остаётся туннелем Proton, а ключ получает со
// сменой сервера.
func TestProtonConnect_FailedMoveFinishedBySwitch(t *testing.T) {
	s, _, tun := protonConnected(t)
	moveKeys(tun)
	ref := addProtonTunnel(s, tun)
	old := ref.LocalPublicKey
	tun.swapErr = errors.New("туннель занят")
	_, err := s.ProtonConnect(context.Background(), ProtonConnectRequest{AcceptThirdParty: true})
	if err == nil || !strings.Contains(err.Error(), "ProtonVPN") || !strings.Contains(err.Error(), "переключите в нём сервер") {
		t.Fatalf("ошибка не говорит, что делать: %v", err)
	}
	if !slices.Contains(s.d.Store.ProtonKeys(), old) || s.d.Store.Proton().PublicKey == old {
		t.Fatalf("прежний ключ туннеля потерян: %v", s.d.Store.ProtonKeys())
	}
	tun.swapErr = nil
	if _, err := s.Apply(context.Background(), ApplyRequest{Action: "swap", Provider: ProviderProton, Mode: TargetNative, TargetID: "pv1", Endpoint: "203.0.113.20:51820"}); err != nil {
		t.Fatal(err)
	}
	if len(tun.swaps) != 1 {
		t.Fatalf("сервер и ключ меняются одной правкой туннеля, правок %d", len(tun.swaps))
	}
	if k := s.d.Store.ProtonKeys(); len(k) != 1 || ref.LocalPublicKey != k[0] {
		t.Fatalf("смена сервера не довела туннель до нового ключа: %v", k)
	}
}

// Туннель под замком: отказ до регистрации, прежний ключ остаётся рабочим.
func TestProtonConnect_LockedTunnelRefusedBeforeRegistration(t *testing.T) {
	s, api, tun := protonConnected(t)
	ref := addProtonTunnel(s, tun)
	ref.Protected, ref.ProtectReason = true, "замок на карточке"
	before := s.d.Store.Proton().PublicKey
	_, err := s.ProtonConnect(context.Background(), ProtonConnectRequest{AcceptThirdParty: true})
	if !errors.Is(err, ErrInvalidInput) || !strings.Contains(err.Error(), "замок") {
		t.Fatalf("отказ без причины: %v", err)
	}
	if api.sessions != 1 || s.d.Store.Proton().PublicKey != before {
		t.Fatal("учётная запись сменилась, хотя туннель перевести нельзя")
	}
}

// Свой конфиг поверх Free: туннель получает ключ из конфига.
func TestProtonImport_MovesTunnelToNewKey(t *testing.T) {
	s, _, tun := protonConnected(t)
	moveKeys(tun)
	ref := addProtonTunnel(s, tun)
	importTestConfs(t, s)
	if ref.LocalPublicKey != s.d.Store.Proton().PublicKey {
		t.Fatal("туннель остался на прежнем ключе")
	}
}

// Умершая сессия: проверка автопилота сама заводит новый ключ и переводит туннель.
func TestProtonMaintain_DeadSessionReplacesKeyAndTunnel(t *testing.T) {
	s, api, tun := protonConnected(t)
	moveKeys(tun)
	ref := addProtonTunnel(s, tun)
	old := ref.LocalPublicKey
	s.d.Now = func() time.Time { return time.Unix(protonFar-3600, 0) }
	api.expires = protonFar + 7*86400
	api.failNext["/vpn/v1/certificate"], api.failNext["/auth/v4/refresh"] = 1, 1
	s.checkOnce(context.Background(), protonProfile(), &watcherState{})
	if ref.LocalPublicKey == old || ref.LocalPublicKey != s.d.Store.Proton().PublicKey || api.sessions != 2 {
		t.Fatalf("туннель на прежнем ключе=%v сессий=%d", ref.LocalPublicKey == old, api.sessions)
	}
	if e := s.State().ProtonError; e != "" {
		t.Fatalf("удачная замена показана ошибкой: %s", e)
	}
}

// Без автопилота ключ продлевается по сроку; неудача видна в состоянии и
// снимается удачной попыткой.
func TestProtonRenewal_WithoutAutopilot(t *testing.T) {
	s, api, tun := protonConnected(t)
	addProtonTunnel(s, tun)
	ctx := context.Background()
	s.protonTick(ctx)
	if len(api.certPEM) != 1 {
		t.Fatal("продление раньше срока")
	}
	s.d.Now = func() time.Time { return time.Unix(protonFar-3600, 0) }
	api.expires = protonFar + 7*86400
	api.downNext["/vpn/v1/certificate"] = 1
	s.protonTick(ctx)
	if e := s.State().ProtonError; !strings.Contains(e, "выберите туннель WARP") {
		t.Fatalf("неудача продления не видна или без подсказки: %q", e)
	}
	s.protonRetry()
	s.protonTick(ctx)
	if len(api.certPEM) != 2 || !s.d.Store.Proton().CertExpires.After(time.Unix(protonFar, 0)) {
		t.Fatalf("ключ не продлён: сертификатов=%d", len(api.certPEM))
	}
	if e := s.State().ProtonError; e != "" {
		t.Fatalf("ошибка осталась после удачного продления: %s", e)
	}
}

// Истёкший ключ: перебор серверов бессмыслен, статус говорит, что делать.
func TestWatchdog_ExpiredProtonKeyIsNotServerProblem(t *testing.T) {
	s, api, tun := protonConnected(t)
	addProtonTunnel(s, tun)
	s.d.Now = func() time.Time { return time.Unix(protonFar+1, 0) }
	api.downNext["/vpn/v1/certificate"] = 1000
	s.d.Prober = &fakeProber{err: errors.New("timeout")}
	p := protonProfile()
	p.FailThreshold = 1
	s.checkOnce(context.Background(), p, &watcherState{})
	if len(tun.swaps) != 0 {
		t.Fatalf("с истёкшим ключом перебирались серверы: %v", tun.swaps)
	}
	s.mu.Lock()
	msg := s.watch["pp"].Message
	s.mu.Unlock()
	if !strings.Contains(msg, "Сменить ключ") {
		t.Fatalf("статус не говорит, что делать: %q", msg)
	}
}

// Туннель записи, которую не удалось расшифровать, переходит на новую.
func TestProtonConnect_AdoptsTunnelOfUnreadableAccount(t *testing.T) {
	s, _, tun := protonConnected(t)
	moveKeys(tun)
	ref := addProtonTunnel(s, tun)
	s.d.Store.mu.Lock()
	s.d.Store.proton = nil
	s.d.Store.mu.Unlock()
	a, err := s.ProtonConnect(context.Background(), ProtonConnectRequest{AcceptThirdParty: true})
	if err != nil || ref.LocalPublicKey != a.PublicKey {
		t.Fatalf("туннель нечитаемой записи не переведён: %v", err)
	}
}
