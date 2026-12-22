package warpscout

import (
	"context"
	"crypto/ed25519"
	"crypto/x509"
	"encoding/base64"
	"encoding/json"
	"encoding/pem"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
)

// fakeProtonAPI — подмена warp-api.cfd и API Proton.
type fakeProtonAPI struct {
	mu        sync.Mutex
	sessions  int
	sessBody  []string
	certPEM   []string
	certAuth  []string
	refreshes int
	// refreshCode — статус отказа refresh из failNext, 0 — 401, как у прочих.
	refreshCode int
	// onSession, onRefresh — до ответа сервиса сессий и на обновление токена.
	onSession, onRefresh func()
	onDown               func()         // перед обрывом из downNext
	failNext             map[string]int // путь → сколько раз ответить отказом
	downNext             map[string]int // путь → сколько раз оборвать соединение
	hits                 map[string]int
	owner                map[string]string // PEM ключа → uid учётной записи, на которую он зарегистрирован
	expires              int64             // срок следующих сертификатов
	logicals             string
}

// protonFar — срок сертификата, который за время теста не подходит.
const protonFar = 4102444800

func newFakeProtonAPI(t *testing.T) *fakeProtonAPI {
	t.Helper()
	f := &fakeProtonAPI{failNext: map[string]int{}, downNext: map[string]int{}, hits: map[string]int{}, owner: map[string]string{},
		expires: protonFar, logicals: `{"Code":1000,"LogicalServers":[
		{"Name":"NL-FREE#1","ExitCountry":"nl","City":"Amsterdam","Tier":0,"Status":1,"Load":50,"Servers":[
			{"EntryIP":"203.0.113.10","X25519PublicKey":"` + testKey(1) + `","Status":1},
			{"EntryIP":"203.0.113.11","X25519PublicKey":"` + testKey(9) + `","Status":1}]},
		{"Name":"JP-FREE#2","ExitCountry":"JP","Tier":0,"Status":1,"Load":20,"Servers":[
			{"EntryIP":"203.0.113.20","X25519PublicKey":"` + testKey(2) + `","Status":1}]},
		{"Name":"US-FREE#3","ExitCountry":"US","Tier":0,"Status":1,"Load":90,"Servers":[
			{"EntryIP":"203.0.113.30","X25519PublicKey":"` + testKey(3) + `","Status":1}]},
		{"Name":"CH#1","ExitCountry":"CH","Tier":2,"Status":1,"Servers":[
			{"EntryIP":"203.0.113.40","X25519PublicKey":"` + testKey(4) + `","Status":1}]},
		{"Name":"DE-FREE#4","ExitCountry":"DE","Tier":0,"Status":0,"Servers":[
			{"EntryIP":"203.0.113.50","X25519PublicKey":"` + testKey(5) + `","Status":1}]},
		{"Name":"FR-FREE#5","ExitCountry":"FR","Tier":0,"Status":1,"Servers":[
			{"EntryIP":"10.0.0.1","X25519PublicKey":"` + testKey(6) + `","Status":1}]}
	]}`}
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		f.mu.Lock()
		defer f.mu.Unlock()
		body, _ := io.ReadAll(r.Body)
		f.hits[r.URL.Path]++
		if n := f.downNext[r.URL.Path]; n > 0 {
			if f.onDown != nil {
				f.onDown()
			}
			f.downNext[r.URL.Path] = n - 1
			panic(http.ErrAbortHandler)
		}
		if n := f.failNext[r.URL.Path]; n > 0 {
			f.failNext[r.URL.Path] = n - 1
			code := http.StatusUnauthorized
			if r.URL.Path == "/auth/v4/refresh" && f.refreshCode != 0 {
				code = f.refreshCode
			}
			w.WriteHeader(code)
			_, _ = w.Write([]byte(`{"Code":401,"Error":"Invalid access token"}`))
			return
		}
		auth := r.Header.Get("x-pm-uid") + "|" + r.Header.Get("Authorization") + "|" + r.Header.Get("x-pm-appversion")
		switch r.URL.Path {
		case "/api/proton/session":
			if f.onSession != nil {
				f.onSession()
			}
			f.sessions++
			f.sessBody = append(f.sessBody, string(body))
			fmt.Fprintf(w, `{"ok":true,"session":{"uid":"uid%d","accessToken":"at%d","refreshToken":"rt%d","profile":{}}}`, f.sessions, f.sessions, f.sessions)
		case "/auth/v4/refresh":
			if f.onRefresh != nil {
				f.onRefresh()
			}
			f.refreshes++
			fmt.Fprintf(w, `{"Code":1000,"AccessToken":"atR%d","RefreshToken":"rtR%d"}`, f.refreshes, f.refreshes)
		case "/vpn/v1/certificate":
			var req struct {
				ClientPublicKey string
				Renew           bool
			}
			_ = json.Unmarshal(body, &req)
			// Ключ уже занят: чужой учётной записью или этой же, но без Renew
			// (код и поле — из открытых клиентов Proton: win-app
			// ResponseCodes.CLIENT_PUBLIC_KEY_CONFLICT, WebClients «Extend»).
			uid := r.Header.Get("x-pm-uid")
			if own, ok := f.owner[req.ClientPublicKey]; ok && (own != uid || !req.Renew) {
				w.WriteHeader(http.StatusConflict)
				_, _ = w.Write([]byte(`{"Code":2500,"Error":"ClientPublicKey fingerprint conflict, please regenerate a new key"}`))
				return
			}
			f.owner[req.ClientPublicKey] = uid
			f.certPEM = append(f.certPEM, req.ClientPublicKey)
			f.certAuth = append(f.certAuth, auth)
			fmt.Fprintf(w, `{"Code":1000,"ExpirationTime":%d,"RefreshTime":%d}`, f.expires, f.expires-86400)
		case "/vpn/v1/logicals":
			_, _ = w.Write([]byte(f.logicals))
		default:
			w.WriteHeader(http.StatusNotFound)
		}
	}))
	t.Cleanup(srv.Close)
	origAPI, origSess := protonAPIBase, protonSessionURL
	protonAPIBase, protonSessionURL = srv.URL, srv.URL+"/api/proton/session"
	t.Cleanup(func() { protonAPIBase, protonSessionURL = origAPI, origSess })
	return f
}

