// Package proxyutil — общее для наших HTTP-прокси внутри роутера: диспетчера
// входящих (:9009) и мультиплексора Telegram (:8085).
package proxyutil

import (
	"net/http"
	"net/netip"
	"slices"
	"strings"
)

// HopHeader — метка пройденных прокси, по ней ловится петля.
const HopHeader = "X-Awgm-Proxy-Hop"

// HeaderHasToken сообщает, есть ли token в списке через запятую.
func HeaderHasToken(h http.Header, key, token string) bool {
	for _, v := range h.Values(key) {
		for _, part := range strings.Split(v, ",") {
			if strings.EqualFold(strings.TrimSpace(part), token) {
				return true
			}
		}
	}
	return false
}

// RemoveHopByHop удаляет заголовки одного перехода, как httputil.ReverseProxy:
// названные в Connection и стандартные. Заголовки из keep клиент через
// Connection удалить не может.
func RemoveHopByHop(h http.Header, keep ...string) {
	for _, v := range h.Values("Connection") {
	next:
		for _, name := range strings.Split(v, ",") {
			name = strings.TrimSpace(name)
			for _, k := range keep {
				if strings.EqualFold(name, k) {
					continue next
				}
			}
			h.Del(name)
		}
	}
	for _, name := range []string{
		"Connection",
		"Keep-Alive",
		"Proxy-Authenticate",
		"Proxy-Authorization",
		"Proxy-Connection",
		"Te",
		"Trailer",
		"Trailers",
		"Transfer-Encoding",
		"Upgrade",
	} {
		h.Del(name)
	}
}

// RemoveForwarded удаляет сведения о клиенте и узле, пришедшие от отправителя;
// ReverseProxy перед Rewrite делает то же.
func RemoveForwarded(h http.Header) {
	for _, name := range []string{"Forwarded", "X-Forwarded-For", "X-Forwarded-Host", "X-Forwarded-Proto"} {
		h.Del(name)
	}
}

// cdnNets — узлы CDN, чьему заголовку CF-Connecting-IP можно верить.
// Источник: https://www.cloudflare.com/ips-v4 и https://www.cloudflare.com/ips-v6,
// взято 25.12.2026. Клиенты узла не из списка считаются под одним адресом узла,
// а не получают отказ. Другие CDN сюда — только с опубликованным списком и
// заголовком, который их узел всегда ставит сам.
var cdnNets = func() (nets []netip.Prefix) {
	for _, s := range []string{
		"173.245.48.0/20", "103.21.244.0/22", "103.22.200.0/22", "103.31.4.0/22",
		"141.101.64.0/18", "108.162.192.0/18", "190.93.240.0/20", "188.114.96.0/20",
		"197.234.240.0/22", "198.41.128.0/17", "162.158.0.0/15", "104.16.0.0/13",
		"104.24.0.0/14", "172.64.0.0/13", "131.0.72.0/22",
		"2400:cb00::/32", "2606:4700::/32", "2803:f800::/32", "2405:b500::/32",
		"2405:8100::/32", "2a06:98c0::/29", "2c0f:f248::/32",
	} {
		nets = append(nets, netip.MustParsePrefix(s))
	}
	return nets
}()

// ClientIP — адрес клиента для учёта: у запроса с узла CDN — тот, что сообщил
// узел, у остальных — адрес соединения; "" — не определён. Всегда один IP:
// списка tproxy не принимает.
//
// Публикации KeenDNS приходят с адреса самого роутера, и настоящего адреса его
// nginx не передаёт: все они — один клиент. Предел на каждого держит сам nginx
// (limit_conn и limit_req), но по адресу своего соединения: при прямом доступе
// это адрес клиента, за CDN — адрес узла, общий для его клиентов. Какой адрес
// nginx видит в облачном режиме KeenDNS, не проверено.
func ClientIP(r *http.Request) string {
	conn, err := netip.ParseAddrPort(r.RemoteAddr)
	if err != nil {
		return ""
	}
	peer := conn.Addr().Unmap().WithZone("")
	if slices.ContainsFunc(cdnNets, func(n netip.Prefix) bool { return n.Contains(peer) }) {
		if ip, err := netip.ParseAddr(strings.TrimSpace(r.Header.Get("CF-Connecting-IP"))); err == nil {
			return ip.Unmap().WithZone("").String()
		}
	}
	return peer.String()
}
