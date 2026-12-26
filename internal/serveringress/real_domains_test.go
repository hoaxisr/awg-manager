package serveringress

import (
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/cdndispatcher"
	"github.com/hoaxisr/awg-manager/internal/testutil"
	"github.com/hoaxisr/awg-manager/internal/tgwebproxy"
	"github.com/hoaxisr/awg-manager/internal/vlessserver"
	"github.com/hoaxisr/awg-manager/internal/xhttpserver"
)

// realIngress — координатор с настоящими Telegram-прокси, VLESS и диспетчером.
// Процесс VLESS не запускается: вместо него — тестовый крючок.
type realIngress struct {
	*Coordinator
	t     *testing.T
	dir   string
	tg    *tgwebproxy.Service
	vless *vlessserver.Service
	disp  *cdndispatcher.Dispatcher
}

func newRealIngress(t *testing.T) *realIngress {
	t.Helper()
	return openRealIngress(t, t.TempDir())
}

func openRealIngress(t *testing.T, dir string) *realIngress {
	t.Helper()
	r := &realIngress{t: t, dir: dir, tg: tgwebproxy.New(dir, nil), vless: vlessserver.New(dir, nil)}
	r.tg.SetRuntimeDCProbeForTest(func(string) bool { return true })
	r.vless.SetTestRuntimeHook(func(xhttpserver.Config) error { return nil })
	r.disp = cdndispatcher.NewWithDataDir(dir, cdndispatcher.Config{ListenAddr: fmt.Sprintf(":%d", testutil.FreePort(t))})
	r.Coordinator = New(dir, r.vless, r.disp, r.tg)
	t.Cleanup(func() {
		_ = r.disp.Stop()
		_ = r.tg.Close()
	})
	return r
}

// restartDaemon поднимает службы заново на том же каталоге, как запуск панели.
func (r *realIngress) restartDaemon() {
	r.t.Helper()
	r.must(r.disp.Stop())
	r.must(r.tg.Close())
	*r = *openRealIngress(r.t, r.dir)
	r.must(r.HydrateDispatcherRoutes(r.t.Context()))
	_, err := StartIngressIfSafe(r.t.Context(), false, "", false, "", false, "",
		r.vless.GetConfig().Enabled, r.vless, r.tg.GetConfig().Enabled, r.tg, r.disp)
	r.must(err)
}

// wantOpen сверяет, что отвечает снаружи: "a:t v:" — у a.example.com открыт
// Telegram, v.example.com закрыт.
func (r *realIngress) wantOpen(step, want string) {
	r.t.Helper()
	var got []string
	for _, f := range strings.Fields(want) {
		host, _, _ := strings.Cut(f, ":")
		open := host + ":"
		for _, probe := range [][2]string{{"/cdn-bridge/x", "v"}, {"/api/x", "t"}} {
			rec := httptest.NewRecorder()
			r.disp.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "http://"+host+".example.com"+probe[0], nil))
			if r.disp.IsRunning() && rec.Header().Get("X-CDN-Route") != "" {
				open += probe[1]
			}
		}
		got = append(got, open)
	}
	if s := strings.Join(got, " "); s != want {
		r.t.Errorf("%s: открыто %q, ждали %q", step, s, want)
	}
}

// wantRecords сверяет, что показывает карточка: + запись включена, - выключена.
func (r *realIngress) wantRecords(step, want string) {
	r.t.Helper()
	var got []string
	for _, rule := range r.disp.GetConfig().Routes {
		mark := "-"
		if rule.Enabled {
			mark = "+"
		}
		got = append(got, strings.TrimSuffix(rule.Domain, ".example.com")+mark)
	}
	slices.Sort(got)
	if s := strings.Join(got, " "); s != want {
		r.t.Errorf("%s: в карточке %q, ждали %q", step, s, want)
	}
}

// closeInCard закрывает домен в карточке: снимает отметки, удаляет запись или
// выключает её переключателем.
func (r *realIngress) closeInCard(how string, hosts ...string) {
	r.t.Helper()
	r.saveCard(func(cfg *cdndispatcher.Config) {
		for _, host := range hosts {
			i := routeIndex(cfg.Routes, host+".example.com")
			switch how {
			case "отметка":
				cfg.Routes[i].RouteXray, cfg.Routes[i].RouteTelegram = false, false
			case "удаление":
				cfg.Routes = slices.Delete(cfg.Routes, i, i+1)
			case "переключатель":
				cfg.Routes[i].Enabled = false
			}
		}
	})
}

func (r *realIngress) startVless(on bool) {
	r.t.Helper()
	r.must(r.SetXrayEnabled(r.t.Context(), on))
}

// vlessInputs задаёт входы VLESS, как их пишет форма.
func (r *realIngress) vlessInputs(eps ...vlessserver.EndpointConfig) {
	r.t.Helper()
	cfg := r.vless.GetConfig()
	cfg.Endpoints = eps
	r.must(r.ApplyXrayConfig(r.t.Context(), cfg))
}

func (r *realIngress) wizardVless(domain string) {
	r.t.Helper()
	r.must(r.ExecuteIngressTransaction(r.t.Context(), IngressTransactionParams{ServerKind: "xray",
		Xray: &IngressXrayCandidate{Enabled: true, PublicDomain: domain, PreserveTransport: true}}))
}

func (r *realIngress) must(err error) {
	r.t.Helper()
	if err != nil {
		r.t.Fatal(err)
	}
}

func (r *realIngress) startTg(on bool) {
	r.t.Helper()
	r.must(r.SetTelegramEnabled(r.t.Context(), on))
}

