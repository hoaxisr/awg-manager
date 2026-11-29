package serverwizard

import (
	"context"
	"crypto/tls"
	"crypto/x509"
	"errors"
	"fmt"
	"net"
	"net/http"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/cdndispatcher"
	"github.com/hoaxisr/awg-manager/internal/serveringress"
	"github.com/hoaxisr/awg-manager/internal/serverwizard/egress"
	"github.com/hoaxisr/awg-manager/internal/tgwebproxy"
	"github.com/hoaxisr/awg-manager/internal/vlessserver"
)

// TLSCertProbeFunc probes TLS certificate validity (hostname, validity window, chain) for a specific FQDN.
// Returns status ("ready", "pending", "invalid", "not_checked") and any verification error.
type TLSCertProbeFunc func(ctx context.Context, fqdn string) (string, error)

// VerifyLeafAndChainForFQDN strictly verifies that peerCerts contain a valid leaf certificate for fqdn:
// - non-empty certificate chain
// - current time within NotBefore..NotAfter
// - leaf.VerifyHostname(fqdn)
// - leaf.Verify(x509.VerifyOptions{DNSName: fqdn, Intermediates: ..., Roots: roots, CurrentTime: now})
func VerifyLeafAndChainForFQDN(fqdn string, peerCerts []*x509.Certificate, roots *x509.CertPool, now time.Time) error {
	fqdn = strings.TrimSpace(strings.TrimSuffix(fqdn, "."))
	if fqdn == "" {
		return errors.New("empty FQDN for certificate verification")
	}
	if len(peerCerts) == 0 || peerCerts[0] == nil {
		return fmt.Errorf("no peer certificate presented for %s", fqdn)
	}
	leaf := peerCerts[0]
	if now.IsZero() {
		now = time.Now()
	}
	if now.Before(leaf.NotBefore) {
		return fmt.Errorf("certificate for %s is not valid before %s", fqdn, leaf.NotBefore.UTC().Format(time.RFC3339))
	}
	if now.After(leaf.NotAfter) {
		return fmt.Errorf("certificate for %s expired at %s", fqdn, leaf.NotAfter.UTC().Format(time.RFC3339))
	}
	if err := leaf.VerifyHostname(fqdn); err != nil {
		return fmt.Errorf("certificate hostname mismatch for %s: %w", fqdn, err)
	}
	intermediates := x509.NewCertPool()
	for _, ic := range peerCerts[1:] {
		if ic != nil {
			intermediates.AddCert(ic)
		}
	}
	opts := x509.VerifyOptions{
		DNSName:       fqdn,
		Intermediates: intermediates,
		Roots:         roots,
		CurrentTime:   now,
	}
	if _, err := leaf.Verify(opts); err != nil {
		return fmt.Errorf("certificate chain verification failed for %s: %w", fqdn, err)
	}
	return nil
}

// DialAndVerifyFQDNCertificatePort connects to fqdn on port (defaulting to 443)
// with TLS verification enabled and validates hostname, expiration, and chain.
func DialAndVerifyFQDNCertificatePort(ctx context.Context, fqdn string, port int, roots *x509.CertPool) (string, error) {
	fqdn = strings.TrimSpace(strings.TrimSuffix(fqdn, "."))
	if fqdn == "" {
		return "not_checked", errors.New("empty FQDN")
	}
	if port <= 0 || port > 65535 {
		port = 443
	}
	return DialAndVerifyFQDNCertificate(ctx, fqdn, net.JoinHostPort(fqdn, strconv.Itoa(port)), roots)
}

// DialAndVerifyFQDNCertificate connects to addr (or fqdn:443 if addr is empty) with TLS verification enabled
// (InsecureSkipVerify: false, ServerName: fqdn) and validates hostname, expiration, and chain.
func DialAndVerifyFQDNCertificate(ctx context.Context, fqdn string, addr string, roots *x509.CertPool) (string, error) {
	fqdn = strings.TrimSpace(strings.TrimSuffix(fqdn, "."))
	if fqdn == "" {
		return "not_checked", errors.New("empty FQDN")
	}
	target := strings.TrimSpace(addr)
	if target == "" {
		target = net.JoinHostPort(fqdn, "443")
	}

	probeCtx, cancel := context.WithTimeout(ctx, 2*time.Second)
	defer cancel()

	dialer := &tls.Dialer{
		NetDialer: &net.Dialer{Timeout: 1500 * time.Millisecond},
		Config: &tls.Config{
			ServerName:         fqdn,
			InsecureSkipVerify: false,
			RootCAs:            roots,
			MinVersion:         tls.VersionTLS12,
		},
	}
	conn, err := dialer.DialContext(probeCtx, "tcp", target)
	if err != nil {
		var hostErr x509.HostnameError
		var certInvErr x509.CertificateInvalidError
		var unkAuthErr x509.UnknownAuthorityError
		if errors.As(err, &hostErr) || errors.As(err, &certInvErr) || errors.As(err, &unkAuthErr) || strings.Contains(strings.ToLower(err.Error()), "x509:") || strings.Contains(strings.ToLower(err.Error()), "tls:") {
			return "invalid", err
		}
		return "not_checked", err
	}
	defer conn.Close()

	tlsConn, ok := conn.(*tls.Conn)
	if !ok {
		return "not_checked", errors.New("connection is not a TLS connection")
	}
	state := tlsConn.ConnectionState()
	if err := VerifyLeafAndChainForFQDN(fqdn, state.PeerCertificates, roots, time.Now()); err != nil {
		return "invalid", err
	}
	return "ready", nil
}

const (
	VerificationScopeRouterAndDNS = "router_and_dns"
	VerificationScopeNote         = "Проверка выполняется с самого роутера: проверяются DNS-записи публичных доменов, готовность локальных служб, маршрутизация входящих подключений (:9009) и маршрут выхода трафика. Доступность снаружи через внешнюю сеть или мобильного оператора проверяется отдельно при подключении клиента."
)

// Verify executes post-configuration readiness and diagnostic checks without exposing secrets.
func (s *WizardService) Verify(ctx context.Context, kind string) (VerificationReport, error) {
	kind = strings.TrimSpace(kind)
	if kind != "xray" && kind != "tgwebproxy" && kind != "both" {
		return VerificationReport{}, fmt.Errorf("%w: unsupported verification kind: %s", ErrInvalidRequest, kind)
	}

	fp := ""
	if s.fingerprint != nil {
		fp = s.fingerprint.Compute(ctx)
	}

	var checks []VerificationCheck
	switch kind {
	case "xray":
		s.verifyXray(ctx, &checks)
	case "tgwebproxy":
		s.verifyTelegram(ctx, &checks)
	case "both":
		xrayEnabled := s.xray != nil && s.xray.GetConfig().Enabled
		tgEnabled := s.tg != nil && s.tg.GetConfig().Enabled
		if xrayEnabled && !tgEnabled {
			s.verifyXray(ctx, &checks)
			checks = append(checks, VerificationCheck{
				ID:      "tg_service_disabled",
				Service: "tg_mtproto",
				Title:   "Прокси Telegram",
				Status:  CheckStatusOK,
				Message: "Сервис не включён (проверка пропущена)",
			})
		} else if tgEnabled && !xrayEnabled {
			checks = append(checks, VerificationCheck{
				ID:      "xray_service_disabled",
				Service: "xray",
				Title:   "Сервер VLESS (XHTTP)",
				Status:  CheckStatusOK,
				Message: "Сервис не включён (проверка пропущена)",
			})
			s.verifyTelegram(ctx, &checks)
		} else {
			s.verifyXray(ctx, &checks)
			s.verifyTelegram(ctx, &checks)
		}
	}

	overall := CheckStatusOK
	for _, c := range checks {
		if c.Status == CheckStatusBlocked {
			overall = CheckStatusBlocked
			break
		}
		if c.Status == CheckStatusWarning && overall == CheckStatusOK {
			overall = CheckStatusWarning
		}
	}

	return VerificationReport{
		Kind:             kind,
		CheckedAt:        time.Now().UTC().Format(time.RFC3339),
		StateFingerprint: fp,
		Scope:            VerificationScopeRouterAndDNS,
		ScopeNote:        VerificationScopeNote,
		OverallStatus:    overall,
		Checks:           checks,
	}, nil
}

