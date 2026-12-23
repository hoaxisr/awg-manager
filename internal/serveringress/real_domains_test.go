package serveringress

import (
	"errors"
	"fmt"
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
	tg    *tgwebproxy.Service
	vless *vlessserver.Service
	disp  *cdndispatcher.Dispatcher
}

func newRealIngress(t *testing.T) *realIngress {
	t.Helper()
	dir := t.TempDir()
	r := &realIngress{t: t, tg: tgwebproxy.New(dir, nil), vless: vlessserver.New(dir, nil)}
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