// startTgWithoutDomain запускает прокси, у которого включённых доменов нет.
// Выключенная запись задаёт порт: стандартный бывает занят тестом другого пакета.
func (r *realIngress) startTgWithoutDomain() {
	r.t.Helper()
	cfg := r.tg.GetInternalConfig()
	cfg.Scenario, cfg.ListenPort = tgwebproxy.ScenarioCDNHTTP, testutil.FreePort(r.t)
	cfg.Backend = fmt.Sprintf("127.0.0.1:%d", testutil.FreePort(r.t))
	ep := r.ep("")
	ep.ID, ep.Enabled = "off", false
	cfg.Endpoints = []tgwebproxy.WebProxyEndpoint{ep}
	r.must(r.tg.UpdateConfig(cfg))
	r.startTg(true)
}

// saveTg сохраняет домены, как форма: public_hostname — только первый.
func (r *realIngress) saveTg(eps ...tgwebproxy.WebProxyEndpoint) error {
	cfg := r.tg.GetInternalConfig()
	cfg.Scenario, cfg.PublicHostname, cfg.Endpoints = tgwebproxy.ScenarioCDNHTTP, eps[0].Hostname, eps
	if cfg.Backend == tgwebproxy.DefaultBackend {
		cfg.Backend = fmt.Sprintf("127.0.0.1:%d", testutil.FreePort(r.t))
		cfg.ListenPort = testutil.FreePort(r.t)
	}
	return r.UpdateTelegramConfig(&cfg, 0, func() error { return r.tg.UpdateConfig(cfg) })
}

// saveVless сохраняет VLESS без списка входов.
func (r *realIngress) saveVless(enabled bool, domain string) {
	r.t.Helper()
	cfg := r.vless.GetConfig()
	cfg.Enabled, cfg.PublicDomain, cfg.Endpoints = enabled, domain, nil
	if cfg.ListenPort == 0 || cfg.ListenPort == 9008 {
		cfg.ListenPort = testutil.FreePort(r.t)
	}
	cfg.DispatcherPort = extractDispatcherPort(r.disp.GetConfig())
	cfg.Clients = []vlessserver.Client{{ID: "11111111-2222-3333-4444-555555555555", Remark: "c", Enabled: true}}
	r.must(r.ApplyXrayConfig(r.t.Context(), cfg))
}

// saveCard сохраняет карточку диспетчера, поправленную edit.
func (r *realIngress) saveCard(edit func(*cdndispatcher.Config)) {
	r.t.Helper()
	cfg := r.disp.GetConfig()
	cfg.Routes = slices.Clone(cfg.Routes)
	edit(&cfg)
	warning, err := r.ApplyDispatcherConfig(r.t.Context(), cfg, r.disp.GetConfig().Routes)
	if err != nil || warning != "" {
		r.t.Fatalf("карточка диспетчера: %q, %v", warning, err)
	}
}

func (r *realIngress) wizard(c IngressTelegramCandidate) error {
	c.Enabled, c.Scenario = true, tgwebproxy.ScenarioCDNHTTP
	return r.ExecuteIngressTransaction(r.t.Context(), IngressTransactionParams{ServerKind: "tgwebproxy", Telegram: &c})
}

// routes — включённые маршруты: домен и службы за ним.
func (r *realIngress) routes() string {
	var out []string
	for _, rule := range r.disp.GetConfig().Routes {
		if !rule.Enabled {
			continue
		}
		s := rule.Domain + ":"
		if rule.RouteXray {
			s += "v"
		}
		if rule.RouteTelegram {
			s += "t"
		}
		out = append(out, s)
	}
	slices.Sort(out)
	return strings.Join(out, " ")
}

func (r *realIngress) wantRoutes(step, want string) {
	r.t.Helper()
	if got := r.routes(); got != want {
		r.t.Errorf("%s: маршруты %q, ждали %q", step, got, want)
	}
}

func (r *realIngress) ep(host string) tgwebproxy.WebProxyEndpoint {
	return tgwebproxy.WebProxyEndpoint{ID: host, Hostname: host, ListenPort: testutil.FreePort(r.t), AdminPort: testutil.FreePort(r.t),
		Preset: tgwebproxy.PresetCDNStatic, IsCDN: true, CarrierMode: "https-lanes", Enabled: true}
}

// Мастер меняет режим только названного домена, а выключенный — включает.
// Правка: писать режим в первую запись; не включать запись.
func TestWizard_ModeOfNamedDomain(t *testing.T) {
	t.Parallel()
	direct := false
	mode := IngressTelegramCandidate{PublicHostname: "B.example.com", NetworkPreset: tgwebproxy.PresetStaticIP, CarrierMode: "websocket-lanes", IsCDN: &direct}
	for _, enabled := range []bool{true, false} {
		r := newRealIngress(t)
		a, b := r.ep("a.example.com"), r.ep("b.example.com")
		b.Enabled = enabled
		r.must(r.saveTg(a, b))
		r.startTg(true)
		was := r.tg.GetInternalConfig()
		r.must(r.wizard(mode))
		cfg := r.tg.GetInternalConfig()
		if cfg.NetworkPreset != was.NetworkPreset || cfg.CarrierMode != was.CarrierMode {
			t.Errorf("включён %v: общий режим сменился: %s %s", enabled, cfg.NetworkPreset, cfg.CarrierMode)
		}
		eps := cfg.Endpoints
		if len(eps) != 2 || eps[0] != a {
			t.Fatalf("включён %v: первый домен изменён: %+v", enabled, eps)
		}
		if b := eps[1]; b.Preset != tgwebproxy.PresetStaticIP || b.CarrierMode != "websocket-lanes" || b.IsCDN || !b.Enabled {
			t.Errorf("включён %v: второй домен: %+v", enabled, b)
		}
		r.wantRoutes("после мастера", "a.example.com:t b.example.com:t")
	}
}