func (s *WizardService) verifyXray(ctx context.Context, checks *[]VerificationCheck) {
	if s.xray == nil {
		*checks = append(*checks, VerificationCheck{
			ID:          "xray_service",
			Service:     "xray",
			Title:       "Сервер VLESS (XHTTP)",
			Status:      CheckStatusBlocked,
			Category:    VerifyCategoryHTTPOrigin,
			Message:     "Служба VLESS (XHTTP) не инициализирована",
			Remediation: "Перезапустите awg-manager или примените настройку через мастер.",
		})
		return
	}

	cfg := s.xray.GetConfig()
	st := s.xray.GetStatus()
	listenPort := cfg.ListenPort
	if listenPort <= 0 {
		listenPort = 9008
	}
	dispPort := cfg.DispatcherPort
	if dispPort <= 0 {
		dispPort = 9009
	}
	pathPrefix := cdndispatcher.NormalizePathPrefix(cfg.Path)
	localTarget := fmt.Sprintf("127.0.0.1:%d", listenPort)

	// 1. Local VLESS listener check
	if !cfg.Enabled || !st.Running {
		*checks = append(*checks, VerificationCheck{
			ID:            "xray_listener",
			Service:       "xray",
			Title:         "Локальный сервер VLESS (XHTTP)",
			Status:        CheckStatusBlocked,
			Category:      VerifyCategoryHTTPOrigin,
			Message:       fmt.Sprintf("Сервер VLESS (XHTTP) остановлен (ожидается порт %d)", listenPort),
			Remediation:   "Включите сервер VLESS (XHTTP) или запустите мастер настройки.",
			TargetAddress: localTarget,
		})
	} else if err := s.probeTCP(localTarget); err != nil {
		cat := VerifyCategoryHTTPOrigin
		if isTimeoutError(err) {
			cat = VerifyCategoryTimeout
		}
		*checks = append(*checks, VerificationCheck{
			ID:            "xray_listener",
			Service:       "xray",
			Title:         "Локальный сервер VLESS (XHTTP)",
			Status:        CheckStatusBlocked,
			Category:      cat,
			Message:       fmt.Sprintf("Локальный порт %s не отвечает на подключение", localTarget),
			Remediation:   "Проверьте журнал ошибок сервера VLESS (XHTTP) и отсутствие конфликта портов.",
			TargetAddress: localTarget,
		})
	} else {
		*checks = append(*checks, VerificationCheck{
			ID:            "xray_listener",
			Service:       "xray",
			Title:         "Локальный сервер VLESS (XHTTP)",
			Status:        CheckStatusOK,
			Message:       fmt.Sprintf("Сервер принимает подключения на %s", localTarget),
			TargetAddress: localTarget,
		})
	}

	// 2. Active client credentials check (zero secret leakage)
	activeClients := 0
	for _, c := range cfg.Clients {
		if c.Enabled && strings.TrimSpace(c.ID) != "" {
			activeClients++
		}
	}
	if activeClients == 0 {
		*checks = append(*checks, VerificationCheck{
			ID:          "xray_auth",
			Service:     "xray",
			Title:       "Учётные записи клиентов VLESS",
			Status:      CheckStatusBlocked,
			Category:    VerifyCategoryAuth,
			Message:     "Нет ни одного активного клиента VLESS",
			Remediation: "Добавьте или включите хотя бы одного клиента в карточке сервера VLESS (XHTTP).",
		})
	} else {
		*checks = append(*checks, VerificationCheck{
			ID:      "xray_auth",
			Service: "xray",
			Title:   "Учётные записи клиентов VLESS",
			Status:  CheckStatusOK,
			Message: fmt.Sprintf("Активных профилей клиентов: %d", activeClients),
		})
	}

	// 3. Dispatcher (:9009) origin route check + 4. DNS resolution check for each configured domain
	domains := SplitPublicHostnames(cfg.PublicDomain)
	dispTarget := fmt.Sprintf("127.0.0.1:%d%s", dispPort, pathPrefix)
	if len(domains) == 0 {
		*checks = append(*checks, VerificationCheck{
			ID:          "xray_dispatcher",
			Service:     "dispatcher",
			Title:       "Маршрут входящих подключений (:9009)",
			Status:      CheckStatusBlocked,
			Category:    VerifyCategoryHTTPOrigin,
			Message:     "Не указан публичный домен для маршрутизации VLESS (XHTTP)",
			Remediation: "Укажите публичный домен в настройках сервера VLESS (XHTTP).",
		})
	} else {
		for idx, domain := range domains {
			dispID := "xray_dispatcher"
			dispTitle := "Маршрут входящих подключений (:9009)"
			dnsID := "xray_dns"
			dnsTitle := "DNS публичного домена VLESS"
			if len(domains) > 1 {
				dispID = fmt.Sprintf("xray_dispatcher_%d", idx+1)
				dispTitle = fmt.Sprintf("Маршрут входящих подключений (:9009) — %s", domain)
				dnsID = fmt.Sprintf("xray_dns_%d", idx+1)
				dnsTitle = fmt.Sprintf("DNS публичного домена VLESS — %s", domain)
			}

			routeHdr, err := s.probeDispatcherRoute(ctx, dispPort, domain, pathPrefix)
			if err != nil {
				cat := VerifyCategoryHTTPOrigin
				if isTimeoutError(err) {
					cat = VerifyCategoryTimeout
				}
				*checks = append(*checks, VerificationCheck{
					ID:            dispID,
					Service:       "dispatcher",
					Title:         dispTitle,
					Status:        CheckStatusBlocked,
					Category:      cat,
					Message:       fmt.Sprintf("Диспетчер (:%d) недоступен для домена %s", dispPort, domain),
					Remediation:   "Убедитесь, что служба входящих подключений (:9009) запущена.",
					TargetAddress: dispTarget,
				})
			} else if routeHdr != "xray" {
				*checks = append(*checks, VerificationCheck{
					ID:            dispID,
					Service:       "dispatcher",
					Title:         dispTitle,
					Status:        CheckStatusBlocked,
					Category:      VerifyCategoryHTTPOrigin,
					Message:       fmt.Sprintf("Запрос к %s%s не направляется в VLESS (получен маршрут %q)", domain, pathPrefix, routeHdr),
					Remediation:   "Проверьте правила доменов во «Входящих подключениях (:9009)» и совпадение пути сервиса.",
					TargetAddress: dispTarget,
				})
			} else {
				*checks = append(*checks, VerificationCheck{
					ID:            dispID,
					Service:       "dispatcher",
					Title:         dispTitle,
					Status:        CheckStatusOK,
					Message:       fmt.Sprintf("Запросы %s%s корректно направляются на VLESS (:%d)", domain, pathPrefix, listenPort),
					TargetAddress: dispTarget,
				})
			}

			s.verifyDomainDNS(ctx, dnsID, "xray", dnsTitle, domain, checks)
		}
	}

	// 4b. KeenDNS HTTPS port compatibility check
	s.verifyXrayKeenDNSSSLPort(ctx, cfg, domains, checks)

	// 5. Egress readiness check
	s.verifyXrayEgress(ctx, cfg.OutboundMode, cfg.OutboundInterface, checks)
}

