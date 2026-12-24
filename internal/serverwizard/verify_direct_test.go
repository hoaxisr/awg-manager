package serverwizard

import (
	"context"
	"errors"
	"io"
	"net"
	"net/http"
	"strings"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/serveringress"
	"github.com/hoaxisr/awg-manager/internal/tgwebproxy"
)

func verifyTgChecks(t *testing.T, svc *WizardService) map[string]VerificationCheck {
	t.Helper()
	svc.SetDialTimeout(func(string, string, time.Duration) (net.Conn, error) { return &mockTestConn{}, nil })
	rep, err := svc.Verify(context.Background(), "tgwebproxy")
	if err != nil {
		t.Fatal(err)
	}
	out := map[string]VerificationCheck{}
	for _, c := range rep.Checks {
		out[c.ID] = c
	}
	return out
}

// Мутации: проверять порт и без прямого адреса; не дописывать ошибку файрвола →
// красный.
func TestVerify_WANFirewallFollowsDirectHost(t *testing.T) {
	svc, _, _, tg, _ := setupTestWizard(t)
	svc.SetDirectWANFirewallChecker(func(int) (tgwebproxy.DirectWANFirewallState, error) {
		return tgwebproxy.DirectWANFirewallClosed, nil
	})
	tg.cfg = tgwebproxy.PublicConfig{Enabled: true, Scenario: "direct_fake_tls", DirectPort: 8443, TlsDomain: "www.google.com"}
	tg.st = tgwebproxy.Status{DirectOnline: true, DirectPort: 8443, DirectWANError: "xtables lock"}
	svc.SetKeenDNS(&mockKeenDNSOperator{disc: serveringress.KeenDNSDiscovery{State: "supported", WANAddress: "10.1.1.1", WANPrivate: true}})

	checks := verifyTgChecks(t, svc)
	if c := checks["tg_mtproto_wan_firewall"]; c.Status != CheckStatusNotApplicable || !strings.Contains(c.Message, "прямой адрес не задан") {
		t.Fatalf("без адреса: %+v", c)
	}
	if c, ok := checks["tg_mtproto_wan_ip"]; ok {
		t.Fatalf("порт не открывается, а про WAN предупреждаем: %+v", c)
	}
	tg.cfg.DirectHost = "203.0.113.10"
	checks = verifyTgChecks(t, svc)
	if c := checks["tg_mtproto_wan_firewall"]; c.Status != CheckStatusWarning || !strings.Contains(c.Message, "xtables lock") {
		t.Fatalf("с адресом: %+v", c)
	}
}

// Мутации: не сравнивать A с WAN; сравнивать при сером WAN; не смотреть AAAA;
// блокировать вместо предупреждения → красный.
func TestVerify_DirectHostAddressesAgainstWAN(t *testing.T) {
	svc, _, _, tg, _ := setupTestWizard(t)
	tg.cfg = tgwebproxy.PublicConfig{Enabled: true, Scenario: "direct_fake_tls", DirectHost: "tg.example.com", DirectPort: 8443, TlsDomain: "www.google.com"}
	tg.st = tgwebproxy.Status{DirectOnline: true, DirectPort: 8443}

	for _, tc := range []struct {
		name, host, wan string
		private         bool
		addrs           []string
		wantWAN, wantV6 bool
	}{
		{name: "совпало", wan: "198.51.100.10", addrs: []string{"198.51.100.10"}},
		{name: "совпало вторым", wan: "198.51.100.10", addrs: []string{"192.0.2.1", "198.51.100.10"}},
		{name: "не совпало", wan: "198.51.100.10", addrs: []string{"192.0.2.1"}, wantWAN: true},
		{name: "есть AAAA", wan: "198.51.100.10", addrs: []string{"198.51.100.10", "2001:db8::1"}, wantV6: true},
		{name: "только AAAA", wan: "198.51.100.10", addrs: []string{"2001:db8::1"}, wantV6: true},
		{name: "WAN неизвестен", addrs: []string{"192.0.2.1"}},
		{name: "WAN серый", wan: "10.1.1.1", private: true, addrs: []string{"192.0.2.1"}},
		{name: "имя не разрешилось", wan: "198.51.100.10"},
		{name: "адрес вместо имени", host: "2001:db8::1", wan: "198.51.100.10", wantV6: true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			tg.cfg.DirectHost = "tg.example.com"
			if tc.host != "" {
				tg.cfg.DirectHost = tc.host
			}
			svc.SetKeenDNS(&mockKeenDNSOperator{disc: serveringress.KeenDNSDiscovery{State: "supported", WANAddress: tc.wan, WANPrivate: tc.private}})
			svc.SetLookupHost(func(context.Context, string) ([]string, error) { return tc.addrs, nil })
			checks := verifyTgChecks(t, svc)
			for id, want := range map[string]bool{"tg_mtproto_dns_wan": tc.wantWAN, "tg_mtproto_dns_ipv6": tc.wantV6} {
				c, ok := checks[id]
				if ok != want {
					t.Fatalf("%s: есть=%v, ждали %v (%+v)", id, ok, want, c)
				}
				if ok && c.Status != CheckStatusWarning {
					t.Fatalf("%s: статус %s", id, c.Status)
				}
			}
			if c := checks["tg_mtproto_dns_wan"]; tc.wantWAN && (!strings.Contains(c.Message, "192.0.2.1") || !strings.Contains(c.Message, tc.wan)) {
				t.Fatalf("сообщение не называет адреса: %s", c.Message)
			}
		})
	}
}