func testKey(b byte) string {
	k := make([]byte, 32)
	k[0] = b
	return base64.StdEncoding.EncodeToString(k)
}

func TestProtonKeys_WGKeyAndCertKeyFromOneSeed(t *testing.T) {
	seed := make([]byte, 32)
	seed[5] = 7
	priv, pub, certPEM, err := protonKeys(seed)
	if err != nil {
		t.Fatal(err)
	}
	if got, _ := PublicKeyOf(priv); got != pub {
		t.Fatalf("открытый ключ WG не соответствует закрытому: %s != %s", got, pub)
	}
	blk, _ := pem.Decode([]byte(certPEM))
	k, err := x509.ParsePKIXPublicKey(blk.Bytes)
	if err != nil {
		t.Fatal(err)
	}
	if !ed25519.NewKeyFromSeed(seed).Public().(ed25519.PublicKey).Equal(k) {
		t.Fatal("ключ сертификата не из того же seed")
	}
}

func TestParseProtonConf(t *testing.T) {
	priv, _, _ := GenerateKeyPair()
	conf := "[Interface]\n# Key for router\nPrivateKey = " + priv + "\nAddress = 10.2.0.2/32\nDNS = 10.2.0.1\n\n[Peer]\n# NL-FREE#149\nPublicKey = " + testKey(1) +
		"\nAllowedIPs = 0.0.0.0/0\nEndpoint = 169.150.218.137:51820\n"
	gotPriv, srv, err := parseProtonConf(conf)
	if err != nil {
		t.Fatal(err)
	}
	if gotPriv != priv || srv.Name != "NL-FREE#149" || srv.Country != "NL" || srv.Endpoint != "169.150.218.137:51820" || srv.PublicKey != testKey(1) {
		t.Fatalf("разбор: priv=%v srv=%+v", gotPriv == priv, srv)
	}
	for _, bad := range []string{
		strings.Replace(conf, "PrivateKey", "X", 1),
		strings.Replace(conf, "169.150.218.137:51820", "node.example:51820", 1),
		strings.Replace(conf, "PublicKey = "+testKey(1), "PublicKey = abc", 1),
	} {
		if _, _, err := parseProtonConf(bad); !errors.Is(err, ErrInvalidInput) {
			t.Fatalf("негодный конфиг принят: %v", err)
		}
	}
}

