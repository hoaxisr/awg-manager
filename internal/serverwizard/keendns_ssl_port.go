package serverwizard

import (
	"fmt"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/serveringress"
)

type keenDNSSSLPortEndpoint struct {
	PublicDomains  []string
	PublicPort     int
	ConnectionWay  string
	OriginHost     string
	OriginScheme   string
	OriginPort     int
	KeenDNSLabel   string
	CdnProfileID   string
	DispatcherPort int
	CheckVless     bool
	CheckTgWeb     bool
}

type keenDNSSSLPortEval struct {
	UsesKeenDNS        bool
	CloudPortBad       bool
	TgWebDirectHost    string
	VlessMismatchHost  string
	VlessMismatchPort  int
	OriginMismatchHost string
	OriginMismatchPort int
}

// evaluateKeenDNSSSLPort applies one shared set of rules and origin defaults
// (matching BuildDesiredConfig) across both Preflight and Verify.
func evaluateKeenDNSSSLPort(
	disc *serveringress.KeenDNSDiscovery,
	endpoints []keenDNSSSLPortEndpoint,
	tgWebDomains []string,
) keenDNSSSLPortEval {
	var out keenDNSSSLPortEval
	if disc == nil || disc.State != "supported" || disc.SSLPort <= 0 {
		return out
	}

	for _, h := range tgWebDomains {
		if isRouterKeenDNSHost(h, disc) {
			out.TgWebDirectHost = h
			out.UsesKeenDNS = true
			break
		}
	}

	for _, ep := range endpoints {
		kdLabel := strings.ToLower(strings.TrimSpace(ep.KeenDNSLabel))
		var firstPubKD string
		for _, h := range ep.PublicDomains {
			if isRouterKeenDNSHost(h, disc) {
				firstPubKD = h
				break
			}
		}
		pubIsKD := firstPubKD != ""

		cw := strings.ToLower(strings.TrimSpace(ep.ConnectionWay))
		cdnProf := strings.ToLower(strings.TrimSpace(ep.CdnProfileID))
		isExternalCDN := cw == "external_https" || cw == "cdn" ||
			(cw == "" && ((len(ep.PublicDomains) > 0 && !pubIsKD) || strings.HasPrefix(cdnProf, "cdn_")))

		originHost := strings.TrimSpace(ep.OriginHost)
		originScheme := strings.ToLower(strings.TrimSpace(ep.OriginScheme))
		// Match BuildDesiredConfig: an explicit OriginHost with empty scheme defaults
		// to HTTP, while a KeenDNS label without an explicit OriginHost uses HTTPS.
		originUsesHTTPS := originScheme == "https" || (originScheme == "" && originHost == "" && kdLabel != "")
		originIsKD := isRouterKeenDNSHost(originHost, disc)
		effectiveOriginIsKD := isExternalCDN && (originIsKD || (kdLabel != "" && originHost == "")) && originUsesHTTPS

		if kdLabel != "" || pubIsKD || effectiveOriginIsKD {
			out.UsesKeenDNS = true
		}

		if ep.CheckTgWeb && out.TgWebDirectHost == "" && len(tgWebDomains) == 0 && kdLabel != "" && !isExternalCDN {
			out.TgWebDirectHost = kdLabel + "." + disc.BaseFQDN
			out.UsesKeenDNS = true
		}

		if ep.CheckVless && (pubIsKD || (!isExternalCDN && kdLabel != "")) && out.VlessMismatchPort == 0 {
			pubPort := ep.PublicPort
			if pubPort <= 0 {
				pubPort = 443
			}
			if pubPort != disc.SSLPort {
				out.VlessMismatchPort = pubPort
				out.VlessMismatchHost = firstPubKD
				if out.VlessMismatchHost == "" {
					out.VlessMismatchHost = disc.BaseFQDN
				}
			}
		}

		if effectiveOriginIsKD && out.OriginMismatchPort == 0 {
			effOriginPort := ep.OriginPort
			if effOriginPort <= 0 {
				if originHost != "" {
					if ep.DispatcherPort > 0 {
						effOriginPort = ep.DispatcherPort
					} else {
						effOriginPort = 9009
					}
				} else {
					effOriginPort = 443
				}
			}
			if effOriginPort != disc.SSLPort {
				out.OriginMismatchPort = effOriginPort
				out.OriginMismatchHost = originHost
				if out.OriginMismatchHost == "" {
					out.OriginMismatchHost = disc.BaseFQDN
				}
			}
		}
	}

	out.CloudPortBad = out.UsesKeenDNS &&
		strings.EqualFold(disc.AccessMode, "cloud") &&
		!serveringress.IsKeenDNSCloudHTTPSPort(disc.SSLPort)
	return out
}

func keenDNSCloudPortWarningMessage(sslPort int) string {
	return fmt.Sprintf("На Keenetic задан HTTPS-порт %d, но облачный режим KeenDNS поддерживает только порты 443, 5083, 5443, 8083, 8443, 65083", sslPort)
}

func keenDNSTgWebPortWarningTexts(sslPort int, host string) (msg, remediation string) {
	target := "домену KeenDNS"
	if strings.TrimSpace(host) != "" {
		target = strings.TrimSpace(host)
	}
	msg = fmt.Sprintf("На Keenetic изменён порт HTTPS (%d вместо 443): клиенты Telegram Web Proxy подключаются строго на порт 443 и не смогут подключиться напрямую к %s", sslPort, target)
	remediation = fmt.Sprintf("Верните HTTPS-порт 443 в настройках Keenetic (ip http ssl port 443), либо используйте внешний CDN с origin на порт %d, либо переключитесь на прямой MTProto.", sslPort)
	return msg, remediation
}
