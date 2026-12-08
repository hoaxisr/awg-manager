package vlessserver

import (
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/singbox/vlink"
)

// F987: клиент Xray на HTTP/1.1 пишет POST в соединения пула без чтения
// ответов; соединение, переставшее доставлять, держит залипание весь срок
// переиспользования. Для публикаций только с http/1.1 (KeenDNS, direct) срок
// короткий — и с xmux пресета, и без него (иначе Xray берёт умолчание
// 1800–3000 с). У h2-путей (CDN) прежний.
func TestBuildShareLinks_XmuxReuseShortForHTTP1(t *testing.T) {
	client := Client{ID: "b831381d-6324-4d53-ad4f-8cda48b30811", Remark: "t", Enabled: true}
	balanced := DefaultBalancedTuning()  // xmux включён
	low := DefaultLiveLowLatencyTuning() // xmux выключен

	for _, tc := range []struct {
		name   string
		domain string
		tuning XHTTPTuning
		want   map[string]string // формат → ожидаемый срок; "" — срока нет
	}{
		{"keendns xmux", "connect.example.crazedns.ru", balanced,
			map[string]string{"vless": "60-120", "happ": "60-120", "singbox": "60-120"}},
		{"cdn xmux", "edge.example.com", balanced,
			map[string]string{"vless": "1800-3000", "happ": "1800-3000", "singbox": "1800-3000"}},
		{"keendns default", "connect.example.crazedns.ru", low,
			map[string]string{"vless": "60-120", "happ": "60-120"}},
		{"cdn default", "edge.example.com", low,
			map[string]string{"vless": "", "happ": ""}},
	} {
		tuning := tc.tuning
		links, err := BuildShareLinks(Config{
			PublicDomain: tc.domain, PublicPort: 443, Path: "/cdn-bridge",
			Transport: "xhttp", XHTTPTuning: &tuning,
		}, client)
		if err != nil {
			t.Fatalf("%s: %v", tc.name, err)
		}
		if _, err := vlink.ParseLink(links.VlessURL); err != nil {
			t.Fatalf("%s: vlink.ParseLink: %v", tc.name, err)
		}
		out := map[string]string{"vless": links.VlessURL, "happ": links.HappJSON, "singbox": links.SingboxJSON}
		for format, want := range tc.want {
			got := ""
			for _, v := range []string{"60-120", "1800-3000"} {
				if strings.Contains(out[format], v) {
					got = v
				}
			}
			if got != want {
				t.Errorf("%s %s: reuse %q, want %q", tc.name, format, got, want)
			}
		}
	}
}