func TestProtonConnect_SessionFromServiceRestFromProton(t *testing.T) {
	api := newFakeProtonAPI(t)
	s, _, _, _ := newTestService(t)
	ctx := context.Background()
	if _, err := s.ProtonConnect(ctx, ProtonConnectRequest{}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("без согласия подключение должно отклоняться: %v", err)
	}
	if api.sessions != 0 {
		t.Fatal("без согласия сторонний сервис не должен вызываться")
	}
	a, err := s.ProtonConnect(ctx, ProtonConnectRequest{AcceptThirdParty: true})
	if err != nil {
		t.Fatal(err)
	}
	// Стороннему сервису — пустое тело, никаких ключей.
	if len(api.sessBody) != 1 || api.sessBody[0] != "{}" {
		t.Fatalf("тело запроса сессии: %q", api.sessBody)
	}
	// Сертификат — у Proton, с сессией и ключом из seed.
	seed, _ := base64.StdEncoding.DecodeString(s.d.Store.Proton().sec.Seed)
	_, wantPub, wantPEM, _ := protonKeys(seed)
	if len(api.certPEM) != 1 || api.certPEM[0] != wantPEM || api.certAuth[0] != "uid1|Bearer at1|"+protonAppVersion {
		t.Fatalf("сертификат: pem=%v auth=%q", len(api.certPEM) == 1 && api.certPEM[0] == wantPEM, api.certAuth)
	}
	if a.PublicKey != wantPub {
		t.Fatal("ключ записи не из seed")
	}
	// Только бесплатные, в работе, с публичным IPv4; один вход на логический сервер; по нагрузке.
	var names []string
	for _, srv := range a.Servers {
		names = append(names, srv.Name+"@"+srv.Endpoint)
	}
	if strings.Join(names, ",") != "JP-FREE#2@203.0.113.20:51820,NL-FREE#1@203.0.113.10:51820,US-FREE#3@203.0.113.30:51820" {
		t.Fatalf("серверы: %v", names)
	}
	if a.Servers[1].Country != "NL" {
		t.Fatalf("страна не нормализована: %+v", a.Servers[1])
	}
	// Запись переживает перезапуск, секреты расшифровываются.
	st2, err := NewStore(storeDir(s), plainCipher{})
	if err != nil || st2.Proton() == nil || st2.Proton().sec.Seed == "" || st2.Proton().PublicKey != a.PublicKey {
		t.Fatalf("перезагрузка записи: %v", err)
	}
}

func storeDir(s *Service) string {
	return strings.TrimSuffix(s.d.Store.path, "/"+FileName)
}

func TestProtonRefresh_ExpiredTokenRefreshedAtProton(t *testing.T) {
	api := newFakeProtonAPI(t)
	s, _, _, _ := newTestService(t)
	ctx := context.Background()
	if _, err := s.ProtonConnect(ctx, ProtonConnectRequest{AcceptThirdParty: true}); err != nil {
		t.Fatal(err)
	}
	api.failNext["/vpn/v1/certificate"] = 1
	if _, err := s.ProtonRefresh(ctx, ProtonIfaceRequest{}); err != nil {
		t.Fatal(err)
	}
	if api.refreshes != 1 || api.sessions != 1 || api.certAuth[len(api.certAuth)-1] != "uid1|Bearer atR1|"+protonAppVersion {
		t.Fatalf("продление: refresh=%d sessions=%d auth=%q", api.refreshes, api.sessions, api.certAuth)
	}
	if s.d.Store.Proton().sec.AccessToken != "atR1" {
		t.Fatal("продлённый токен не сохранён")
	}
	// Отказ и продления — новая сессия у стороннего сервиса и новый ключ:
	// прежний зарегистрирован на прежнюю учётную запись.
	before := s.d.Store.Proton().PublicKey
	api.failNext["/vpn/v1/certificate"] = 1
	api.failNext["/auth/v4/refresh"] = 1
	if _, err := s.ProtonRefresh(ctx, ProtonIfaceRequest{}); err != nil {
		t.Fatal(err)
	}
	if api.sessions != 2 || s.d.Store.Proton().PublicKey == before {
		t.Fatalf("ожидались новая сессия и новый ключ, sessions=%d", api.sessions)
	}
}