func (s *WizardService) verifyXrayKeenDNSSSLPort(ctx context.Context, cfg vlessserver.Config, domains []string, checks *[]VerificationCheck) {
	if s.keendns == nil {
		return
	}
	if len(domains) == 0 && strings.TrimSpace(cfg.OriginHost) == "" && len(cfg.Endpoints) == 0 {
		return
	}
	disc := s.DiscoverKeenDNS(ctx)
	if disc.State != "supported" || disc.SSLPort <= 0 {
		return
	}

	type epView struct {
		publicDomain  string
		publicPort    int
		connectionWay string
		originHost    string
		originScheme  string
		originPort    int
	}
	var views []epView
	if len(cfg.Endpoints) > 0 {
		for _, ep := range cfg.Endpoints {
			if !ep.Enabled {
				continue
			}
			epPort := ep.PublicPort
			if epPort <= 0 {
				epPort = cfg.PublicPort
			}
			epDomains := SplitPublicHostnames(ep.PublicDomain)
			if len(epDomains) > 0 {
				for _, d := range epDomains {
					views = append(views, epView{
						publicDomain:  d,
						publicPort:    epPort,
						connectionWay: ep.ConnectionWay,
						originHost:    ep.OriginHost,
						originScheme:  ep.OriginScheme,
						originPort:    ep.OriginPort,
					})
				}
			} else if strings.TrimSpace(ep.OriginHost) != "" {
				views = append(views, epView{
					publicPort:    epPort,
					connectionWay: ep.ConnectionWay,
					originHost:    ep.OriginHost,
					originScheme:  ep.OriginScheme,
					originPort:    ep.OriginPort,
				})
			}
		}
	} else {
		for _, d := range domains {
			views = append(views, epView{
				publicDomain:  d,
				publicPort:    cfg.PublicPort,
				connectionWay: cfg.ConnectionWay,
				originHost:    cfg.OriginHost,
				originScheme:  cfg.OriginScheme,
				originPort:    cfg.OriginPort,
			})
		}
		if len(views) == 0 && strings.TrimSpace(cfg.OriginHost) != "" {
			views = append(views, epView{
				connectionWay: cfg.ConnectionWay,
				originHost:    cfg.OriginHost,
				originScheme:  cfg.OriginScheme,
				originPort:    cfg.OriginPort,
			})
		}
	}

	var usesKD bool
	var directMismatchHost string
	var directMismatchPort int
	var originMismatchHost string
	var originMismatchPort int
	for _, v := range views {
		pubIsKD := isRouterKeenDNSHost(v.publicDomain, &disc)
		cw := strings.ToLower(strings.TrimSpace(v.connectionWay))
		isExternalCDN := cw == "external_https" || cw == "cdn" || (cw == "" && !pubIsKD)
		origScheme := strings.ToLower(strings.TrimSpace(v.originScheme))
		origHTTPS := origScheme == "" || origScheme == "https"
		origIsKD := isExternalCDN && isRouterKeenDNSHost(v.originHost, &disc) && origHTTPS
		if !pubIsKD && !origIsKD {
			continue
		}
		usesKD = true
		if pubIsKD && directMismatchPort == 0 {
			p := v.publicPort
			if p <= 0 {
				p = 443
			}
			if p != disc.SSLPort {
				directMismatchHost = v.publicDomain
				directMismatchPort = p
			}
		}
		if origIsKD && originMismatchPort == 0 {
			op := v.originPort
			if op <= 0 {
				op = 443
			}
			if op != disc.SSLPort {
				originMismatchHost = v.originHost
				originMismatchPort = op
			}
		}
	}
	if !usesKD {
		return
	}

	if strings.EqualFold(disc.AccessMode, "cloud") && !serveringress.IsKeenDNSCloudHTTPSPort(disc.SSLPort) {
		*checks = append(*checks, VerificationCheck{
			ID:            "xray_keendns_ssl_port_cloud",
			Service:       "xray",
			Title:         "Порт HTTPS для облака KeenDNS (VLESS)",
			Status:        CheckStatusWarning,
			Category:      VerifyCategoryTLS,
			Message:       fmt.Sprintf("На Keenetic задан HTTPS-порт %d, но облачный режим KeenDNS поддерживает только порты 443, 5083, 5443, 8083, 8443, 65083", disc.SSLPort),
			Remediation:   "Задайте в Keenetic один из поддерживаемых HTTPS-портов (рекомендуется 443) или переведите KeenDNS в режим «Прямой доступ».",
			TargetAddress: disc.BaseFQDN,
		})
	}
	if directMismatchPort > 0 {
		*checks = append(*checks, VerificationCheck{
			ID:            "xray_keendns_ssl_port",
			Service:       "xray",
			Title:         "Порт VLESS и HTTPS-порт Keenetic",
			Status:        CheckStatusWarning,
			Category:      VerifyCategoryTLS,
			Message:       fmt.Sprintf("В профиле VLESS указан публичный порт %d, а Keenetic принимает HTTPS на порту %d", directMismatchPort, disc.SSLPort),
			Remediation:   fmt.Sprintf("Укажите публичный порт %d в настройках VLESS или верните HTTPS-порт %d на Keenetic.", disc.SSLPort, directMismatchPort),
			TargetAddress: directMismatchHost,
		})
	}
	if originMismatchPort > 0 {
		*checks = append(*checks, VerificationCheck{
			ID:            "xray_keendns_origin_port",
			Service:       "xray",
			Title:         "Порт источника (Origin) и HTTPS-порт Keenetic",
			Status:        CheckStatusWarning,
			Category:      VerifyCategoryTLS,
			Message:       fmt.Sprintf("Порт источника VLESS (%d) не совпадает с HTTPS-портом Keenetic (%d)", originMismatchPort, disc.SSLPort),
			Remediation:   fmt.Sprintf("Обновите порт источника на %d в настройках CDN и VLESS.", disc.SSLPort),
			TargetAddress: originMismatchHost,
		})
	}
}