// Мастер на домене, чьи пути Telegram ведут на чужой адрес, отказывает до записи.
// Правка: убрать проверку из ExecuteIngressTransaction.
func TestWizard_ForeignTarget(t *testing.T) {
	t.Parallel()
	r := newRealIngress(t)
	r.must(r.saveTg(r.ep("a.example.com")))
	r.startTg(true)
	r.saveCard(func(cfg *cdndispatcher.Config) {
		cfg.Routes = append(cfg.Routes, cdndispatcher.CDNRouteRule{ID: "f", Domain: "f.example.com", TelegramTarget: "http://127.0.0.1:9099"})
	})
	err := r.wizard(IngressTelegramCandidate{PublicHostname: "a.example.com,f.example.com"})
	if !errors.Is(err, ErrDomainTaken) || !strings.Contains(err.Error(), "http://127.0.0.1:9099") {
		t.Errorf("ошибка мастера: %v", err)
	}
	if eps := r.tg.GetInternalConfig().Endpoints; len(eps) != 1 {
		t.Errorf("после отказа записано: %+v", eps)
	}
	r.wantRoutes("после отказа", "a.example.com:t")
}

// Путь VLESS среди путей Telegram мешает мастеру, если VLESS остаётся на нём.
// Правка: сверять с путём из диспетчера и тогда, когда VLESS меняет та же транзакция.
func TestWizard_VlessOnTelegramPath(t *testing.T) {
	t.Parallel()
	r := newRealIngress(t)
	r.saveVless(true, "v.example.com")
	cfg := r.vless.GetConfig()
	cfg.Path = "/api/x"
	r.must(r.ApplyXrayConfig(t.Context(), cfg))
	r.must(r.saveTg(r.ep("a.example.com")))
	run := func(xray *IngressXrayCandidate) error {
		return r.ExecuteIngressTransaction(t.Context(), IngressTransactionParams{ServerKind: "tgwebproxy", Xray: xray,
			Telegram: &IngressTelegramCandidate{Enabled: true, PublicHostname: "v.example.com"}})
	}
	for _, xray := range []*IngressXrayCandidate{nil, {Enabled: true, PreserveTransport: true}} {
		if err := run(xray); !errors.Is(err, ErrDomainTaken) || !strings.Contains(err.Error(), "/api/x") {
			t.Errorf("VLESS остаётся на пути Telegram: %v", err)
		}
	}
	if err := run(&IngressXrayCandidate{PreserveTransport: true}); err != nil {
		t.Errorf("мастер выключает VLESS: %v", err)
	}
	r.wantRoutes("после мастера", "v.example.com:t")
}

// Маршруты сняла остановка службы, а не карточка: сохранение карточки без правки
// маршрутов домены не отнимает. Рядом с работающим VLESS остановка маршруты
// оставляет — там снял пользователь, и маршрут не возвращается.
// Правка: собирать списки доменов только из присланных маршрутов; дополнять их,
// не глядя на прежние маршруты.
func TestDispatcherCard_WhileServicesStopped(t *testing.T) {
	t.Parallel()
	r := newRealIngress(t)
	r.must(r.saveTg(r.ep("a.example.com"), r.ep("b.example.com")))
	r.startTg(true)
	r.startTg(false)
	r.saveCard(func(cfg *cdndispatcher.Config) { cfg.DefaultAction = "reject" })
	r.startTg(true)
	r.wantRoutes("Telegram", "a.example.com:t b.example.com:t")
	r.startTg(false)

	r = newRealIngress(t)
	r.saveVless(true, "v.example.com,w.example.com")
	r.wantRoutes("VLESS работает", "v.example.com:v w.example.com:v")
	r.must(r.SetXrayEnabled(t.Context(), false))
	r.saveCard(func(cfg *cdndispatcher.Config) { cfg.DefaultAction = "reject" })
	r.must(r.SetXrayEnabled(t.Context(), true))
	r.wantRoutes("VLESS", "v.example.com:v w.example.com:v")

	r.must(r.saveTg(r.ep("a.example.com"), r.ep("b.example.com")))
	r.startTg(true)
	r.startTg(false)
	r.saveCard(func(cfg *cdndispatcher.Config) {
		i := routeIndex(cfg.Routes, "b.example.com")
		cfg.Routes[i].RouteTelegram, cfg.Routes[i].Enabled = false, false
	})
	r.startTg(true)
	r.wantRoutes("снят в карточке", "a.example.com:t v.example.com:v w.example.com:v")
}

// VLESS остаётся без домена, пока Telegram стоит: домены Telegram при нём, и
// маршрут не достаётся прежнему домену VLESS.
// Правка: в topologyForXrayConfig обнулять TgPublicHostname всегда; только при
// совпадении с доменом VLESS.
func TestVlessDomainCleared_TelegramStopped(t *testing.T) {
	t.Parallel()
	for vless, tc := range map[string]struct{ public, routes string }{
		"v.example.com": {"a.example.com,b.example.com", "a.example.com:t b.example.com:t v.example.com:v"},
		"a.example.com": {"a.example.com", "a.example.com:t"},
	} {
		r := newRealIngress(t)
		r.saveVless(vless == "v.example.com", vless)
		var eps []tgwebproxy.WebProxyEndpoint
		for _, host := range splitDomains(tc.public) {
			eps = append(eps, r.ep(host))
		}
		r.must(r.saveTg(eps...))
		r.startTg(true)
		r.startTg(false)
		r.saveVless(vless == "v.example.com", "")
		r.startTg(true)
		r.wantRoutes("домен VLESS "+vless, tc.routes)
		if got := r.tg.GetInternalConfig().PublicHostname; got != tc.public {
			t.Errorf("домен VLESS %s: public_hostname %q", vless, got)
		}
	}
}

