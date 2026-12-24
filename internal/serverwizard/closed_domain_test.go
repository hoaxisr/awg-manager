package serverwizard

import (
	"context"
	"fmt"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/cdndispatcher"
	"github.com/hoaxisr/awg-manager/internal/proxyutil"
	"github.com/hoaxisr/awg-manager/internal/serveringress"
	"github.com/hoaxisr/awg-manager/internal/testutil"
	"github.com/hoaxisr/awg-manager/internal/tgwebproxy"
	"github.com/hoaxisr/awg-manager/internal/vlessserver"
	"github.com/hoaxisr/awg-manager/internal/xhttpserver"
)

// Мастер одной службы проходит проверку готовности, когда домен другой закрыт в
// карточке или его нет вовсе, и закрытое не открывает.
// Правка: проверять в probeTopologyReadiness все домены; не трогать диспетчер, когда
// топология прежняя.
func TestWizard_ClosedDomainNotProbed(t *testing.T) {
	t.Parallel()
	xrayWizard := serveringress.IngressTransactionParams{ServerKind: "xray", Xray: &serveringress.IngressXrayCandidate{
		Enabled: true, PublicDomain: "v.example.com", PreserveTransport: true}}
	tgWizard := serveringress.IngressTransactionParams{ServerKind: "tgwebproxy", Telegram: &serveringress.IngressTelegramCandidate{
		Enabled: true, Scenario: tgwebproxy.ScenarioCDNHTTP, PublicHostname: "a.example.com"}}
	for name, tc := range map[string]struct {
		xrayDomain string
		closed     []string
		wizard     serveringress.IngressTransactionParams
		want       string // домены с маршрутом после мастера
	}{
		"мастер VLESS, Telegram закрыт":   {"v.example.com", []string{"a.example.com", "b.example.com"}, xrayWizard, "v.example.com"},
		"мастер Telegram, VLESS закрыт":   {"v.example.com", []string{"v.example.com", "a.example.com"}, tgWizard, "a.example.com b.example.com"},
		"мастер Telegram, его же закрыт":  {"v.example.com", []string{"b.example.com", "a.example.com"}, tgWizard, "a.example.com v.example.com"},
		"мастер Telegram, VLESS без имён": {"", []string{"a.example.com"}, tgWizard, "a.example.com b.example.com"},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			must := func(err error) {
				t.Helper()
				if err != nil {
					t.Fatal(err)
				}
			}
			dir := t.TempDir()
			tg, vless := tgwebproxy.New(dir, nil), vlessserver.New(dir, nil)
			tg.SetRuntimeDCProbeForTest(func(string) bool { return true })
			vless.SetTestRuntimeHook(func(xhttpserver.Config) error { return nil })
			dispPort, xrayPort := testutil.FreePort(t), testutil.FreePort(t)
			disp := cdndispatcher.NewWithDataDir(dir, cdndispatcher.Config{ListenAddr: fmt.Sprintf(":%d", dispPort)})
			t.Cleanup(func() {
				_ = disp.Stop()
				_ = tg.Close()
			})
			ln, err := proxyutil.Listen(fmt.Sprintf("127.0.0.1:%d", xrayPort))
			must(err)
			xray := httptest.NewUnstartedServer(http.NotFoundHandler()) // вместо процесса VLESS
			_ = xray.Listener.Close()
			xray.Listener = ln
			xray.Start()
			t.Cleanup(xray.Close)

			coord := serveringress.New(dir, vless, disp, tg)
			vcfg := vless.GetConfig()
			vcfg.Enabled, vcfg.PublicDomain, vcfg.ListenPort, vcfg.DispatcherPort = true, tc.xrayDomain, xrayPort, dispPort
			vcfg.Clients = []vlessserver.Client{{ID: "11111111-2222-3333-4444-555555555555", Remark: "c", Enabled: true}}
			must(coord.ApplyXrayConfig(t.Context(), vcfg))
			tcfg := tg.GetInternalConfig()
			tcfg.Scenario, tcfg.PublicHostname = tgwebproxy.ScenarioCDNHTTP, "a.example.com"
			tcfg.Backend, tcfg.ListenPort = testutil.FreeAddr(t), testutil.FreePort(t)
			for _, host := range []string{"a.example.com", "b.example.com"} {
				tcfg.Endpoints = append(tcfg.Endpoints, tgwebproxy.WebProxyEndpoint{ID: host, Hostname: host, ListenPort: testutil.FreePort(t),
					AdminPort: testutil.FreePort(t), Preset: tgwebproxy.PresetCDNStatic, IsCDN: true, CarrierMode: "https-lanes", Enabled: true})
			}
			must(coord.UpdateTelegramConfig(&tcfg, 0, func() error { return tg.UpdateConfig(tcfg) }))
			must(coord.SetTelegramEnabled(t.Context(), true))
			card := disp.GetConfig()
			card.Routes = slices.Clone(card.Routes)
			for i := range card.Routes {
				card.Routes[i].Enabled = !slices.Contains(tc.closed, card.Routes[i].Domain)
			}
			_, err = coord.ApplyDispatcherConfig(t.Context(), card, disp.GetConfig().Routes)
			must(err)

			tc.wizard.ReadinessProbe = func(ctx context.Context, topo serveringress.IngressTopology) error {
				ctx, cancel := context.WithTimeout(ctx, 15*time.Second)
				defer cancel()
				return (&WizardService{disp: disp}).probeTopologyReadiness(ctx, topo)
			}
			must(coord.ExecuteIngressTransaction(t.Context(), tc.wizard))
			var open []string
			for _, r := range disp.GetConfig().Routes {
				if r.Enabled && (r.RouteXray || r.RouteTelegram) {
					open = append(open, r.Domain)
				}
			}
			slices.Sort(open)
			if got := strings.Join(open, " "); got != tc.want {
				t.Errorf("открыто %q, ждали %q", got, tc.want)
			}
		})
	}
}