func (s *WizardService) verifyTelegram(ctx context.Context, checks *[]VerificationCheck) {
	if s.tg == nil {
		*checks = append(*checks, VerificationCheck{
			ID:          "tg_service",
			Service:     "tg_mtproto",
			Title:       "Прокси Telegram",
			Status:      CheckStatusBlocked,
			Category:    VerifyCategoryHTTPOrigin,
			Message:     "Служба прокси Telegram не инициализирована",
			Remediation: "Перезапустите awg-manager или примените настройку через мастер.",
		})
		return
	}

	cfg := s.tg.GetConfig()
	st := s.tg.GetStatus()
	scenario := cfg.Scenario
	if scenario == "" {
		scenario = "dual"
	}

	var kdDisc *serveringress.KeenDNSDiscovery
	if s.keendns != nil {
		d := s.DiscoverKeenDNS(ctx)
		kdDisc = &d
	}

	// 1. MTProto (direct / Fake-TLS) check — independent from Web Proxy
	if scenario == "direct_fake_tls" || scenario == "dual" {
		directPort := cfg.DirectPort
		if directPort <= 0 {
			directPort = 8443
		}
		directTarget := fmt.Sprintf("127.0.0.1:%d", directPort)
		if !st.DirectOnline {
			*checks = append(*checks, VerificationCheck{
				ID:            "tg_mtproto_listener",
				Service:       "tg_mtproto",
				Title:         "Telegram: MTProto (прямое подключение)",
				Status:        CheckStatusBlocked,
				Category:      VerifyCategoryHTTPOrigin,
				Message:       fmt.Sprintf("Служба MTProto на порту %d не запущена", directPort),
				Remediation:   "Проверьте параметры прямого хоста и домена маскировки TLS, затем перезапустите службу.",
				TargetAddress: directTarget,
			})
		} else if err := s.probeTCP(directTarget); err != nil {
			cat := VerifyCategoryHTTPOrigin
			if isTimeoutError(err) {
				cat = VerifyCategoryTimeout
			}
			*checks = append(*checks, VerificationCheck{
				ID:            "tg_mtproto_listener",
				Service:       "tg_mtproto",
				Title:         "Telegram: MTProto (прямое подключение)",
				Status:        CheckStatusBlocked,
				Category:      cat,
				Message:       fmt.Sprintf("Локальный порт MTProto (%s) не отвечает на TCP-подключение", directTarget),
				Remediation:   "Убедитесь, что порт не занят другим процессом и служба MTProto активна.",
				TargetAddress: directTarget,
			})
		} else if strings.TrimSpace(cfg.TlsDomain) != "" && ValidateTlsDomain(cfg.TlsDomain) != nil {
			*checks = append(*checks, VerificationCheck{
				ID:            "tg_mtproto_listener",
				Service:       "tg_mtproto",
				Title:         "Telegram: MTProto (прямое подключение)",
				Status:        CheckStatusBlocked,
				Category:      VerifyCategoryTLS,
				Message:       "Не задан корректный домен маскировки TLS (Fake-TLS SNI)",
				Remediation:   "Укажите корректный домен маскировки TLS в настройках Telegram.",
				TargetAddress: directTarget,
			})
		} else {
			effectiveSNI := tgwebproxy.EffectiveTlsDomain(cfg.TlsDomain)
			*checks = append(*checks, VerificationCheck{
				ID:            "tg_mtproto_listener",
				Service:       "tg_mtproto",
				Title:         "Telegram: MTProto (прямое подключение)",
				Status:        CheckStatusOK,
				Message:       fmt.Sprintf("Локальный порт MTProto (%d) принимает TCP-подключения; домен Fake-TLS SNI задан (%s). Внешняя доступность порта из интернета проверяется клиентом.", directPort, effectiveSNI),
				TargetAddress: directTarget,
			})
		}

		directHost := strings.TrimSpace(cfg.DirectHost)
		v6FWState := tgwebproxy.DirectWANFirewallNotApplicable
		if directHost != "" {
			v6FWState, _ = s.checkDirectWANFirewallV6(directPort)
			if isCloudKeenDNSHost(directHost, kdDisc) {
				lookupFn := s.lookupHost
				if lookupFn == nil {
					lookupFn = net.DefaultResolver.LookupHost
				}
				dnsCtx, cancel := context.WithTimeout(ctx, 2*time.Second)
				addrs, lookupErr := lookupFn(dnsCtx, directHost)
				cancel()
				msg := fmt.Sprintf("Домен %s работает в облачном режиме KeenDNS (только HTTP/HTTPS). Прямое TCP-подключение MTProto через облачный KeenDNS невозможно.", directHost)
				if lookupErr == nil && len(addrs) > 0 {
					msg = fmt.Sprintf("Домен %s работает в облачном режиме KeenDNS (разрешается на облачный HTTP/HTTPS-прокси %s). Прямое TCP-подключение MTProto через облачный KeenDNS невозможно.", directHost, addrs[0])
				}
				*checks = append(*checks, VerificationCheck{
					ID:            "tg_mtproto_dns",
					Service:       "tg_mtproto",
					Title:         "DNS прямого адреса MTProto",
					Status:        CheckStatusBlocked,
					Category:      VerifyCategoryDNS,
					Message:       msg,
					Remediation:   "Переведите KeenDNS в режим «Прямой доступ» на белом IP, укажите другой прямой IP/домен либо переключите Telegram на режим «Веб-мост (через домен)».",
					TargetAddress: directHost,
				})
			} else if serveringress.IsPrivateOrCGNATIP(directHost) {
				*checks = append(*checks, VerificationCheck{
					ID:            "tg_mtproto_host",
					Service:       "tg_mtproto",
					Title:         "Прямой адрес MTProto",
					Status:        CheckStatusWarning,
					Category:      VerifyCategoryDNS,
					Message:       fmt.Sprintf("Прямой адрес MTProto (%s) относится к приватной/CGNAT подсети и недоступен клиентам из интернета.", directHost),
					Remediation:   "Укажите внешний белый IP/прямой домен либо переключитесь на «Веб-мост (через домен)».",
					TargetAddress: directHost,
				})
			} else {
				addrs := []string{directHost}
				if net.ParseIP(directHost) == nil {
					addrs = s.verifyDomainDNS(ctx, "tg_mtproto_dns", "tg_mtproto", "DNS прямого адреса MTProto", directHost, checks)
				}
				verifyDirectHostAddrs(directHost, addrs, kdDisc, v6FWState, checks)
			}
		}

		if directHost != "" && kdDisc != nil && kdDisc.WANPrivate {
			wanTarget := strings.TrimSpace(kdDisc.WANAddress)
			wanMsg := fmt.Sprintf("На WAN-интерфейсе роутера серый (приватный/CGNAT) адрес — прямые входящие TCP-подключения MTProto на порт %d из интернета недоступны без проброса порта с внешнего белого IP/VPS.", directPort)
			if wanTarget != "" {
				wanMsg = fmt.Sprintf("На WAN-интерфейсе роутера серый (приватный/CGNAT) адрес %s — прямые входящие TCP-подключения MTProto на порт %d из интернета недоступны без проброса порта с внешнего белого IP/VPS.", wanTarget, directPort)
			}
			*checks = append(*checks, VerificationCheck{
				ID:            "tg_mtproto_wan_ip",
				Service:       "tg_mtproto",
				Title:         "Внешний WAN-адрес для MTProto",
				Status:        CheckStatusWarning,
				Category:      VerifyCategoryFirewall,
				Message:       wanMsg,
				Remediation:   "Для роутера с серым IP используйте «Веб-мост (через домен)» через облако KeenDNS либо настройте проброс TCP-порта с внешнего белого IP/VPS.",
				TargetAddress: wanTarget,
			})
		}

		*checks = append(*checks, s.verifyDirectWANFirewall(directHost, directPort, st.DirectWANError, v6FWState))
	}

	// 2. Web connection (CDN / Web Proxy + :9009 dispatcher) — independent from MTProto
	if scenario == "cdn_http" || scenario == "dual" {
		webPort := cfg.ListenPort
		if webPort <= 0 {
			webPort = 8085
		}
		webTarget := fmt.Sprintf("127.0.0.1:%d", webPort)
		if !st.WebProxyOnline {
			*checks = append(*checks, VerificationCheck{
				ID:            "tg_web_listener",
				Service:       "tg_web",
				Title:         "Telegram: Веб-подключение (локальная служба)",
				Status:        CheckStatusBlocked,
				Category:      VerifyCategoryHTTPOrigin,
				Message:       fmt.Sprintf("Веб-прокси Telegram на порту %d не запущен", webPort),
				Remediation:   "Включите веб-прокси Telegram или перезапустите службу.",
				TargetAddress: webTarget,
			})
		} else if err := s.probeTCP(webTarget); err != nil {
			cat := VerifyCategoryHTTPOrigin
			if isTimeoutError(err) {
				cat = VerifyCategoryTimeout
			}
			*checks = append(*checks, VerificationCheck{
				ID:            "tg_web_listener",
				Service:       "tg_web",
				Title:         "Telegram: Веб-подключение (локальная служба)",
				Status:        CheckStatusBlocked,
				Category:      cat,
				Message:       fmt.Sprintf("Порт веб-прокси (%s) не отвечает", webTarget),
				Remediation:   "Проверьте состояние процесса tproxy-server и порт 8085.",
				TargetAddress: webTarget,
			})
		} else {
			*checks = append(*checks, VerificationCheck{
				ID:            "tg_web_listener",
				Service:       "tg_web",
				Title:         "Telegram: Веб-подключение (локальная служба)",
				Status:        CheckStatusOK,
				Message:       fmt.Sprintf("Веб-прокси принимает запросы на %s", webTarget),
				TargetAddress: webTarget,
			})
		}

		tgDomains := SplitPublicHostnames(cfg.PublicHostname)
		dispPort := 9009
		dispTarget := fmt.Sprintf("127.0.0.1:%d/", dispPort)
		if len(tgDomains) == 0 {
			*checks = append(*checks, VerificationCheck{
				ID:          "tg_web_dispatcher",
				Service:     "tg_web",
				Title:       "Telegram: Маршрут входящих подключений (:9009)",
				Status:      CheckStatusBlocked,
				Category:    VerifyCategoryHTTPOrigin,
				Message:     "Не указан публичный домен для веб-подключения Telegram",
				Remediation: "Укажите публичный домен в настройках Telegram.",
			})
		} else {
			for idx, pubHost := range tgDomains {
				dispID := "tg_web_dispatcher"
				dispTitle := "Telegram: Маршрут входящих подключений (:9009)"
				dnsID := "tg_web_dns"
				dnsTitle := "DNS публичного домена Telegram"
				if len(tgDomains) > 1 {
					dispID = fmt.Sprintf("tg_web_dispatcher_%d", idx+1)
					dispTitle = fmt.Sprintf("Telegram: Маршрут входящих подключений (:9009) — %s", pubHost)
					dnsID = fmt.Sprintf("tg_web_dns_%d", idx+1)
					dnsTitle = fmt.Sprintf("DNS публичного домена Telegram — %s", pubHost)
				}

				routeHdr, err := s.probeDispatcherRoute(ctx, dispPort, pubHost, "/")
				if err != nil {
					cat := VerifyCategoryHTTPOrigin
					if isTimeoutError(err) {
						cat = VerifyCategoryTimeout
					}
					*checks = append(*checks, VerificationCheck{
						ID:            dispID,
						Service:       "tg_web",
						Title:         dispTitle,
						Status:        CheckStatusBlocked,
						Category:      cat,
						Message:       fmt.Sprintf("Диспетчер (:%d) недоступен для домена %s", dispPort, pubHost),
						Remediation:   "Убедитесь, что служба входящих подключений (:9009) включена.",
						TargetAddress: dispTarget,
					})
				} else if routeHdr != "tgwebproxy" {
					*checks = append(*checks, VerificationCheck{
						ID:            dispID,
						Service:       "tg_web",
						Title:         dispTitle,
						Status:        CheckStatusBlocked,
						Category:      VerifyCategoryHTTPOrigin,
						Message:       fmt.Sprintf("Запрос к %s/ не направляется в веб-прокси Telegram (маршрут %q)", pubHost, routeHdr),
						Remediation:   "Включите маршрут Telegram для домена во «Входящих подключениях (:9009)».",
						TargetAddress: dispTarget,
					})
				} else {
					*checks = append(*checks, VerificationCheck{
						ID:            dispID,
						Service:       "tg_web",
						Title:         dispTitle,
						Status:        CheckStatusOK,
						Message:       fmt.Sprintf("Запросы к %s/ корректно направляются в веб-прокси (:%d)", pubHost, webPort),
						TargetAddress: dispTarget,
					})
				}

				s.verifyDomainDNS(ctx, dnsID, "tg_web", dnsTitle, pubHost, checks)
			}
		}

		var activeTgWebDomains []string
		if len(cfg.Endpoints) > 0 {
			for _, ep := range cfg.Endpoints {
				if !ep.Enabled {
					continue
				}
				for _, h := range SplitPublicHostnames(ep.Hostname) {
					if !slices.Contains(activeTgWebDomains, h) {
						activeTgWebDomains = append(activeTgWebDomains, h)
					}
				}
			}
		} else {
			activeTgWebDomains = tgDomains
		}
		verifyTelegramWebKeenDNSSSLPort(activeTgWebDomains, kdDisc, checks)
	}

	// 3. Telegram Egress readiness check
	if len(cfg.Upstreams) > 0 {
		s.verifyTelegramUpstreams(ctx, tgwebproxy.UpstreamSpecsFromPublic(cfg.Upstreams), checks)
	} else {
		s.verifyTelegramEgress(ctx, cfg.UpstreamDevice, checks)
	}
}