// Домен добавляют, пока прокси стоит: чужая цель в выключенной записи — отказ с
// причиной, а выключенный маршрут VLESS вместе с Telegram не включается.
// Правка: пропускать выключенные записи в tgRouteConflict; в upsertRoute
// оставлять RouteXray выключенной записи.
func TestDomainAddedWhileStopped_DisabledRule(t *testing.T) {
	t.Parallel()
	r := newRealIngress(t)
	r.saveVless(true, "v.example.com")
	a := r.ep("a.example.com")
	r.must(r.saveTg(a))
	r.startTg(true)
	r.saveCard(func(cfg *cdndispatcher.Config) {
		cfg.Routes = append(cfg.Routes,
			cdndispatcher.CDNRouteRule{ID: "f", Domain: "f.example.com", TelegramTarget: "http://127.0.0.1:9099"},
			cdndispatcher.CDNRouteRule{ID: "s", Domain: "s.example.com", RouteXray: true})
	})
	r.startTg(false)
	if err := r.saveTg(a, r.ep("f.example.com")); !errors.Is(err, ErrDomainTaken) || !strings.Contains(err.Error(), "http://127.0.0.1:9099") {
		t.Errorf("чужая цель: %v", err)
	}
	r.must(r.saveTg(a, r.ep("s.example.com")))
	r.startTg(true)
	r.wantRoutes("после запуска", "a.example.com:t s.example.com:t v.example.com:v")
}

// В диспетчере снят маршрут у всех доменов Telegram-прокси: запуск возвращает
// его первому, иначе прокси работал бы, но был недоступен. Снятый у части — не
// возвращается.
// Правка: не считать запуск Telegram сменой диспетчера в calculateAffected.
func TestTelegramRoutesRemovedInCard_Restart(t *testing.T) {
	t.Parallel()
	for removed, want := range map[string]string{
		"a.example.com b.example.com": "a.example.com:t v.example.com:v",
		"b.example.com":               "a.example.com:t v.example.com:v",
		"a.example.com":               "b.example.com:t v.example.com:v",
	} {
		r := newRealIngress(t)
		r.saveVless(true, "v.example.com")
		r.must(r.saveTg(r.ep("a.example.com"), r.ep("b.example.com")))
		r.startTg(true)
		r.wantRoutes("в начале", "a.example.com:t b.example.com:t v.example.com:v")
		r.saveCard(func(cfg *cdndispatcher.Config) {
			for i := range cfg.Routes {
				if strings.Contains(removed, cfg.Routes[i].Domain) {
					cfg.Routes[i].RouteTelegram, cfg.Routes[i].Enabled = false, false
				}
			}
		})
		r.startTg(false)
		r.startTg(true)
		r.wantRoutes("снят у "+removed, want)
	}
}

// Telegram без своего домена не занимает домен VLESS: ни маршрутом, ни записью в
// свои настройки.
// Правка: брать для Telegram общий PublicHostname в mergeTopologyRoutes; в applyLocked.
func TestTelegramWithoutDomain_VlessDomain(t *testing.T) {
	t.Parallel()
	r := newRealIngress(t)
	r.startTgWithoutDomain()
	r.saveVless(true, "v.example.com")
	r.wantRoutes("запуск VLESS", "v.example.com:v")
	r.startTg(false)
	r.startTg(true)
	r.wantRoutes("перезапуск Telegram", "v.example.com:v")
	r.must(r.SetXrayEnabled(t.Context(), false))
	r.must(r.SetXrayEnabled(t.Context(), true))
	r.wantRoutes("перезапуск VLESS", "v.example.com:v")
	if got := r.tg.GetInternalConfig().PublicHostname; got != "" {
		t.Errorf("в настройки Telegram записано %q", got)
	}
}

// Запуск, перезапуск и мастер Telegram маршруты VLESS не возвращают и не снимают.
// Перезапуск самого VLESS возвращает домены его входов, как и в 2.22.1.
// Правка: в mergeServiceRoutes ставить маршруты обеих служб всегда; только для
// Telegram и без единой записи; не ставить XrayEnabled.
func TestVlessRouteRemovedInCard_TelegramRestart(t *testing.T) {
	t.Parallel()
	r := newRealIngress(t)
	r.saveVless(true, "v.example.com")
	cfg := r.vless.GetConfig()
	cfg.Endpoints = []vlessserver.EndpointConfig{{ID: "v", Enabled: true, PublicDomain: "v.example.com"}, {ID: "w", Enabled: true, PublicDomain: "w.example.com"}}
	r.must(r.ApplyXrayConfig(t.Context(), cfg))
	r.must(r.saveTg(r.ep("a.example.com")))
	r.startTg(true)
	r.wantRoutes("в начале", "a.example.com:t v.example.com:v w.example.com:v")
	r.saveCard(func(cfg *cdndispatcher.Config) {
		i := routeIndex(cfg.Routes, "w.example.com")
		cfg.Routes[i].RouteXray, cfg.Routes[i].Enabled = false, false
	})
	r.startTg(false)
	r.startTg(true)
	r.wantRoutes("перезапуск Telegram", "a.example.com:t v.example.com:v")
	r.must(r.wizard(IngressTelegramCandidate{PublicHostname: "a.example.com,c.example.com"}))
	r.wantRoutes("мастер Telegram", "a.example.com:t c.example.com:t v.example.com:v")
	r.must(r.SetXrayEnabled(t.Context(), false))
	r.startTg(false)
	r.startTg(true)
	r.wantRoutes("перезапуск Telegram при выключенном VLESS", "a.example.com:t c.example.com:t")
	r.must(r.SetXrayEnabled(t.Context(), true))
	r.wantRoutes("запуск VLESS", "a.example.com:t c.example.com:t v.example.com:v w.example.com:v")

	r.startTg(false)
	disp := r.disp.GetConfig()
	disp.Routes = nil
	r.must(r.disp.ApplyConfig(disp))
	r.startTg(true)
	r.wantRoutes("записей не было", "a.example.com:t c.example.com:t v.example.com:v w.example.com:v")
}