func importTestConfs(t *testing.T, s *Service) (priv string) {
	t.Helper()
	priv, _, _ = GenerateKeyPair()
	other, _, _ := GenerateKeyPair()
	conf := func(pk, name, key, ep string) string {
		return "[Interface]\nPrivateKey = " + pk + "\nAddress = 10.2.0.2/32\n[Peer]\n# " + name + "\nPublicKey = " + key + "\nEndpoint = " + ep + "\n"
	}
	if _, err := s.ProtonImport(context.Background(), ProtonImportRequest{Confs: []string{
		conf(priv, "NL-FREE#1", testKey(1), "203.0.113.10:51820"),
		conf(other, "JP-FREE#2", testKey(2), "203.0.113.20:51820"),
		conf(other, "US-FREE#3", testKey(3), "203.0.113.30:51820"),
	}}); err != nil {
		t.Fatal(err)
	}
	return priv
}

func TestApply_ProtonCreateAndSwap(t *testing.T) {
	s, _, tun, _ := newTestService(t)
	ctx := context.Background()
	priv := importTestConfs(t, s)
	pub := s.d.Store.Proton().PublicKey
	tun.onCreate = func(r *TunnelRef) { r.IsWarp, r.IsProton, r.LocalPublicKey = false, true, pub }

	res, err := s.Apply(ctx, ApplyRequest{Action: "create", Provider: ProviderProton, Mode: TargetNative,
		Endpoint: "203.0.113.20:51820", ViaID: "awg10", AddressV4: "10.9.9.9", EnableAutopilot: true})
	if err != nil {
		t.Fatal(err)
	}
	if res.ProfileID == "" {
		t.Fatal("автопилот туннеля Proton не включён")
	}
	if p := s.d.Store.Config().Profiles; p[len(p)-1].Provider != ProviderProton || len(p[len(p)-1].Filters.ExcludeColos) != 0 {
		t.Fatalf("профиль без provider: %+v", p[len(p)-1])
	}
	conf := tun.created[0]
	for _, want := range []string{"PrivateKey = " + priv, "Address = 10.2.0.2/32", "PublicKey = " + testKey(2), "Endpoint = 203.0.113.20:51820", "MTU = 1220"} {
		if !strings.Contains(conf, want) {
			t.Fatalf("в конфиге нет %q:\n%s", want, conf)
		}
	}
	if tun.createdOpts[0].ViaID != "awg10" {
		t.Fatalf("каскад через WARP не задан: %+v", tun.createdOpts[0])
	}
	// Второй туннель на том же ключе — отказ.
	if _, err := s.Apply(ctx, ApplyRequest{Action: "create", Provider: ProviderProton, Mode: TargetKernel, Endpoint: "203.0.113.30:51820"}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("второй туннель на ключе Proton создан: %v", err)
	}
	// Сервер не из списка — отказ.
	if _, err := s.Apply(ctx, ApplyRequest{Action: "swap", Provider: ProviderProton, Mode: TargetNative, TargetID: res.Tunnel.ID, Endpoint: "198.51.100.1:51820"}); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("сервер не из списка принят: %v", err)
	}
	// Смена сервера: endpoint и ключ сервера.
	if _, err := s.Apply(ctx, ApplyRequest{Action: "swap", Provider: ProviderProton, Mode: TargetNative, TargetID: res.Tunnel.ID, Endpoint: "203.0.113.30:51820"}); err != nil {
		t.Fatal(err)
	}
	if o := tun.swapOpts[0]; o.PeerPublicKey != testKey(3) || o.Protocol != "" || tun.swaps[0] != "203.0.113.30:51820" {
		t.Fatalf("смена сервера: %v %+v", tun.swaps, o)
	}
	// Туннель WARP сервером Proton не меняется.
	if _, err := s.Apply(ctx, ApplyRequest{Action: "swap", Provider: ProviderProton, Mode: TargetNative, TargetID: "awg10", Endpoint: "203.0.113.30:51820"}); !errors.Is(err, ErrNotProton) {
		t.Fatalf("сервер Proton поставлен в WARP: %v", err)
	}
	// Ключ в работе — удаление записи отклоняется.
	if err := s.ProtonDelete(ctx); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("запись удалена при живом туннеле: %v", err)
	}
}

