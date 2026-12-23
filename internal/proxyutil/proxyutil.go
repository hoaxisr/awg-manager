// Package proxyutil — общее для наших HTTP-прокси внутри роутера: диспетчера
// входящих (:9009) и мультиплексора Telegram (:8085).
package proxyutil

import (
	"net"
	"net/http"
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

// ClientIP — адрес клиента: первый годный из заголовков, иначе адрес
// соединения; "" — не определён. Всегда один IP: списка tproxy не принимает.
func ClientIP(r *http.Request) string {
	for _, name := range []string{"CF-Connecting-IP", "X-Real-IP", "X-Forwarded-For"} {
		first, _, _ := strings.Cut(r.Header.Get(name), ",")
		if first = strings.TrimSpace(first); net.ParseIP(first) != nil {
			return first
		}
	}
	if host, _, err := net.SplitHostPort(r.RemoteAddr); err == nil && net.ParseIP(host) != nil {
		return host
	}
	return ""
}