// Перезапуск VLESS не возвращает маршруты Telegram, снятые в карточке у всех доменов.
// Правка: не обнулять TgPublicHostname в mergeServiceRoutes.
func TestTelegramRoutesRemovedInCard_VlessRestart(t *testing.T) {
	t.Parallel()
	r := newRealIngress(t)
	r.saveVless(true, "v.example.com")
	r.must(r.saveTg(r.ep("a.example.com")))
	r.startTg(true)
	r.saveCard(func(cfg *cdndispatcher.Config) {
		i := routeIndex(cfg.Routes, "a.example.com")
		cfg.Routes[i].RouteTelegram, cfg.Routes[i].Enabled = false, false
	})
	r.must(r.SetXrayEnabled(t.Context(), false))
	r.must(r.SetXrayEnabled(t.Context(), true))
	r.wantRoutes("перезапуск VLESS", "v.example.com:v")
}

// Домен, закрытый в карточке любым способом, не открывают ни остановка, ни запуск,
// ни мастер другой службы, ни перезапуск демона — и когда он у службы единственный.
// Правка: удалять в mergeTopologyRoutes записи без служб; считать в мастере, что
// меняются обе службы.
func TestClosedDomain_OtherService(t *testing.T) {
	t.Parallel()
	for _, how := range []string{"отметка", "удаление", "переключатель"} {
		for _, host := range []string{"v", "a"} {
			t.Run(how+" "+host, func(t *testing.T) {
				t.Parallel()
				r := newRealIngress(t)
				r.saveVless(true, "v.example.com")
				r.vlessInputs(vlessserver.EndpointConfig{ID: "v", Enabled: true, PublicDomain: "v.example.com"})
				r.must(r.saveTg(r.ep("a.example.com")))
				r.startTg(true)
				r.wantOpen("в начале", "a:t v:v")
				r.closeInCard(how, host)
				other, want := r.startVless, "a: v:v"
				wizard := func() { r.wizardVless("v.example.com") }
				if host == "v" {
					other, want = r.startTg, "a:t v:"
					wizard = func() { r.must(r.wizard(IngressTelegramCandidate{PublicHostname: "a.example.com"})) }
				}
				r.wantOpen("карточка", want)
				other(false)
				r.wantOpen("остановка другой службы", "a: v:")
				other(true)
				r.wantOpen("запуск другой службы", want)
				wizard()
				r.wantOpen("мастер другой службы", want)
				r.restartDaemon()
				r.wantOpen("перезапуск демона", want)
			})
		}
	}
}

// Сброс одной службы убирает из карточки её домены, а закрытый домен другой не
// открывает — ни сразу, ни после перезапуска демона.
// Правка: удалять в routesAfterReset каждую запись без служб; оставлять каждую; не
// добавлять записи вместо удалённых; не выключать оставшуюся; не искать в
// ResetTelegram домен, стёртый из настроек VLESS.
func TestReset_OtherServiceClosed(t *testing.T) {
	t.Parallel()
	inputs := []vlessserver.EndpointConfig{{ID: "v", Enabled: true, PublicDomain: "v.example.com"}}
	for _, tc := range []struct {
		reset, how, close string
		inputs            []vlessserver.EndpointConfig
		want, records     string
	}{
		{"VLESS", "отметка", "a", inputs, "a: b:t v: x:", "a- b+"},
		{"VLESS", "отметка", "a b", inputs, "a: b: v: x:", "a- b-"},
		{"VLESS", "удаление", "a b", inputs, "a: b: v: x:", "a- b-"},
		{"VLESS", "переключатель", "a b", nil, "a: b: v: x:", "a- b-"},
		{"VLESS", "отметка", "", nil, "a:t b:t v: x:", "a+ b+"},
		{"Telegram", "отметка", "v", inputs, "a: b: v: x:", "v-"},
		{"Telegram", "удаление", "v", inputs, "a: b: v: x:", "v-"},
		{"Telegram", "переключатель", "v", inputs, "a: b: v: x:", "v-"},
		{"Telegram", "отметка", "v", nil, "a: b: v: x:", "v-"},
		{"Telegram", "переключатель", "v", nil, "a: b: v: x:", "v-"},
		{"Telegram", "отметка", "", nil, "a: b: v:v x:", "v+"},
	} {
		t.Run(fmt.Sprint(tc.reset, " ", tc.how, " ", tc.close, len(tc.inputs)), func(t *testing.T) {
			t.Parallel()
			r := newRealIngress(t)
			r.saveVless(true, "v.example.com")
			if tc.inputs != nil {
				r.vlessInputs(tc.inputs...)
			}
			r.must(r.saveTg(r.ep("a.example.com"), r.ep("b.example.com")))
			r.startTg(true)
			r.closeInCard(tc.how, strings.Fields(tc.close)...)
			reset := r.ResetVless
			if tc.reset == "Telegram" {
				reset = r.ResetTelegram
			}
			_, err := reset(t.Context(), ResetOptions{})
			r.must(err)
			r.wantOpen("сброс", tc.want)
			r.wantRecords("сброс", tc.records)
			r.restartDaemon()
			r.wantOpen("перезапуск демона", tc.want)
		})
	}
}