func (s *WizardService) verifyXrayEgress(ctx context.Context, mode, iface string, checks *[]VerificationCheck) {
	if egress.IsLegacyEgress(mode) || egress.IsLegacyEgress(iface) {
		*checks = append(*checks, VerificationCheck{
			ID:          "xray_egress",
			Service:     "egress",
			Title:       "Маршрут выхода трафика VLESS",
			Status:      CheckStatusBlocked,
			Category:    VerifyCategoryEgress,
			Message:     egress.LegacyEgressLabel(),
			Remediation: "Выберите прямой выход (WAN), конкретный туннель или правила маршрутизации (AWGM Route).",
		})
		return
	}

	egressID := "direct"
	if mode == "router" {
		egressID = "firc:router"
	} else if mode == "interface" && iface != "" {
		egressID = iface
	}

	if s.egress != nil {
		res, err := s.egress.Resolve(ctx, egress.ResolveRequest{
			ServerKind: "xray",
			EgressID:   egressID,
		})
		if err != nil {
			*checks = append(*checks, VerificationCheck{
				ID:          "xray_egress",
				Service:     "egress",
				Title:       "Маршрут выхода трафика VLESS",
				Status:      CheckStatusBlocked,
				Category:    VerifyCategoryEgress,
				Message:     fmt.Sprintf("Маршрут выхода недоступен: %v", err),
				Remediation: "Проверьте активность выбранного туннеля или правил маршрутизации (AWGM Route).",
			})
			return
		}
		msg := "Прямой выход в интернет (WAN) активен"
		if res.Mode == "router" {
			msg = "Используются правила маршрутизации (AWGM Route)"
		} else if res.Mode == "interface" {
			msg = fmt.Sprintf("Используется туннельный интерфейс %s", res.Interface)
		}
		*checks = append(*checks, VerificationCheck{
			ID:      "xray_egress",
			Service: "egress",
			Title:   "Маршрут выхода трафика VLESS",
			Status:  CheckStatusOK,
			Message: msg,
		})
		return
	}

	if mode == "router" && s.egress == nil {
		*checks = append(*checks, VerificationCheck{
			ID:          "xray_egress",
			Service:     "egress",
			Title:       "Маршрут выхода трафика VLESS",
			Status:      CheckStatusBlocked,
			Category:    VerifyCategoryEgress,
			Message:     "Невозможно подтвердить готовность правил маршрутизации (AWGM Route): провайдер состояния не подключён",
			Remediation: "Проверьте работу службы AWGM Route или выберите прямой выход (WAN).",
		})
		return
	}

	*checks = append(*checks, VerificationCheck{
		ID:      "xray_egress",
		Service: "egress",
		Title:   "Маршрут выхода трафика VLESS",
		Status:  CheckStatusOK,
		Message: "Маршрут выхода готов",
	})
}

