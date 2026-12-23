package proxyutil

import (
	"net"
	"net/http"
	"reflect"
	"testing"
)

func TestIsLoopbackAddr(t *testing.T) {
	for ip, want := range map[string]bool{
		"127.0.0.1": true, "::1": true, "::ffff:127.0.0.1": true,
		"198.51.100.1": false, "2001:db8::1": false,
	} {
		if got := isLoopbackAddr(&net.TCPAddr{IP: net.ParseIP(ip), Port: 9009}); got != want {
			t.Errorf("%s: %v, ждали %v", ip, got, want)
		}
	}
	if isLoopbackAddr(nil) {
		t.Error("nil принят за loopback")
	}
}

func TestRemoveHopByHop(t *testing.T) {
	h := http.Header{
		"Connection":        {"X-Drop, upgrade", "X-Awgm-Proxy-Hop"},
		"Upgrade":           {"websocket"},
		"Te":                {"trailers"},
		"Transfer-Encoding": {"chunked"},
		"X-Drop":            {"1"},
		"X-Awgm-Proxy-Hop":  {"mux:1"},
		"X-Stay":            {"1"},
	}
	RemoveHopByHop(h, HopHeader)
	if want := (http.Header{"X-Awgm-Proxy-Hop": {"mux:1"}, "X-Stay": {"1"}}); !reflect.DeepEqual(h, want) {
		t.Errorf("осталось %v, ждали %v", h, want)
	}
}

func TestClientIP(t *testing.T) {
	tests := []struct {
		name, remote string
		h            map[string]string
		want         string
	}{
		{"порядок заголовков", "192.0.2.1:5", map[string]string{"CF-Connecting-IP": "203.0.113.1", "X-Real-IP": "203.0.113.2"}, "203.0.113.1"},
		{"первый из списка", "192.0.2.1:5", map[string]string{"X-Forwarded-For": "203.0.113.3, 198.51.100.1"}, "203.0.113.3"},
		{"негодный пропущен", "192.0.2.1:5", map[string]string{"X-Real-IP": "unknown", "X-Forwarded-For": "203.0.113.3"}, "203.0.113.3"},
		{"адрес соединения", "[2001:db8::1]:5", nil, "2001:db8::1"},
		{"не определён", "@", nil, ""},
	}
	for _, tc := range tests {
		r := &http.Request{RemoteAddr: tc.remote, Header: http.Header{}}
		for k, v := range tc.h {
			r.Header.Set(k, v)
		}
		if got := ClientIP(r); got != tc.want {
			t.Errorf("%s: %q, ждали %q", tc.name, got, tc.want)
		}
	}
}