// Сброс VLESS снимает его прикрытие со всех доменов работающего Telegram-прокси:
// иначе они отвечают посетителю ошибкой, пока прокси не перезапустят.
// Правка: не звать dropTgCoverLocked.
func TestResetVless_DropsTelegramCover(t *testing.T) {
	t.Parallel()
	r := newRealIngress(t)
	r.saveVless(true, "v.example.com")
	r.must(r.saveTg(r.ep("a.example.com"), r.ep("b.example.com")))
	r.startTg(true)
	covered := func() (names []string) {
		files, err := filepath.Glob(filepath.Join(r.dir, "tproxy", "config*.json"))
		r.must(err)
		if len(files) != 2 {
			t.Fatalf("файлов серверов %v, ждали два", files)
		}
		for _, f := range files {
			raw, err := os.ReadFile(f)
			r.must(err)
			if strings.Contains(string(raw), "public_upstream") {
				names = append(names, filepath.Base(f))
			}
		}
		return names
	}
	if got := covered(); len(got) != 2 {
		t.Fatalf("до сброса прикрытие у %v, ждали у обоих доменов", got)
	}
	res, err := r.ResetVless(t.Context(), ResetOptions{})
	r.must(err)
	if got := covered(); len(got) != 0 || len(res.Warnings) != 0 {
		t.Errorf("после сброса прикрытие у %v, предупреждения %v", got, res.Warnings)
	}
	if !r.tg.GetInternalConfig().Enabled {
		t.Error("сброс VLESS выключил Telegram-прокси")
	}
	r.wantOpen("сброс", "a:t b:t v:")
}

// Прямой режим прикрытием не пользуется, но помнит его: сброс VLESS стирает и там.
// Правка: снимать прикрытие только при работающем диспетчере.
func TestResetVless_DropsCoverInDirectMode(t *testing.T) {
	t.Parallel()
	r := newRealIngress(t)
	r.saveVless(true, "v.example.com")
	r.must(r.saveTg(r.ep("a.example.com")))
	r.startTg(true)
	cfg := r.tg.GetInternalConfig()
	cfg.Scenario, cfg.DirectPort, cfg.DirectHost = tgwebproxy.ScenarioDirectFakeTLS, testutil.FreePort(t), "203.0.113.7"
	r.must(r.tg.UpdateConfig(cfg))
	if got := r.tg.GetInternalConfig(); got.CoverUpstream == "" || got.Scenario != cfg.Scenario || !got.Enabled {
		t.Fatalf("до сброса: прикрытие %q, режим %q, включён %v", got.CoverUpstream, got.Scenario, got.Enabled)
	}
	res, err := r.ResetVless(t.Context(), ResetOptions{})
	r.must(err)
	if got := r.tg.GetInternalConfig(); got.CoverUpstream != "" || !got.Enabled || len(res.Warnings) != 0 {
		t.Errorf("после сброса: прикрытие %q, включён %v, предупреждения %v", got.CoverUpstream, got.Enabled, res.Warnings)
	}
}

// Общий домен, закрытый у оставшейся службы, после сброса закрыт. Остановленный
// Telegram, запущенный после сброса VLESS, открывает только то, что было открыто.
func TestReset_SharedAndStopped(t *testing.T) {
	t.Parallel()
	r := newRealIngress(t)
	r.saveVless(true, "a.example.com")
	r.vlessInputs(vlessserver.EndpointConfig{ID: "a", Enabled: true, PublicDomain: "a.example.com"})
	r.must(r.saveTg(r.ep("a.example.com")))
	r.startTg(true)
	r.saveCard(func(cfg *cdndispatcher.Config) { cfg.Routes[0].RouteTelegram = false })
	r.wantOpen("общий домен", "a:v")
	_, err := r.ResetVless(t.Context(), ResetOptions{})
	r.must(err)
	r.wantOpen("общий домен, сброс", "a:")

	r = newRealIngress(t)
	r.saveVless(true, "v.example.com")
	r.must(r.saveTg(r.ep("a.example.com"), r.ep("b.example.com")))
	r.startTg(true)
	r.closeInCard("удаление", "b")
	r.startTg(false)
	_, err = r.ResetVless(t.Context(), ResetOptions{})
	r.must(err)
	r.startTg(true)
	r.wantOpen("запуск Telegram после сброса", "a:t b: v:")
}

// Мастер одной службы открывает её домен, а закрытый домен другой — нет, даже если
// закрыты все.
// Правка: передавать в mergeServiceRoutes candXray и candTg вместо присланного.
func TestWizard_OtherServiceClosed(t *testing.T) {
	t.Parallel()
	r := newRealIngress(t)
	r.saveVless(true, "v.example.com")
	r.must(r.saveTg(r.ep("a.example.com")))
	r.startTg(true)
	r.closeInCard("переключатель", "a", "v")
	r.wizardVless("v.example.com")
	r.wantOpen("мастер VLESS", "a: v:v")
	r.closeInCard("переключатель", "v")
	r.must(r.wizard(IngressTelegramCandidate{PublicHostname: "c.example.com"}))
	r.wantOpen("мастер Telegram", "a: c:t v:")
}