func (s *WizardService) verifyTelegramEgress(ctx context.Context, upstream string, checks *[]VerificationCheck) {
	upstream = strings.TrimSpace(upstream)
	if upstream == "" || upstream == "direct" {
		*checks = append(*checks, VerificationCheck{
			ID:      "tg_egress",
			Service: "egress",
			Title:   "Маршрут выхода трафика Telegram",
			Status:  CheckStatusOK,
			Message: "Прямой выход в интернет (WAN) активен",
		})
		return
	}
	if egress.IsLegacyEgress(upstream) {
		*checks = append(*checks, VerificationCheck{
			ID:          "tg_egress",
			Service:     "egress",
			Title:       "Маршрут выхода трафика Telegram",
			Status:      CheckStatusBlocked,
			Category:    VerifyCategoryEgress,
			Message:     egress.LegacyEgressLabel(),
			Remediation: "Выберите прямой выход (WAN) или активный туннель.",
		})
		return
	}
	if s.egress != nil {
		res, err := s.egress.Resolve(ctx, egress.ResolveRequest{
			ServerKind: "tgwebproxy",
			EgressID:   upstream,
		})
		if err != nil {
			*checks = append(*checks, VerificationCheck{
				ID:          "tg_egress",
				Service:     "egress",
				Title:       "Маршрут выхода трафика Telegram",
				Status:      CheckStatusBlocked,
				Category:    VerifyCategoryEgress,
				Message:     fmt.Sprintf("Интерфейс выхода %s недоступен: %v", upstream, err),
				Remediation: "Проверьте состояние выбранного туннеля или переключите выход на прямой (WAN).",
			})
			return
		}
		*checks = append(*checks, VerificationCheck{
			ID:      "tg_egress",
			Service: "egress",
			Title:   "Маршрут выхода трафика Telegram",
			Status:  CheckStatusOK,
			Message: fmt.Sprintf("Используется туннельный интерфейс %s", res.Interface),
		})
		return
	}
	*checks = append(*checks, VerificationCheck{
		ID:      "tg_egress",
		Service: "egress",
		Title:   "Маршрут выхода трафика Telegram",
		Status:  CheckStatusOK,
		Message: fmt.Sprintf("Используется интерфейс %s", upstream),
	})
}

func (s *WizardService) verifyTelegramUpstreams(ctx context.Context, upstreams []tgwebproxy.UpstreamSpec, checks *[]VerificationCheck) {
	norm := tgwebproxy.NormalizeUpstreams(upstreams)
	var enabled []tgwebproxy.UpstreamSpec
	for _, u := range norm {
		if u.Enabled {
			enabled = append(enabled, u)
		}
	}
	if len(enabled) == 0 {
		*checks = append(*checks, VerificationCheck{
			ID:          "tg_egress",
			Service:     "egress",
			Title:       "Выходные каналы трафика Telegram",
			Status:      CheckStatusBlocked,
			Category:    VerifyCategoryEgress,
			Message:     "Не включён ни один выходной upstream-канал",
			Remediation: "Включите хотя бы один канал (Direct или SOCKS5) в настройках выхода Telegram.",
		})
		return
	}

	okCount := 0
	var okLabels, badLabels []string
	for _, u := range enabled {
		if u.Type == tgwebproxy.UpstreamTypeSocks5 {
			label := fmt.Sprintf("SOCKS5 %s", u.Address)
			dialFn := s.dialTimeout
			if dialFn == nil {
				dialFn = net.DialTimeout
			}
			conn, err := dialFn("tcp", u.Address, 1500*time.Millisecond)
			if err != nil {
				badLabels = append(badLabels, fmt.Sprintf("%s (%v)", label, err))
				continue
			}
			_ = conn.Close()
			okCount++
			okLabels = append(okLabels, fmt.Sprintf("%s (вес %d)", label, u.Weight))
			continue
		}

		dev := strings.TrimSpace(u.Device)
		if dev == "" || dev == "direct" {
			okCount++
			okLabels = append(okLabels, fmt.Sprintf("Direct WAN (вес %d)", u.Weight))
			continue
		}
		if s.egress != nil {
			res, err := s.egress.Resolve(ctx, egress.ResolveRequest{
				ServerKind: "tgwebproxy",
				EgressID:   dev,
			})
			if err != nil {
				badLabels = append(badLabels, fmt.Sprintf("%s (%v)", dev, err))
				continue
			}
			okCount++
			okLabels = append(okLabels, fmt.Sprintf("%s (вес %d)", res.Interface, u.Weight))
			continue
		}
		okCount++
		okLabels = append(okLabels, fmt.Sprintf("%s (вес %d)", dev, u.Weight))
	}

	switch {
	case okCount == len(enabled):
		*checks = append(*checks, VerificationCheck{
			ID:      "tg_egress",
			Service: "egress",
			Title:   "Выходные каналы трафика Telegram",
			Status:  CheckStatusOK,
			Message: fmt.Sprintf("Все активные каналы (%d) готовы: %s", okCount, strings.Join(okLabels, ", ")),
		})
	case okCount > 0:
		*checks = append(*checks, VerificationCheck{
			ID:          "tg_egress",
			Service:     "egress",
			Title:       "Выходные каналы трафика Telegram",
			Status:      CheckStatusWarning,
			Category:    VerifyCategoryEgress,
			Message:     fmt.Sprintf("Доступно %d из %d каналов (%s); недоступны: %s", okCount, len(enabled), strings.Join(okLabels, ", "), strings.Join(badLabels, "; ")),
			Remediation: "Проверьте недоступные туннели или SOCKS5-прокси — сейчас работает резервный канал.",
		})
	default:
		*checks = append(*checks, VerificationCheck{
			ID:          "tg_egress",
			Service:     "egress",
			Title:       "Выходные каналы трафика Telegram",
			Status:      CheckStatusBlocked,
			Category:    VerifyCategoryEgress,
			Message:     fmt.Sprintf("Все выбранные каналы недоступны: %s", strings.Join(badLabels, "; ")),
			Remediation: "Проверьте туннели/SOCKS5-прокси или добавьте прямой канал WAN.",
		})
	}
}

