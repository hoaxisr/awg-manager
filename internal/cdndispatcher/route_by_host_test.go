package cdndispatcher

import (
	"fmt"
	"net/http"
	"net/http/httptest"
	"net/url"
	"strconv"
	"testing"
)

// Имя узла — из Host; X-Forwarded-Host на маршрут не влияет. Напрямую по пути
// идут запросы, у которых и соединение, и Host — loopback. Telegram получает то
// же имя, по которому выбран маршрут, — и по TCP, и в процессе.
// Мутация: читать X-Forwarded-Host в addressTg или в ветке «в процессе» → красный.
func TestDispatcher_RouteByHost(t *testing.T) {
	var tgHost, tgForwarded string
	backend := func(name string) *httptest.Server {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if name == "tg" {
				tgHost, tgForwarded = r.Host, r.Header.Get("X-Forwarded-Host")
			}
			w.Header().Set("X-Backend", name)
		}))
		t.Cleanup(srv.Close)
		return srv
	}
	xray, tg := backend("xray"), backend("tg")

	const public, other = "cdn.example.com", "other.example.org"
	base := Config{ListenAddr: ":0", XrayTarget: xray.URL, TgTarget: tg.URL, XrayPathPrefix: "/cdn-bridge"}
	rules, hosts, open := base, base, base
	rules.Routes = []CDNRouteRule{{ID: "r1", Domain: public, RouteXray: true, RouteTelegram: true, Enabled: true}}
	hosts.PublicHostname = public

	const (
		external = "203.0.113.7:51000"
		router   = "127.0.0.1:51000"
	)
	tests := []struct {
		name, remote, host, fwd, path string
		cfg                           Config
		want                          string // бэкенд; "" — 404
	}{
		{"CDN, заданное имя, правила", external, public, "", "/cdn-bridge/x", rules, "xray"},
		{"CDN, заданное имя с портом", external, public + ":9009", "", "/", hosts, "tg"},
		{"CDN, имя не задано в настройке", external, "192.0.2.10:9009", "", "/cdn-bridge/x", open, "xray"},
		{"KeenDNS, имя в Host", router, public, "", "/cdn-bridge/x", rules, "xray"},
		{"KeenDNS, адрес цели в Host", router, "127.0.0.1:9009", "", "/cdn-bridge/x", rules, "xray"},
		{"KeenDNS, IPv6", "[::1]:51000", "[::1]:9009", "", "/", hosts, "tg"},
		{"адрес цели в Host, правила", external, "127.0.0.1", "", "/cdn-bridge/x", rules, ""},
		{"адрес цели в Host, имена", external, "localhost:9009", "", "/", hosts, ""},
		{"другое имя", router, other, "", "/", rules, ""},
		{"имя на 127", router, "127.example.org", "", "/", rules, ""},
		{"заголовок, CDN 1", external, public, other, "/", rules, "tg"},
		{"заголовок, CDN 2", external, other, public, "/cdn-bridge/x", rules, ""},
		{"заголовок, CDN 3", external, other, "127.0.0.1", "/", hosts, ""},
		{"заголовок, KeenDNS 1", router, public, other, "/", rules, "tg"},
		{"заголовок, KeenDNS 2", router, other, public, "/", rules, ""},
		{"заголовок, KeenDNS 3", router, other, "127.0.0.1", "/", rules, ""},
		{"заголовок, KeenDNS 4", router, "127.0.0.1", other, "/", rules, "tg"},
	}
	tgURL, err := url.Parse(tg.URL)
	if err != nil {
		t.Fatal(err)
	}
	tgPort, err := strconv.Atoi(tgURL.Port())
	if err != nil {
		t.Fatal(err)
	}
	for _, inProcess := range []bool{false, true} {
		for _, tc := range tests {
			t.Run(fmt.Sprintf("%s, в процессе %v", tc.name, inProcess), func(t *testing.T) {
				tgHost, tgForwarded = "", ""
				req := httptest.NewRequest(http.MethodGet, tc.path, nil)
				req.RemoteAddr, req.Host = tc.remote, tc.host
				if tc.fwd != "" {
					req.Header.Set("X-Forwarded-Host", tc.fwd)
				}
				d := NewWithDataDir(t.TempDir(), tc.cfg)
				inProcessHits := 0
				if inProcess {
					d.SetInProcessTgMux(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
						inProcessHits++
						tg.Config.Handler.ServeHTTP(w, r)
					}), func() int { return tgPort })
				}
				w := httptest.NewRecorder()
				d.ServeHTTP(w, req)
				wantCode := http.StatusOK
				if tc.want == "" {
					wantCode = http.StatusNotFound
				}
				if got := w.Header().Get("X-Backend"); w.Code != wantCode || got != tc.want {
					t.Fatalf("код %d, бэкенд %q; ждали %d, %q", w.Code, got, wantCode, tc.want)
				}
				if tc.want != "tg" {
					return
				}
				if (inProcessHits == 1) != inProcess {
					t.Errorf("вызовов в процессе: %d", inProcessHits)
				}
				// Адрес роутера в Host заменяется именем из настройки, если оно есть.
				wantHost, wantForwarded := normalizeHost(tc.host), normalizeHost(tc.host)
				if isLoopbackHost(wantHost) {
					wantHost, wantForwarded = tc.cfg.PublicHostname, ""
					if wantHost == "" {
						wantHost = tc.host
					}
				}
				if tgHost != wantHost || tgForwarded != wantForwarded {
					t.Errorf("Telegram получил Host %q, X-Forwarded-Host %q; ждали %q, %q", tgHost, tgForwarded, wantHost, wantForwarded)
				}
			})
		}
	}
}