// На общем имени VLESS открывает только себя: закрытый Telegram не возвращают ни
// запуск VLESS, ни сохранение его настроек, ни вход с именем tg.….
// Правка: не снимать в mergeServiceRoutes маршрут Telegram у записи, которая была
// выключена; у записи без отметки; у новой записи.
func TestSharedDomain_VlessOpensOnlyItself(t *testing.T) {
	t.Parallel()
	for name, tc := range map[string]struct {
		how, host string
		eps       []vlessserver.EndpointConfig
		want      string
	}{
		"со входами":           {"переключатель", "a", []vlessserver.EndpointConfig{{ID: "a", Enabled: true, PublicDomain: "a.example.com"}}, "a:v"},
		"без входов":           {"переключатель", "a", nil, "a:v"},
		"исходный tg., снят":   {"отметка", "tg", []vlessserver.EndpointConfig{{ID: "v", Enabled: true, PublicDomain: "v.example.com", OriginHost: "tg.example.com"}}, "tg:v v:v"},
		"исходный tg., удалён": {"удаление", "tg", []vlessserver.EndpointConfig{{ID: "v", Enabled: true, PublicDomain: "v.example.com", OriginHost: "tg.example.com"}}, "tg:v v:v"},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			r := newRealIngress(t)
			r.saveVless(true, "a.example.com")
			if tc.eps != nil {
				r.vlessInputs(tc.eps...)
			}
			r.must(r.saveTg(r.ep(tc.host + ".example.com")))
			r.startTg(true)
			r.wantOpen("в начале", strings.Replace(tc.want, tc.host+":v", tc.host+":vt", 1))
			r.closeInCard(tc.how, tc.host)
			r.wantOpen("карточка", strings.Replace(tc.want, tc.host+":v", tc.host+":", 1))
			if tc.eps == nil {
				r.saveVless(true, "a.example.com")
			}
			r.startVless(false)
			r.startVless(true)
			r.wantOpen("перезапуск VLESS", tc.want)
		})
	}
}

// Запуск демона не открывает домен, закрытый при остановленном Telegram без своего
// домена, и не меняет того, что пропускает работающий диспетчер без записей.
// Правка: не добавлять в HydrateDispatcherRoutes выключенную запись; добавлять её и
// при включённом диспетчере; ставить по PublicHostname маршруты обеих служб; отдать
// диспетчеру его начальные настройки вместо сохранённых.
func TestDaemonStart_ClosedDomain(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct{ how, tg, want string }{
		{"отметка", "остановлен", "v: x:"},
		{"удаление", "остановлен", "v: x:"},
		// Без единой записи диспетчер пропускает прежние имена, и только их.
		{"удаление", "работает", "v:vt x:"},
		{"удаление", "не запускали", "v:vt x:"},
	} {
		t.Run(tc.how+", Telegram "+tc.tg, func(t *testing.T) {
			t.Parallel()
			r := newRealIngress(t)
			r.saveVless(true, "v.example.com")
			if tc.tg != "не запускали" {
				r.startTgWithoutDomain()
			}
			r.closeInCard(tc.how, "v")
			if tc.tg == "остановлен" {
				r.startTg(false)
			}
			r.wantOpen("до перезапуска", tc.want)
			r.restartDaemon()
			r.wantOpen("перезапуск демона", tc.want)
		})
	}
}

// Маршруты остановленной службы остаются в карточке выключенными, а запуск
// открывает ровно то, что было открыто: снятое, удалённое и выключенное — нет.
// Правка: удалять записи без служб; не дополнять домены остановленной службы.
func TestStopStart_SameRoutes(t *testing.T) {
	t.Parallel()
	r := newRealIngress(t)
	r.saveVless(true, "v.example.com,w.example.com")
	r.must(r.saveTg(r.ep("a.example.com"), r.ep("b.example.com"), r.ep("c.example.com"), r.ep("d.example.com")))
	r.startTg(true)
	r.closeInCard("отметка", "b")
	r.closeInCard("удаление", "c")
	r.closeInCard("переключатель", "d", "w")
	const open = "a:t b: c: d: v:v w:"
	r.wantOpen("в начале", open)
	r.startTg(false)
	r.startTg(true)
	r.wantOpen("перезапуск Telegram", open)
	r.startVless(false)
	r.startVless(true)
	r.wantOpen("перезапуск VLESS", open)

	r.startTg(false)
	r.startVless(false)
	r.wantRecords("остановка обеих", "a- b- d- v- w-")
	r.startVless(true)
	r.wantOpen("запуск VLESS", "a: b: c: d: v:v w:")
	r.startTg(true)
	r.wantOpen("запуск Telegram", open)

	r.startVless(false)
	r.startTg(false)
	r.startTg(true)
	r.wantOpen("запуск Telegram первым", "a:t b: c: d: w:")
	r.startVless(true)
	r.wantOpen("запуск VLESS вторым", open)
}

// VLESS запускают, когда диспетчер держит Telegram: домен,
// сохранённый при выключенном VLESS, доступен, и карточка его не стирает. Перезапуск
// Telegram перед этим маршрут не снимает.
// Правка: не считать запуск VLESS сменой диспетчера в calculateAffected.
func TestVlessStart_TelegramHoldsDispatcher(t *testing.T) {
	t.Parallel()
	for name, tc := range map[string]struct {
		prepare func(*realIngress)
		before  string
	}{
		"Telegram перезапущен при выключенном VLESS": {func(r *realIngress) {
			r.saveVless(true, "v.example.com")
			r.startTg(true)
			r.must(r.SetXrayEnabled(t.Context(), false))
			r.startTg(false)
			r.startTg(true)
		}, "a.example.com:t v.example.com:v"},
		"домен сохранён при выключенном VLESS": {func(r *realIngress) {
			r.startTg(true)
			r.saveVless(false, "v.example.com")
		}, "a.example.com:t"},
	} {
		r := newRealIngress(t)
		r.must(r.saveTg(r.ep("a.example.com")))
		tc.prepare(r)
		r.wantRoutes(name+": до запуска", tc.before)
		r.must(r.SetXrayEnabled(t.Context(), true))
		r.wantRoutes(name, "a.example.com:t v.example.com:v")
		r.saveCard(func(cfg *cdndispatcher.Config) { cfg.DefaultAction = "reject" })
		if got := r.vless.GetConfig().PublicDomain; got != "v.example.com" {
			t.Errorf("%s: после карточки домен VLESS %q", name, got)
		}
	}
}