func (s *WizardService) verifyDomainDNS(ctx context.Context, id, service, title, domain string, checks *[]VerificationCheck) []string {
	lookupFn := s.lookupHost
	if lookupFn == nil {
		lookupFn = net.DefaultResolver.LookupHost
	}
	dnsCtx, cancel := context.WithTimeout(ctx, 2*time.Second)
	defer cancel()

	addrs, err := lookupFn(dnsCtx, domain)
	if err != nil || len(addrs) == 0 {
		cat := VerifyCategoryDNS
		if err != nil && isTimeoutError(err) {
			cat = VerifyCategoryTimeout
		}
		*checks = append(*checks, VerificationCheck{
			ID:            id,
			Service:       service,
			Title:         title,
			Status:        CheckStatusWarning,
			Category:      cat,
			Message:       fmt.Sprintf("Не удалось разрешить DNS-имя %s с роутера", domain),
			Remediation:   "Проверьте наличие A/AAAA или CNAME записи для домена у вашего DNS/CDN провайдера.",
			TargetAddress: domain,
		})
		return nil
	}

	*checks = append(*checks, VerificationCheck{
		ID:            id,
		Service:       service,
		Title:         title,
		Status:        CheckStatusOK,
		Message:       fmt.Sprintf("Домен %s успешно разрешается (%s)", domain, addrs[0]),
		TargetAddress: domain,
	})
	return addrs
}

func (s *WizardService) verifyDirectWANFirewall(directHost string, port int, lastSyncErr string, v6State tgwebproxy.DirectWANFirewallState) VerificationCheck {
	chk := VerificationCheck{
		ID:            "tg_mtproto_wan_firewall",
		Service:       "tg_mtproto",
		Title:         "WAN-фаервол для порта MTProto",
		TargetAddress: fmt.Sprintf("0.0.0.0:%d", port),
	}
	if directHost == "" {
		chk.Status = CheckStatusNotApplicable
		chk.Message = fmt.Sprintf("TCP-порт %d на WAN не открывается: прямой адрес не задан, MTProto доступен только из локальной сети", port)
		return chk
	}
	state, err := s.checkDirectWANFirewall(port)
	switch state {
	case tgwebproxy.DirectWANFirewallOpen:
		chk.Status = CheckStatusOK
		if v6State == tgwebproxy.DirectWANFirewallOpen {
			chk.Message = fmt.Sprintf("TCP-порт %d открыт в WAN-фаерволе роутера для входящих подключений MTProto (IPv4 и IPv6)", port)
		} else {
			chk.Message = fmt.Sprintf("TCP-порт %d открыт в WAN-фаерволе роутера для входящих подключений MTProto", port)
		}
	case tgwebproxy.DirectWANFirewallNotApplicable:
		chk.Status = CheckStatusNotApplicable
		chk.Message = "Проверка WAN-фаервола Keenetic неприменима в этой среде (каталог /opt/etc/ndm/netfilter.d отсутствует)"
	case tgwebproxy.DirectWANFirewallUnknown:
		chk.Status = CheckStatusWarning
		chk.Category = VerifyCategoryFirewall
		chk.Message = "Не удалось проверить правила WAN-фаервола Keenetic"
		if err != nil {
			chk.Message += ": " + err.Error()
		}
		chk.Remediation = "Проверьте доступность iptables и права доступа к каталогу /opt/etc/ndm/netfilter.d, затем повторите проверку."
	default:
		chk.Status = CheckStatusWarning
		chk.Category = VerifyCategoryFirewall
		chk.Message = fmt.Sprintf("TCP-порт %d не обнаружен в правилах WAN-фаервола Keenetic", port)
		if lastSyncErr != "" {
			chk.Message += ": " + lastSyncErr
		}
		chk.Remediation = "Перепримените настройки в мастере или перезапустите прокси Telegram для автоматического открытия порта."
	}
	return chk
}