// traceSeq — trace по очереди: nil-ошибка — успех.
type traceSeq struct {
	mu   sync.Mutex
	errs []error
}

func (p *traceSeq) Trace(context.Context, string) (TraceResult, error) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if len(p.errs) == 0 {
		return TraceResult{Loc: "JP", Warp: "off"}, nil
	}
	err := p.errs[0]
	p.errs = p.errs[1:]
	return TraceResult{Loc: "JP", Warp: "off"}, err
}

func TestWatchdog_ProtonSwapsToNextServer(t *testing.T) {
	s, _, tun, _ := newTestService(t)
	importTestConfs(t, s)
	tun.refs[key(TargetNative, "pv1")] = &TunnelRef{Mode: TargetNative, ID: "pv1", Name: "ProtonVPN", Iface: "nwg5",
		Endpoint: "203.0.113.10:51820", IsProton: true, Running: true}
	down := errors.New("timeout")
	// Проверка: провал. После первой смены — два провала (с повтором), после второй — успех.
	pr := &traceSeq{errs: []error{down, down, down}}
	s.d.Prober = pr
	p := normalizeProfile(Profile{ID: "pp", Name: "ProtonVPN", Enabled: true, TargetMode: TargetNative, TargetID: "pv1",
		Provider: ProviderProton, FailThreshold: 1, Filters: Filters{AllowedCountries: []string{"NL", "JP", "US"}}})
	st := &watcherState{}
	s.checkOnce(context.Background(), p, st)
	if strings.Join(tun.swaps, ",") != "203.0.113.20:51820,203.0.113.30:51820" {
		t.Fatalf("перебор серверов: %v", tun.swaps)
	}
	if tun.swapOpts[1].PeerPublicKey != testKey(3) {
		t.Fatalf("ключ сервера не сменён: %+v", tun.swapOpts[1])
	}
	h := s.d.Store.History()
	if len(h) != 1 || !h[0].OK || h[0].NewEndpoint != "203.0.113.30:51820" {
		t.Fatalf("история: %+v", h)
	}
	// warp=off у туннеля Proton — норма: следующая проверка без замены.
	pr.errs = nil
	s.checkOnce(context.Background(), p, st)
	if len(tun.swaps) != 2 {
		t.Fatalf("исправный туннель Proton заменён: %v", tun.swaps)
	}
}

// Адрес, который не отвечает, не валит запрос: берётся следующий адрес хоста.
func TestProtonDo_TriesNextAddress(t *testing.T) {
	newFakeProtonAPI(t)
	_, port, _ := strings.Cut(strings.TrimPrefix(protonAPIBase, "http://"), ":")
	protonAPIBase = "http://api.proton.test:" + port
	origLookup := protonLookup
	t.Cleanup(func() { protonLookup = origLookup })
	var asked []string
	protonLookup = func(_ context.Context, _, host string) ([]net.IP, error) {
		asked = append(asked, host)
		return []net.IP{net.ParseIP("127.0.0.2"), net.ParseIP("127.0.0.1")}, nil // первый не слушает
	}
	list, _, err := protonFetchServers(context.Background(), http.DefaultClient, &protonSecrets{})
	if err != nil || len(list) != 3 || len(asked) != 1 || asked[0] != "api.proton.test" {
		t.Fatalf("перебор адресов: err=%v servers=%d asked=%v", err, len(list), asked)
	}
}