// Домены Telegram, которые 2.22.1 записала в настройки VLESS, остаются его
// доменами: ссылка VLESS на них работает после любой остановки и карточки.
// Правка: не ставить маршруты доменам VLESS в mergeTopologyRoutes.
func TestVlessOnTelegramDomains_Restarts(t *testing.T) {
	t.Parallel()
	const want = "a.example.com:vt b.example.com:vt"
	r := newRealIngress(t)
	r.saveVless(true, "a.example.com,b.example.com")
	r.must(r.saveTg(r.ep("a.example.com"), r.ep("b.example.com")))
	r.startTg(true)
	r.wantRoutes("в начале", want)
	vl := func(on bool) { r.must(r.SetXrayEnabled(t.Context(), on)) }
	for i, steps := range [][]func(){
		{func() { r.startTg(false) }, func() { r.startTg(true) }},
		{func() { vl(false) }, func() { vl(true) }},
		{func() { vl(false) }, func() { r.startTg(false) }, func() { r.startTg(true) }, func() { vl(true) }},
		{func() { vl(false) }, func() { r.startTg(false) }, func() { vl(true) }, func() { r.startTg(true) }},
	} {
		for _, step := range steps {
			step()
		}
		r.wantRoutes(fmt.Sprintf("остановка %d", i), want)
		r.saveCard(func(cfg *cdndispatcher.Config) {})
		if got := r.vless.GetConfig().PublicDomain; got != "a.example.com,b.example.com" {
			t.Errorf("остановка %d: домены VLESS %q", i, got)
		}
	}
}

// Вход VLESS с несколькими доменами карточка не раскладывает на лишние входы.
// Правка: сравнивать в UpdatePublicDomain домен со всей строкой входа.
func TestDispatcherCard_SharedVlessInput(t *testing.T) {
	t.Parallel()
	for _, on := range []bool{true, false} {
		r := newRealIngress(t)
		r.saveVless(true, "v.example.com")
		cfg := r.vless.GetConfig()
		cfg.Endpoints = []vlessserver.EndpointConfig{{ID: "in", Enabled: true, PublicDomain: "v.example.com, W.example.com", OriginHost: "o.example.com"}}
		r.must(r.ApplyXrayConfig(t.Context(), cfg))
		r.must(r.SetXrayEnabled(t.Context(), on))
		r.saveCard(func(cfg *cdndispatcher.Config) { cfg.DefaultAction = "reject" })
		if eps := r.vless.GetConfig().Endpoints; len(eps) != 1 {
			t.Errorf("VLESS включён %v: входы %+v", on, eps)
		}
		if on {
			r.saveCard(func(cfg *cdndispatcher.Config) {
				cfg.Routes = append(cfg.Routes, cdndispatcher.CDNRouteRule{ID: "n", Domain: "n.example.com", RouteXray: true, Enabled: true})
			})
			if eps := r.vless.GetConfig().Endpoints; len(eps) != 2 || eps[1].PublicDomain != "n.example.com" {
				t.Errorf("новый домен: входы %+v", eps)
			}
		}
	}
}

// VLESS без своего домена не занимает домены Telegram: ни отметкой, ни записью в
// свои настройки, а удалённый из Telegram домен закрывается.
// Правка: брать для VLESS общий PublicHostname в mergeTopologyRoutes.
func TestVlessWithoutDomain_TelegramDomains(t *testing.T) {
	t.Parallel()
	r := newRealIngress(t)
	r.saveVless(true, "")
	a := r.ep("a.example.com")
	r.must(r.saveTg(a, r.ep("b.example.com")))
	r.startTg(true)
	r.wantRoutes("запуск Telegram", "a.example.com:t b.example.com:t")
	r.must(r.SetXrayEnabled(t.Context(), false))
	r.must(r.SetXrayEnabled(t.Context(), true))
	r.wantRoutes("запуск VLESS", "a.example.com:t b.example.com:t")
	r.saveCard(func(cfg *cdndispatcher.Config) { cfg.DefaultAction = "reject" })
	if got := r.vless.GetConfig().PublicDomain; got != "" {
		t.Errorf("в настройки VLESS записано %q", got)
	}
	r.must(r.saveTg(a))
	r.wantRoutes("домен удалён", "a.example.com:t")
}

// Отметка VLESS, которую 2.22.1 поставила домену Telegram без записи в настройки
// VLESS, переживает перезапуск каждой из служб; карточка её записывает.
// Правка: снимать в mergeTopologyRoutes отметку, когда у VLESS нет домена.
func TestVlessMarkWithoutDomain_Restarts(t *testing.T) {
	t.Parallel()
	const want = "a.example.com:vt"
	r := newRealIngress(t)
	r.saveVless(true, "")
	r.must(r.saveTg(r.ep("a.example.com")))
	r.startTg(true)
	cfg := r.disp.GetConfig()
	cfg.Routes = slices.Clone(cfg.Routes)
	cfg.Routes[0].RouteXray = true
	r.must(r.disp.ApplyConfig(cfg))
	r.startTg(false)
	r.startTg(true)
	r.wantRoutes("перезапуск Telegram", want)
	r.must(r.SetXrayEnabled(t.Context(), false))
	r.must(r.SetXrayEnabled(t.Context(), true))
	r.wantRoutes("перезапуск VLESS", want)
	r.saveCard(func(cfg *cdndispatcher.Config) { cfg.DefaultAction = "reject" })
	if got := r.vless.GetConfig().PublicDomain; got != "a.example.com" {
		t.Errorf("после карточки домен VLESS %q", got)
	}
}