// Маршрут есть, а служба за ним молчит: заголовок маршрута диспетчер ставит и
// тогда. Прочие коды законны.
// Мутации: код не смотреть у Telegram; у VLESS; считать отказом любой код от 400;
// только 502; не считать петлю (508) → красный.
func TestVerify_DispatcherRouteServiceDown(t *testing.T) {
	svc, _, xray, tg, _ := setupTestWizard(t)
	xray.cfg.Enabled, xray.st.Running = true, true
	xray.cfg.PublicDomain, xray.cfg.Path = "vless.example.com", "/cdn-bridge"
	tg.cfg = tgwebproxy.PublicConfig{Enabled: true, Scenario: "cdn_http", PublicHostname: "tg.example.com"}
	tg.st = tgwebproxy.Status{WebProxyOnline: true}
	svc.SetDialTimeout(func(string, string, time.Duration) (net.Conn, error) { return &mockTestConn{}, nil })

	for code, want := range map[int]CheckStatus{
		http.StatusOK:                 CheckStatusOK,
		http.StatusBadRequest:         CheckStatusOK,
		http.StatusNotFound:           CheckStatusOK,
		http.StatusBadGateway:         CheckStatusBlocked,
		http.StatusServiceUnavailable: CheckStatusBlocked,
		http.StatusLoopDetected:       CheckStatusBlocked,
	} {
		svc.SetHTTPDoer(&mockHTTPDoer{doFn: func(req *http.Request) (*http.Response, error) {
			route := "tgwebproxy"
			if req.Host == "vless.example.com" {
				route = "xray"
			}
			return &http.Response{StatusCode: code, Header: http.Header{"X-Cdn-Route": {route}}, Body: io.NopCloser(strings.NewReader(""))}, nil
		}})
		rep, err := svc.Verify(context.Background(), "both")
		if err != nil {
			t.Fatal(err)
		}
		found := 0
		for _, c := range rep.Checks {
			if c.ID != "xray_dispatcher" && c.ID != "tg_web_dispatcher" {
				continue
			}
			found++
			if c.Status != want {
				t.Errorf("код %d, %s: %s (%s), ждали %s", code, c.ID, c.Status, c.Message, want)
			}
		}
		if found != 2 {
			t.Fatalf("код %d: проверок маршрута %d", code, found)
		}
	}
}

// Порт диспетчера сменили в настройках VLESS: проверки обоих сервисов идут на
// него и его же называют, что бы диспетчер ни ответил.
// Мутации: 9009 у Telegram; у VLESS; в любом из текстов → красный.
func TestVerify_DispatcherPort(t *testing.T) {
	svc, _, xray, tg, _ := setupTestWizard(t)
	xray.cfg.Enabled, xray.st.Running = true, true
	xray.cfg.Path, xray.cfg.DispatcherPort = "/cdn-bridge", 9443
	tg.st = tgwebproxy.Status{WebProxyOnline: true}

	for name, tc := range map[string]struct {
		vless, telegram string
		do              func(*http.Request) (*http.Response, error)
		status          CheckStatus
	}{
		"работает":      {vless: "vless.example.com", telegram: "tg.example.com", status: CheckStatusOK},
		"по два домена": {vless: "a.example.com,b.example.com", telegram: "c.example.com,d.example.com", status: CheckStatusOK},
		"доменов нет":   {status: CheckStatusBlocked},
		"недоступен": {vless: "vless.example.com", telegram: "tg.example.com", status: CheckStatusBlocked,
			do: func(*http.Request) (*http.Response, error) { return nil, errors.New("connection refused") }},
		"маршрута нет": {vless: "vless.example.com", telegram: "tg.example.com", status: CheckStatusBlocked,
			do: func(*http.Request) (*http.Response, error) {
				return &http.Response{StatusCode: http.StatusNotFound, Header: http.Header{}, Body: io.NopCloser(strings.NewReader(""))}, nil
			}},
	} {
		t.Run(name, func(t *testing.T) {
			xray.cfg.PublicDomain = tc.vless
			tg.cfg = tgwebproxy.PublicConfig{Enabled: true, Scenario: "cdn_http", PublicHostname: tc.telegram}
			doer := &mockHTTPDoer{doFn: tc.do}
			svc.SetHTTPDoer(&mockHTTPDoer{doFn: func(req *http.Request) (*http.Response, error) {
				if req.URL.Port() != "9443" {
					t.Errorf("запрос на порт %s", req.URL.Port())
				}
				return doer.Do(req)
			}})
			rep, err := svc.Verify(context.Background(), "both")
			if err != nil {
				t.Fatal(err)
			}
			found := 0
			for _, c := range rep.Checks {
				if !strings.HasPrefix(c.ID, "xray_dispatcher") && !strings.HasPrefix(c.ID, "tg_web_dispatcher") {
					continue
				}
				found++
				if c.Status != tc.status {
					t.Errorf("%s: %s (%s), ждали %s", c.ID, c.Status, c.Message, tc.status)
				}
				text := strings.Join([]string{c.Title, c.Message, c.Remediation, c.TargetAddress}, " | ")
				if strings.Contains(text, "9009") || !strings.Contains(c.Title, "(:9443)") {
					t.Errorf("%s: %s", c.ID, text)
				}
			}
			if want := 2 * max(1, len(SplitPublicHostnames(tc.vless))); found != want {
				t.Errorf("проверок маршрута %d, ждали %d", found, want)
			}
		})
	}
}

