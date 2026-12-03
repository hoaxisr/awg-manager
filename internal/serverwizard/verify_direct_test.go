package serverwizard

import (
	"context"
	"net"
	"net/http"
	"strings"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/serveringress"
	"github.com/hoaxisr/awg-manager/internal/tgwebproxy"
	"github.com/hoaxisr/awg-manager/internal/vlessserver"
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

func TestVerify_DirectHostIPv6WithKeenDNS(t *testing.T) {
	svc, _, _, tg, _ := setupTestWizard(t)
	tg.cfg = tgwebproxy.PublicConfig{Enabled: true, Scenario: "direct_fake_tls", DirectHost: "myhome.netcraze.pro", DirectPort: 8443, TlsDomain: "www.google.com"}
	tg.st = tgwebproxy.Status{DirectOnline: true, DirectPort: 8443}
	svc.SetLookupHost(func(context.Context, string) ([]string, error) {
		return []string{"198.51.100.10", "2001:db8::1"}, nil
	})
	svc.SetDirectWANFirewallChecker(func(int) (tgwebproxy.DirectWANFirewallState, error) {
		return tgwebproxy.DirectWANFirewallOpen, nil
	})

	// 1. Direct KeenDNS domain with AAAA -> actionable KeenDNS remediation (never suggests impossible "Уберите AAAA-запись").
	svc.SetKeenDNS(&mockKeenDNSOperator{disc: serveringress.KeenDNSDiscovery{
		State:          "supported",
		BaseFQDN:       "myhome.netcraze.pro",
		AccessMode:     "direct",
		WANAddress:     "198.51.100.10",
		KeenDNSAccess6: "direct",
	}})
	checks := verifyTgChecks(t, svc)
	v6Chk, ok := checks["tg_mtproto_dns_ipv6"]
	if !ok || v6Chk.Status != CheckStatusWarning {
		t.Fatalf("expected tg_mtproto_dns_ipv6 warning for KeenDNS AAAA, got %+v", v6Chk)
	}
	if !strings.Contains(v6Chk.Remediation, "KeenDNS") || strings.Contains(v6Chk.Remediation, "Уберите AAAA-запись") {
		t.Fatalf("expected KeenDNS-aware remediation without impossible AAAA deletion advice, got %q", v6Chk.Remediation)
	}

	// 2. When KeenDNS IPv6 is in cloud mode -> specifically explains cloud-only IPv6.
	svc.SetKeenDNS(&mockKeenDNSOperator{disc: serveringress.KeenDNSDiscovery{
		State:          "supported",
		BaseFQDN:       "myhome.netcraze.pro",
		AccessMode:     "direct",
		WANAddress:     "198.51.100.10",
		KeenDNSAccess6: "cloud",
	}})
	checks = verifyTgChecks(t, svc)
	if c, ok := checks["tg_mtproto_dns_ipv6"]; !ok || c.Status != CheckStatusWarning || !strings.Contains(c.Message, "облачном режиме") {
		t.Fatalf("expected cloud IPv6 warning, got %+v", c)
	}

	// 3. Another router's KeenDNS domain must NOT inherit this router's KeenDNSAccess6="cloud",
	//    but still receives KeenDNS remediation (not manual AAAA deletion).
	tg.cfg.DirectHost = "otherrouter.netcraze.pro"
	checks = verifyTgChecks(t, svc)
	if c, ok := checks["tg_mtproto_dns_ipv6"]; !ok || strings.Contains(c.Message, "облачном режиме") || strings.Contains(c.Remediation, "Уберите AAAA-запись") {
		t.Fatalf("expected generic KeenDNS AAAA warning for foreign KeenDNS host, got %+v", c)
	}

	// 4. Custom non-KeenDNS domain with AAAA still gets standard AAAA removal advice.
	tg.cfg.DirectHost = "mtproto.example.com"
	checks = verifyTgChecks(t, svc)
	if c, ok := checks["tg_mtproto_dns_ipv6"]; !ok || !strings.Contains(c.Remediation, "Уберите AAAA-запись") {
		t.Fatalf("expected standard AAAA removal advice for non-KeenDNS host, got %+v", c)
	}
}

func TestPreflightAndVerify_KeenDNSSSLPortDiagnostics(t *testing.T) {
	ctx := context.Background()
	svc, _, xray, tg, _ := setupTestWizard(t)
	svc.SetDialTimeout(func(string, string, time.Duration) (net.Conn, error) { return &mockTestConn{}, nil })
	svc.SetLookupHost(func(context.Context, string) ([]string, error) { return []string{"198.51.100.10"}, nil })
	svc.SetHTTPDoer(&mockHTTPDoerFunc{fn: func(req *http.Request) (*http.Response, error) {
		hdr := http.Header{}
		if strings.HasPrefix(req.URL.Path, "/cdn-bridge") {
			hdr.Set("X-CDN-Route", "xray")
		} else {
			hdr.Set("X-CDN-Route", "tgwebproxy")
		}
		return &http.Response{StatusCode: http.StatusOK, Header: hdr, Body: http.NoBody}, nil
	}})

	// 1. Preflight: Direct Telegram Web Proxy on KeenDNS when Keenetic SSLPort=8443 -> non-blocking warning.
	svc.SetKeenDNS(&mockKeenDNSOperator{disc: serveringress.KeenDNSDiscovery{
		State:               "supported",
		BaseFQDN:            "home.keenetic.pro",
		AccessMode:          "cloud",
		SSLEnabled:          true,
		SSLPort:             8443,
		SSLPortCloudAllowed: true,
	}})
	pf := svc.Preflight(ctx, WizardPlanRequest{
		Kind:          "tgwebproxy",
		Scenario:      "cdn_http",
		ConnectionWay: "direct",
		PublicDomain:  "tg.home.keenetic.pro",
		KeenDNSLabel:  "tg",
	})
	if !pf.CanProceed || !pf.HasWarnings {
		t.Fatalf("expected non-blocking warning in preflight, got canProceed=%v hasWarnings=%v checks=%+v", pf.CanProceed, pf.HasWarnings, pf.Checks)
	}
	if !hasPreflightCheck(pf.Checks, "keendns_ssl_port_tg_web", CheckStatusWarning) {
		t.Fatalf("expected keendns_ssl_port_tg_web warning, got %+v", pf.Checks)
	}

	// 2. Preflight: External CDN for Telegram Web Proxy with KeenDNS origin on matching port 8443 -> no tg_web or origin mismatch warning.
	pfCDN := svc.Preflight(ctx, WizardPlanRequest{
		Kind:          "tgwebproxy",
		Scenario:      "cdn_http",
		ConnectionWay: "external_https",
		PublicDomain:  "tg.example.com",
		OriginHost:    "tg.home.keenetic.pro",
		OriginScheme:  "https",
		OriginPort:    8443,
		KeenDNSLabel:  "tg",
	})
	if hasPreflightCheck(pfCDN.Checks, "keendns_ssl_port_tg_web", CheckStatusWarning) ||
		hasPreflightCheck(pfCDN.Checks, "keendns_ssl_port_origin_mismatch", CheckStatusWarning) {
		t.Fatalf("expected no SSL port mismatch for external CDN with originPort=8443, got %+v", pfCDN.Checks)
	}

	// 3. Preflight: Cloud mode + non-cloud port 4443 + originPort mismatch -> both warnings emitted.
	svc.SetKeenDNS(&mockKeenDNSOperator{disc: serveringress.KeenDNSDiscovery{
		State:               "supported",
		BaseFQDN:            "home.keenetic.pro",
		AccessMode:          "cloud",
		SSLEnabled:          true,
		SSLPort:             4443,
		SSLPortCloudAllowed: false,
	}})
	pfBadCloud := svc.Preflight(ctx, WizardPlanRequest{
		Kind:          "xray",
		ConnectionWay: "external_https",
		PublicDomain:  "vpn.example.com",
		OriginHost:    "connect.home.keenetic.pro",
		OriginScheme:  "https",
		OriginPort:    443,
		Path:          "/cdn-bridge/",
	})
	if !hasPreflightCheck(pfBadCloud.Checks, "keendns_ssl_port_cloud", CheckStatusWarning) ||
		!hasPreflightCheck(pfBadCloud.Checks, "keendns_ssl_port_origin_mismatch", CheckStatusWarning) {
		t.Fatalf("expected cloud port + origin mismatch warnings, got %+v", pfBadCloud.Checks)
	}

	// 3b. Preflight: OriginScheme="" with explicit OriginHost normalizes to HTTP (matches BuildDesiredConfig) -> no HTTPS origin mismatch;
	//     OriginScheme="https" with OriginPort=0 normalizes to DispatcherPort (9009) -> warns against SSLPort=4443.
	pfHTTPOrig := svc.Preflight(ctx, WizardPlanRequest{
		Kind:          "xray",
		ConnectionWay: "external_https",
		PublicDomain:  "vpn.example.com",
		OriginHost:    "connect.home.keenetic.pro",
		OriginScheme:  "",
		OriginPort:    9009,
		Path:          "/cdn-bridge/",
	})
	if hasPreflightCheck(pfHTTPOrig.Checks, "keendns_ssl_port_origin_mismatch", CheckStatusWarning) {
		t.Fatalf("expected no HTTPS origin mismatch when OriginScheme is empty (HTTP), got %+v", pfHTTPOrig.Checks)
	}
	pfZeroOrigPort := svc.Preflight(ctx, WizardPlanRequest{
		Kind:          "xray",
		ConnectionWay: "external_https",
		PublicDomain:  "vpn.example.com",
		OriginHost:    "connect.home.keenetic.pro",
		OriginScheme:  "https",
		OriginPort:    0,
		Path:          "/cdn-bridge/",
	})
	if !hasPreflightCheck(pfZeroOrigPort.Checks, "keendns_ssl_port_origin_mismatch", CheckStatusWarning) {
		t.Fatalf("expected origin mismatch when OriginScheme=https and OriginPort=0 (effective 9009 != 4443), got %+v", pfZeroOrigPort.Checks)
	}

	// 3c. Preflight: Kind="both" direct on KeenDNS with separate non-KeenDNS TgPublicDomain must NOT emit keendns_ssl_port_tg_web;
	//     omitted ConnectionWay with non-KeenDNS PublicDomain + KeenDNS HTTPS OriginHost is classified as external CDN (matches verify).
	pfBothSepTg := svc.Preflight(ctx, WizardPlanRequest{
		Kind:           "both",
		Scenario:       "cdn_http",
		ConnectionWay:  "direct",
		KeenDNSLabel:   "vless",
		PublicDomain:   "vless.home.keenetic.pro",
		PublicPort:     4443,
		TgPublicDomain: "tg.example.com",
		Path:           "/cdn-bridge/",
	})
	if hasPreflightCheck(pfBothSepTg.Checks, "keendns_ssl_port_tg_web", CheckStatusWarning) {
		t.Fatalf("expected NO keendns_ssl_port_tg_web when TgPublicDomain is non-KeenDNS, got %+v", pfBothSepTg.Checks)
	}
	pfOmittedWay := svc.Preflight(ctx, WizardPlanRequest{
		Kind:         "xray",
		PublicDomain: "vpn.example.com",
		OriginHost:   "vless.home.keenetic.pro",
		OriginScheme: "https",
		OriginPort:   443,
		Path:         "/cdn-bridge/",
	})
	if !hasPreflightCheck(pfOmittedWay.Checks, "keendns_ssl_port_origin_mismatch", CheckStatusWarning) {
		t.Fatalf("expected keendns_ssl_port_origin_mismatch when ConnectionWay omitted for non-KeenDNS domain + KeenDNS HTTPS origin, got %+v", pfOmittedWay.Checks)
	}
	pfMixedExt := svc.Preflight(ctx, WizardPlanRequest{
		Kind:          "xray",
		ConnectionWay: "external_https",
		PublicDomain:  "cdn.example.com, vless.home.keenetic.pro",
		PublicPort:    443,
		Path:          "/cdn-bridge/",
	})
	if !hasPreflightCheck(pfMixedExt.Checks, "keendns_ssl_port_vless_mismatch", CheckStatusWarning) {
		t.Fatalf("expected keendns_ssl_port_vless_mismatch for mixed KeenDNS PublicDomain even under external_https, got %+v", pfMixedExt.Checks)
	}

	// 4. Verify: Telegram Web Proxy on KeenDNS with SSLPort=4443 (cloud) emits both warnings; external CDN domain emits none;
	//    disabled KeenDNS Endpoints[0] is ignored while enabled KeenDNS endpoint (even with empty PublicHostname) is checked.
	tg.cfg = tgwebproxy.PublicConfig{Enabled: true, Scenario: "cdn_http", ListenPort: 8085, PublicHostname: "tg.home.keenetic.pro"}
	tg.st = tgwebproxy.Status{WebProxyOnline: true, Port: 8085}
	checks := verifyTgChecks(t, svc)
	if checks["tg_web_keendns_ssl_port"].Status != CheckStatusWarning || checks["tg_web_keendns_ssl_port_cloud"].Status != CheckStatusWarning {
		t.Fatalf("expected tg_web_keendns_ssl_port & cloud warnings, got %+v", checks)
	}
	tg.cfg.PublicHostname = "tg.example.com"
	tg.cfg.Endpoints = nil
	checks = verifyTgChecks(t, svc)
	if _, exists := checks["tg_web_keendns_ssl_port"]; exists {
		t.Fatalf("expected no KeenDNS ssl port warning for external CDN domain, got %+v", checks["tg_web_keendns_ssl_port"])
	}
	tg.cfg.PublicHostname = "tg.home.keenetic.pro"
	tg.cfg.Endpoints = []tgwebproxy.WebProxyEndpoint{
		{ID: "ep-1", Hostname: "tg.home.keenetic.pro", Enabled: false},
		{ID: "ep-2", Hostname: "tg.example.com", Enabled: true},
	}
	checks = verifyTgChecks(t, svc)
	if _, exists := checks["tg_web_keendns_ssl_port"]; exists {
		t.Fatalf("expected disabled KeenDNS Endpoints[0] NOT to trigger warning, got %+v", checks["tg_web_keendns_ssl_port"])
	}
	tg.cfg.PublicHostname = ""
	tg.cfg.Endpoints = []tgwebproxy.WebProxyEndpoint{
		{ID: "ep-1", Hostname: "tg.example.com", Enabled: true},
		{ID: "ep-2", Hostname: "tg2.home.keenetic.pro", Enabled: true},
	}
	checks = verifyTgChecks(t, svc)
	if checks["tg_web_keendns_ssl_port"].Status != CheckStatusWarning || checks["tg_web_keendns_ssl_port"].TargetAddress != "tg2.home.keenetic.pro" {
		t.Fatalf("expected tg_web_keendns_ssl_port warning for secondary KeenDNS endpoint with empty PublicHostname, got %+v", checks["tg_web_keendns_ssl_port"])
	}
	tg.cfg.Endpoints = nil

	// 5. Verify: VLESS direct on KeenDNS port mismatch (443 vs 8443) -> warning; matching 8443 -> no warning,
	//    even when OriginHost/OriginPort carry stale 443 values on a direct endpoint.
	svc.SetKeenDNS(&mockKeenDNSOperator{disc: serveringress.KeenDNSDiscovery{
		State:               "supported",
		BaseFQDN:            "home.keenetic.pro",
		AccessMode:          "direct",
		SSLEnabled:          false, // Live KeeneticOS shape: web-UI ssl.enable=false while KeenDNS proxy HTTPS runs on ssl_port!
		SSLPort:             8443,
		SSLPortCloudAllowed: true,
	}})
	xray.cfg = vlessserver.Config{
		Enabled:       true,
		ListenPort:    9008,
		PublicDomain:  "vless.home.keenetic.pro",
		PublicPort:    443,
		ConnectionWay: "direct",
		OriginHost:    "vless.home.keenetic.pro",
		OriginScheme:  "https",
		OriginPort:    443,
		Path:          "/cdn-bridge/",
		Clients:       []vlessserver.Client{{ID: "11111111-1111-1111-1111-111111111111", Enabled: true}},
	}
	xray.st = vlessserver.Status{Configured: true, Running: true}
	repX, err := svc.Verify(ctx, "xray")
	if err != nil {
		t.Fatalf("Verify xray: %v", err)
	}
	if !hasVerifyCheck(repX.Checks, "xray_keendns_ssl_port", CheckStatusWarning) {
		t.Fatalf("expected xray_keendns_ssl_port warning for 443 vs 8443 even when SSLEnabled=false, got %+v", repX.Checks)
	}
	if hasVerifyCheck(repX.Checks, "xray_keendns_origin_port", CheckStatusWarning) {
		t.Fatalf("expected NO xray_keendns_origin_port warning on direct ConnectionWay, got %+v", repX.Checks)
	}
	xray.cfg.PublicPort = 8443
	repX2, err := svc.Verify(ctx, "xray")
	if err != nil {
		t.Fatalf("Verify xray matching port: %v", err)
	}
	if hasVerifyCheck(repX2.Checks, "xray_keendns_ssl_port", CheckStatusWarning) ||
		hasVerifyCheck(repX2.Checks, "xray_keendns_origin_port", CheckStatusWarning) {
		t.Fatalf("expected no port warnings when direct PublicPort matches SSLPort=8443, got %+v", repX2.Checks)
	}

	// 6. Verify: external_https VLESS with KeenDNS HTTPS origin and OriginPort=0 (effective dispPort 9009 != 8443) emits origin port warning;
	//    empty OriginScheme with explicit OriginHost normalizes to HTTP (matching Preflight/BuildDesiredConfig) -> no HTTPS origin warning.
	xray.cfg = vlessserver.Config{
		Enabled:       true,
		ListenPort:    9008,
		PublicDomain:  "vpn.example.com",
		PublicPort:    443,
		ConnectionWay: "external_https",
		OriginHost:    "vless.home.keenetic.pro",
		OriginScheme:  "https",
		OriginPort:    0,
		Path:          "/cdn-bridge/",
		Clients:       []vlessserver.Client{{ID: "11111111-1111-1111-1111-111111111111", Enabled: true}},
	}
	repXExt, err := svc.Verify(ctx, "xray")
	if err != nil {
		t.Fatalf("Verify xray external_https: %v", err)
	}
	if !hasVerifyCheck(repXExt.Checks, "xray_keendns_origin_port", CheckStatusWarning) {
		t.Fatalf("expected xray_keendns_origin_port warning for external_https originPort=0 (effective 9009 != 8443), got %+v", repXExt.Checks)
	}
	xray.cfg.OriginScheme = ""
	xray.cfg.OriginPort = 9009
	repXExtHTTP, err := svc.Verify(ctx, "xray")
	if err != nil {
		t.Fatalf("Verify xray external_https HTTP origin: %v", err)
	}
	if hasVerifyCheck(repXExtHTTP.Checks, "xray_keendns_origin_port", CheckStatusWarning) {
		t.Fatalf("expected NO xray_keendns_origin_port warning when OriginScheme is empty (HTTP), got %+v", repXExtHTTP.Checks)
	}

	// 6a. Verify: cfg.Endpoints with comma-separated PublicDomain (both orderings) and ep.PublicPort=0 inheriting cfg.PublicPort=8443.
	for _, csvDom := range []string{"vless.home.keenetic.pro, vpn.example.com", "vpn.example.com, vless.home.keenetic.pro"} {
		xray.cfg = vlessserver.Config{
			Enabled:    true,
			ListenPort: 9008,
			PublicPort: 443,
			Path:       "/cdn-bridge/",
			Clients:    []vlessserver.Client{{ID: "11111111-1111-1111-1111-111111111111", Enabled: true}},
			Endpoints: []vlessserver.EndpointConfig{
				{ID: "ep-1", Enabled: true, PublicDomain: csvDom, PublicPort: 0, ConnectionWay: "direct"},
			},
		}
		repCSV, err := svc.Verify(ctx, "xray")
		if err != nil {
			t.Fatalf("Verify xray CSV (%q): %v", csvDom, err)
		}
		var found *VerificationCheck
		for i := range repCSV.Checks {
			if repCSV.Checks[i].ID == "xray_keendns_ssl_port" {
				found = &repCSV.Checks[i]
			}
		}
		if found == nil || found.Status != CheckStatusWarning || found.TargetAddress != "vless.home.keenetic.pro" {
			t.Fatalf("CSV %q: expected xray_keendns_ssl_port targeting vless.home.keenetic.pro, got %+v", csvDom, repCSV.Checks)
		}
	}
	xray.cfg = vlessserver.Config{
		Enabled:    true,
		ListenPort: 9008,
		PublicPort: 8443,
		Path:       "/cdn-bridge/",
		Clients:    []vlessserver.Client{{ID: "11111111-1111-1111-1111-111111111111", Enabled: true}},
		Endpoints: []vlessserver.EndpointConfig{
			{ID: "ep-1", Enabled: true, PublicDomain: "vless.home.keenetic.pro", PublicPort: 0, ConnectionWay: "direct"},
		},
	}
	repInherit, err := svc.Verify(ctx, "xray")
	if err != nil {
		t.Fatalf("Verify xray inherit port: %v", err)
	}
	if hasVerifyCheck(repInherit.Checks, "xray_keendns_ssl_port", CheckStatusWarning) {
		t.Fatalf("expected ep.PublicPort=0 to inherit cfg.PublicPort=8443 without warning, got %+v", repInherit.Checks)
	}

	// 6b. Verify: live KeeneticOS shape (SSLEnabled=false, SSLPort=8443) still triggers Telegram Web Proxy port warning (never suppressed).
	tg.cfg = tgwebproxy.PublicConfig{Enabled: true, Scenario: "cdn_http", ListenPort: 8085, PublicHostname: "tg.home.keenetic.pro"}
	checksLiveShape := verifyTgChecks(t, svc)
	if checksLiveShape["tg_web_keendns_ssl_port"].Status != CheckStatusWarning {
		t.Fatalf("expected tg_web_keendns_ssl_port warning when SSLEnabled=false and SSLPort=8443, got %+v", checksLiveShape)
	}

	// 7. Verify("both") reads KeenDNS RCI only once across both xray and telegram checks.
	countingKD := &countingKeenDNSOperator{
		mockKeenDNSOperator: mockKeenDNSOperator{disc: serveringress.KeenDNSDiscovery{
			State:               "supported",
			BaseFQDN:            "home.keenetic.pro",
			AccessMode:          "direct",
			SSLPort:             8443,
			SSLPortCloudAllowed: true,
		}},
	}
	svc.SetKeenDNS(countingKD)
	if _, err := svc.Verify(ctx, "both"); err != nil {
		t.Fatalf("Verify both: %v", err)
	}
	if countingKD.discoverCalls != 1 {
		t.Fatalf("Verify(both) called KeenDNS Discover %d times, want 1", countingKD.discoverCalls)
	}

	// Local-only direct_fake_tls (empty DirectHost) must not trigger KeenDNS RCI reads at all.
	countingKD.discoverCalls = 0
	tg.cfg = tgwebproxy.PublicConfig{Enabled: true, Scenario: "direct_fake_tls", DirectHost: "", DirectPort: 8443, TlsDomain: "www.google.com"}
	if _, err := svc.Verify(ctx, "tgwebproxy"); err != nil {
		t.Fatalf("Verify local direct_fake_tls: %v", err)
	}
	if countingKD.discoverCalls != 0 {
		t.Fatalf("Verify(tgwebproxy) with empty DirectHost called KeenDNS Discover %d times, want 0", countingKD.discoverCalls)
	}

	// All-disabled VLESS cfg.Endpoints must not trigger KeenDNS RCI reads.
	countingKD.discoverCalls = 0
	xray.cfg = vlessserver.Config{
		Enabled:    true,
		ListenPort: 9008,
		Path:       "/cdn-bridge/",
		Clients:    []vlessserver.Client{{ID: "11111111-1111-1111-1111-111111111111", Enabled: true}},
		Endpoints: []vlessserver.EndpointConfig{
			{ID: "ep-1", Enabled: false, PublicDomain: "vless.home.keenetic.pro", PublicPort: 443, ConnectionWay: "direct"},
		},
	}
	if _, err := svc.Verify(ctx, "xray"); err != nil {
		t.Fatalf("Verify xray all-disabled endpoints: %v", err)
	}
	if countingKD.discoverCalls != 0 {
		t.Fatalf("Verify(xray) with all-disabled endpoints called KeenDNS Discover %d times, want 0", countingKD.discoverCalls)
	}

	// Preflight("tgwebproxy" dual) reads KeenDNS RCI only once across checkTelegram and checkKeenDNSSSLPort.
	countingKD.discoverCalls = 0
	_ = svc.Preflight(ctx, WizardPlanRequest{
		Kind:          "tgwebproxy",
		Scenario:      "dual",
		ConnectionWay: "direct",
		DirectHost:    "198.51.100.10",
		DirectPort:    8443,
		TlsDomain:     "www.google.com",
		PublicDomain:  "tg.home.keenetic.pro",
	})
	if countingKD.discoverCalls != 1 {
		t.Fatalf("Preflight(dual) called KeenDNS Discover %d times, want 1", countingKD.discoverCalls)
	}

	// Kind="tgwebproxy" must ignore stale TgPublicDomain and evaluate PublicDomain (parity with BuildDesiredConfig).
	repTgStale := svc.Preflight(ctx, WizardPlanRequest{
		Kind:           "tgwebproxy",
		Scenario:       "cdn_http",
		ConnectionWay:  "direct",
		PublicDomain:   "tg.home.keenetic.pro",
		TgPublicDomain: "tg.example.com",
	})
	if !hasPreflightCheck(repTgStale.Checks, "keendns_ssl_port_tg_web", CheckStatusWarning) {
		t.Fatalf("expected keendns_ssl_port_tg_web warning for Kind=tgwebproxy ignoring stale TgPublicDomain, got %+v", repTgStale.Checks)
	}
}

type countingKeenDNSOperator struct {
	mockKeenDNSOperator
	discoverCalls int
}

func (c *countingKeenDNSOperator) Discover(ctx context.Context, dispatcherPort int) (serveringress.KeenDNSDiscovery, error) {
	c.discoverCalls++
	return c.mockKeenDNSOperator.Discover(ctx, dispatcherPort)
}

type mockHTTPDoerFunc struct {
	fn func(req *http.Request) (*http.Response, error)
}

func (m *mockHTTPDoerFunc) Do(req *http.Request) (*http.Response, error) {
	return m.fn(req)
}

func hasPreflightCheck(checks []PreflightCheck, id string, st CheckStatus) bool {
	for _, c := range checks {
		if c.ID == id && c.Status == st {
			return true
		}
	}
	return false
}

func hasVerifyCheck(checks []VerificationCheck, id string, st CheckStatus) bool {
	for _, c := range checks {
		if c.ID == id && c.Status == st {
			return true
		}
	}
	return false
}