// verifyDirectHostAddrs сверяет адреса прямого хоста с WAN и проверяет IPv6:
// если порт на WAN открыт и в ip6tables (и IPv6 KeenDNS не в облачном режиме),
// предупреждение не требуется; иначе выводится точная рекомендация с учётом KeenDNS.
func verifyDirectHostAddrs(host string, addrs []string, disc *serveringress.KeenDNSDiscovery, v6FWState tgwebproxy.DirectWANFirewallState, checks *[]VerificationCheck) {
	var v4, v6 []string
	isName := net.ParseIP(host) == nil
	for _, a := range addrs {
		ip := net.ParseIP(a)
		switch {
		case ip == nil:
		case ip.To4() == nil:
			v6 = append(v6, ip.String())
		default:
			v4 = append(v4, ip.String())
		}
	}
	isRouterKD := isRouterKeenDNSHost(host, disc)
	isKD := isKeenDNSHost(host, disc)
	if len(v6) > 0 {
		switch {
		case isName && disc != nil && isRouterKD && strings.EqualFold(strings.TrimSpace(disc.KeenDNSAccess6), "cloud"):
			*checks = append(*checks, VerificationCheck{
				ID:            "tg_mtproto_dns_ipv6",
				Service:       "tg_mtproto",
				Title:         "IPv6 прямого адреса MTProto",
				Status:        CheckStatusWarning,
				Category:      VerifyCategoryFirewall,
				Message:       fmt.Sprintf("Для домена KeenDNS %s IPv6 работает в облачном режиме (только HTTP/HTTPS): прямое подключение MTProto по IPv6 через облако невозможно", host),
				Remediation:   "Отключите IPv6 на WAN в настройках Keenetic или укажите белый IPv4-адрес роутера напрямую вместо домена.",
				TargetAddress: host,
			})
		case v6FWState == tgwebproxy.DirectWANFirewallOpen:
			// Dual-stack listener + open ip6tables rule: IPv6 clients can connect directly.
		case isName && isKD:
			remediation := "Удалить AAAA-запись у домена KeenDNS вручную нельзя. Перезапустите прокси Telegram для синхронизации правил ip6tables (если провайдер выдаёт рабочий IPv6); иначе отключите IPv6 на WAN в Keenetic или укажите белый IPv4-адрес роутера напрямую."
			if v6FWState == tgwebproxy.DirectWANFirewallNotApplicable {
				remediation = "Удалить AAAA-запись у домена KeenDNS вручную нельзя. Если провайдер выдаёт рабочий IPv6 — установите ip6tables (opkg install ip6tables) и перезапустите прокси Telegram; иначе отключите IPv6 на WAN в Keenetic или укажите белый IPv4-адрес роутера напрямую."
			}
			*checks = append(*checks, VerificationCheck{
				ID:            "tg_mtproto_dns_ipv6",
				Service:       "tg_mtproto",
				Title:         "IPv6 прямого адреса MTProto",
				Status:        CheckStatusWarning,
				Category:      VerifyCategoryFirewall,
				Message:       fmt.Sprintf("У домена KeenDNS %s есть AAAA-запись (IPv6), но порт на WAN открыт только для IPv4 (нет правила ip6tables): клиенты с IPv6 могут не подключиться", host),
				Remediation:   remediation,
				TargetAddress: host,
			})
		default:
			remediation := "Перезапустите прокси Telegram для синхронизации правил ip6tables (если провайдер выдаёт рабочий IPv6); иначе уберите AAAA-запись или укажите адрес только с IPv4."
			if v6FWState == tgwebproxy.DirectWANFirewallNotApplicable {
				remediation = "Установите ip6tables (opkg install ip6tables) и перезапустите прокси, если провайдер выдаёт рабочий IPv6; иначе уберите AAAA-запись или укажите адрес только с IPv4."
			}
			*checks = append(*checks, VerificationCheck{
				ID:            "tg_mtproto_dns_ipv6",
				Service:       "tg_mtproto",
				Title:         "IPv6 прямого адреса MTProto",
				Status:        CheckStatusWarning,
				Category:      VerifyCategoryFirewall,
				Message:       fmt.Sprintf("У прямого адреса %s есть IPv6, но порт на WAN открыт только для IPv4 (правило ip6tables не активно): клиенты с IPv6 могут не подключиться", host),
				Remediation:   remediation,
				TargetAddress: host,
			})
		}
	}
	if !isName || disc == nil || disc.WANPrivate {
		return
	}
	wan := net.ParseIP(strings.TrimSpace(disc.WANAddress))
	if wan == nil || len(v4) == 0 || slices.Contains(v4, wan.String()) {
		return
	}
	*checks = append(*checks, VerificationCheck{
		ID:            "tg_mtproto_dns_wan",
		Service:       "tg_mtproto",
		Title:         "Прямой адрес MTProto и WAN роутера",
		Status:        CheckStatusWarning,
		Category:      VerifyCategoryDNS,
		Message:       fmt.Sprintf("Домен %s указывает на %s, а адрес WAN роутера — %s", host, strings.Join(v4, ", "), wan),
		Remediation:   "Исправьте A-запись. Если трафик намеренно идёт через внешний адрес (VPS, проброс), предупреждение можно не учитывать.",
		TargetAddress: host,
	})
}

func verifyTelegramWebKeenDNSSSLPort(tgDomains []string, disc *serveringress.KeenDNSDiscovery, checks *[]VerificationCheck) {
	if disc == nil || disc.State != "supported" || disc.SSLPort <= 0 {
		return
	}
	var matchedHost string
	for _, h := range tgDomains {
		if isRouterKeenDNSHost(h, disc) {
			matchedHost = h
			break
		}
	}
	if matchedHost == "" {
		return
	}
	if strings.EqualFold(disc.AccessMode, "cloud") && !serveringress.IsKeenDNSCloudHTTPSPort(disc.SSLPort) {
		*checks = append(*checks, VerificationCheck{
			ID:            "tg_web_keendns_ssl_port_cloud",
			Service:       "tg_web",
			Title:         "Порт HTTPS для облака KeenDNS",
			Status:        CheckStatusWarning,
			Category:      VerifyCategoryTLS,
			Message:       fmt.Sprintf("На Keenetic задан HTTPS-порт %d, но облачный режим KeenDNS поддерживает только порты 443, 5083, 5443, 8083, 8443, 65083", disc.SSLPort),
			Remediation:   "Измените HTTPS-порт Keenetic на 443 (рекомендуется для Telegram Web Proxy) или один из поддерживаемых портов.",
			TargetAddress: matchedHost,
		})
	}
	if disc.SSLPort != 443 {
		*checks = append(*checks, VerificationCheck{
			ID:            "tg_web_keendns_ssl_port",
			Service:       "tg_web",
			Title:         "Порт HTTPS Keenetic для Web Proxy Telegram",
			Status:        CheckStatusWarning,
			Category:      VerifyCategoryTLS,
			Message:       fmt.Sprintf("На Keenetic изменён порт HTTPS (%d вместо 443): клиенты Telegram Web Proxy подключаются строго на порт 443 и не смогут подключиться напрямую к %s", disc.SSLPort, matchedHost),
			Remediation:   fmt.Sprintf("Верните HTTPS-порт 443 в настройках Keenetic (ip http ssl port 443), либо используйте внешний CDN с origin на порт %d, либо переключитесь на прямой MTProto.", disc.SSLPort),
			TargetAddress: matchedHost,
		})
	}
}

func (s *WizardService) probeTCP(target string) error {
	dialFn := s.dialTimeout
	if dialFn == nil {
		dialFn = net.DialTimeout
	}
	conn, err := dialFn("tcp", target, 300*time.Millisecond)
	if err != nil {
		return err
	}
	_ = conn.Close()
	return nil
}

func (s *WizardService) probeDispatcherRoute(ctx context.Context, dispPort int, host, path string) (string, error) {
	dialFn := s.dialTimeout
	if dialFn == nil {
		dialFn = net.DialTimeout
	}
	client := s.httpDoer
	if client == nil {
		client = &http.Client{
			Transport: &http.Transport{
				DisableKeepAlives: true,
				DialContext: func(dialCtx context.Context, network, addr string) (net.Conn, error) {
					return dialFn(network, addr, 300*time.Millisecond)
				},
			},
			Timeout: 600 * time.Millisecond,
		}
	}
	urlStr := fmt.Sprintf("http://127.0.0.1:%d%s", dispPort, path)
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, urlStr, nil)
	if err != nil {
		return "", err
	}
	req.Host = host
	resp, err := client.Do(req)
	if err != nil {
		return "", err
	}
	defer resp.Body.Close()
	return resp.Header.Get("X-CDN-Route"), nil
}

func isTimeoutError(err error) bool {
	if err == nil {
		return false
	}
	if ne, ok := err.(net.Error); ok && ne.Timeout() {
		return true
	}
	msg := strings.ToLower(err.Error())
	return strings.Contains(msg, "timeout") || strings.Contains(msg, "deadline exceeded")
}