// Домены из формы настроек проверяются наравне с публичным. Без маршрута в
// диспетчере такой домен спрашивают у самого мультиплексора: ответил — это
// предупреждение, а не отказ.
func TestVerify_FormDomains(t *testing.T) {
	svc, _, _, tg, _ := setupTestWizard(t)
	tg.cfg = tgwebproxy.PublicConfig{Enabled: true, Scenario: "cdn_http", ListenPort: 8095, PublicHostname: "one.example.com", Endpoints: []tgwebproxy.WebProxyEndpoint{
		{Hostname: "One.example.com", Enabled: true},
		{Hostname: "two.example.com", Enabled: true},
		{Hostname: "off.example.com"},
	}}
	tg.st = tgwebproxy.Status{WebProxyOnline: true}

	const noAnswer = 0
	for name, tc := range map[string]struct {
		routed    bool // маршрут второго домена есть
		disp, mux int
		status    CheckStatus
		text      string
	}{
		"маршрут есть, отвечает":     {routed: true, disp: 200, mux: noAnswer, status: CheckStatusOK, text: "(:8095)"},
		"маршрут есть, 502":          {routed: true, disp: 502, mux: 200, status: CheckStatusBlocked, text: "код 502"},
		"маршрута нет, отвечает":     {disp: 404, mux: 200, status: CheckStatusWarning, text: "прямо на веб-прокси (:8095)"},
		"маршрута нет, отвечает 404": {disp: 404, mux: 404, status: CheckStatusWarning, text: "маршрута"},
		"маршрута нет, 502":          {disp: 404, mux: 502, status: CheckStatusBlocked, text: "two.example.com"},
		"маршрута нет, петля":        {disp: 404, mux: 508, status: CheckStatusBlocked, text: "two.example.com"},
		"маршрута нет, молчит":       {disp: 404, mux: noAnswer, status: CheckStatusBlocked, text: "two.example.com"},
		"петля самого диспетчера":    {disp: 508, mux: 200, status: CheckStatusBlocked, text: "two.example.com"},
	} {
		t.Run(name, func(t *testing.T) {
			svc.SetHTTPDoer(&mockHTTPDoer{doFn: func(req *http.Request) (*http.Response, error) {
				code, header := http.StatusOK, http.Header{"X-Cdn-Route": {"tgwebproxy"}}
				if req.Host == "two.example.com" {
					if code = tc.disp; !tc.routed {
						header = http.Header{}
					}
					if req.URL.Port() == "8095" {
						code, header = tc.mux, http.Header{}
					}
				}
				if code == noAnswer {
					return nil, errors.New("connection refused")
				}
				return &http.Response{StatusCode: code, Header: header, Body: io.NopCloser(strings.NewReader(""))}, nil
			}})
			checks := verifyTgChecks(t, svc)
			if c := checks["tg_web_dispatcher_1"]; c.Status != CheckStatusOK {
				t.Errorf("первый домен: %+v", c)
			}
			if c := checks["tg_web_dispatcher_2"]; c.Status != tc.status || !strings.Contains(c.Message, tc.text) || !strings.Contains(c.Title, "two.example.com") {
				t.Errorf("второй домен: %+v, ждали %s с %q", c, tc.status, tc.text)
			}
			if c, ok := checks["tg_web_dispatcher_3"]; ok {
				t.Errorf("лишняя проверка: %+v", c)
			}
		})
	}
}
