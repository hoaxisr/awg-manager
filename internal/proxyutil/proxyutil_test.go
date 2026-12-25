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
	all := map[string]string{"CF-Connecting-IP": "203.0.113.1", "X-Real-IP": "203.0.113.2", "X-Forwarded-For": "203.0.113.3"}
	cf := func(v string) map[string]string { return map[string]string{"CF-Connecting-IP": v} }
	tests := []struct {
		name, remote string
		h            map[string]string
		want         string
	}{
		{"узел CDN", "172.71.1.2:5", all, "203.0.113.1"},
		{"узел CDN, IPv6", "[2606:4700::1]:5", cf("2001:DB8:0::1"), "2001:db8::1"},
		{"узел CDN на двухстековом слушателе", "[::ffff:172.71.1.2]:5", cf("203.0.113.1"), "203.0.113.1"},
		{"узел CDN без заголовка", "172.71.1.2:5", map[string]string{"X-Forwarded-For": "203.0.113.3"}, "172.71.1.2"},
		{"узел CDN, негодное значение", "172.71.1.2:5", cf("unknown"), "172.71.1.2"},
		{"прямое соединение", "192.0.2.1:5", all, "192.0.2.1"},
		{"nginx роутера, loopback", "127.0.0.1:5", all, "127.0.0.1"},
		{"nginx роутера, адрес LAN", "192.168.0.1:5", all, "192.168.0.1"},
		{"адрес соединения", "[2001:db8::1]:5", nil, "2001:db8::1"},
		{"не определён", "@", all, ""},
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
