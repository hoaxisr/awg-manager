package vlessserver

import (
	"encoding/json"
	"net/url"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/singbox/vlink"
)

func TestBuildShareLinks_KeenDNSDefaultsPacketUp(t *testing.T) {
	client := Client{
		ID:          "00000000-1111-4222-8333-444444444444",
		Remark:      "Phone",
		Enabled:     true,
		FPClientID:  "fp-client-1",
		FPSecretHex: "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff",
	}

	t.Run("keendns_defaults_to_packet_up", func(t *testing.T) {
		links, err := BuildShareLinks(Config{
			PublicDomain: "connect.example.crazedns.ru",
			PublicPort:   443,
			Path:         "/cdn-bridge",
			Transport:    "xhttp",
		}, client)
		if err != nil {
			t.Fatalf("BuildShareLinks: %v", err)
		}
		u, err := url.Parse(links.VlessURL)
		if err != nil {
			t.Fatalf("url.Parse: %v", err)
		}
		// Проба 08.12: nginx KeenDNS рвёт stream-one на 60 с молчания клиента.
		if got := u.Query().Get("mode"); got != "packet-up" {
			t.Fatalf("expected KeenDNS default mode=packet-up, got %q", got)
		}
		if got := u.Query().Get("alpn"); got != "http/1.1" {
			t.Fatalf("expected alpn=http/1.1, got %q", got)
		}
		if _, err := vlink.ParseLink(links.VlessURL); err != nil {
			t.Fatalf("vlink.ParseLink failed: %v", err)
		}
	})

	t.Run("cdn_defaults_to_packet_up_and_explicit_mode_preserved", func(t *testing.T) {
		cdnLinks, err := BuildShareLinks(Config{
			PublicDomain: "edge.example.com",
			PublicPort:   443,
			Path:         "/cdn-bridge",
			Transport:    "xhttp",
		}, client)
		if err != nil {
			t.Fatalf("BuildShareLinks CDN: %v", err)
		}
		uCDN, _ := url.Parse(cdnLinks.VlessURL)
		if got := uCDN.Query().Get("mode"); got != "packet-up" {
			t.Fatalf("expected CDN default mode=packet-up, got %q", got)
		}

		explicitLinks, err := BuildShareLinks(Config{
			PublicDomain: "connect.example.crazedns.ru",
			PublicPort:   443,
			Path:         "/cdn-bridge",
			Transport:    "xhttp",
			Mode:         "packet-up",
		}, client)
		if err != nil {
			t.Fatalf("BuildShareLinks explicit: %v", err)
		}
		uExp, _ := url.Parse(explicitLinks.VlessURL)
		if got := uExp.Query().Get("mode"); got != "packet-up" {
			t.Fatalf("expected explicit mode=packet-up to be preserved, got %q", got)
		}
	})

	t.Run("stream_one_coerces_get_tuning_to_post", func(t *testing.T) {
		links, err := BuildShareLinks(Config{
			PublicDomain: "connect.example.crazedns.ru",
			PublicPort:   443,
			Path:         "/cdn-bridge",
			Transport:    "xhttp",
			Mode:         "stream-one",
			UplinkMethod: "GET",
			XHTTPTuning: &XHTTPTuning{
				Preset:       "cdn_get",
				UplinkMethod: "GET",
			},
		}, client)
		if err != nil {
			t.Fatalf("BuildShareLinks: %v", err)
		}

		var happ map[string]any
		if err := json.Unmarshal([]byte(links.HappJSON), &happ); err != nil {
			t.Fatalf("Unmarshal HappJSON: %v", err)
		}
		hx := happ["xhttp"].(map[string]any)
		if hx["uplinkHTTPMethod"] != "POST" {
			t.Fatalf("expected Happ uplinkHTTPMethod coerced to POST for stream-one, got %v", hx["uplinkHTTPMethod"])
		}

		var sb map[string]any
		if err := json.Unmarshal([]byte(links.SingboxJSON), &sb); err != nil {
			t.Fatalf("Unmarshal SingboxJSON: %v", err)
		}
		tr := sb["transport"].(map[string]any)
		if tr["uplink_http_method"] != "POST" {
			t.Fatalf("expected Singbox uplink_http_method coerced to POST for stream-one, got %v", tr["uplink_http_method"])
		}
		if maxBytes, ok := hx["scMaxEachPostBytes"].(float64); !ok || maxBytes != 1000000 {
			t.Fatalf("expected cdn_get tuning normalized to live_low_latency scMaxEachPostBytes=1000000, got %v", hx["scMaxEachPostBytes"])
		}
		if interval, exists := tr["sc_min_posts_interval_ms"]; exists && interval != "" {
			t.Fatalf("expected cdn_get min_posts_interval_ms cleared for stream-one, got %v", interval)
		}

		if _, err := vlink.ParseLink(links.VlessURL); err != nil {
			t.Fatalf("vlink.ParseLink failed: %v", err)
		}
	})
}

func TestSynthesizeEndpoints_KeenDNSDefaultsPacketUp(t *testing.T) {
	eps := SynthesizeEndpoints(Config{
		PublicDomain: "connect.example.crazedns.ru,cdn.example.com",
		PublicPort:   443,
		Path:         "/cdn-bridge",
		Transport:    "xhttp",
		XHTTPTuning:  &XHTTPTuning{Preset: "cdn_get", UplinkMethod: "GET"},
	})
	if len(eps) != 2 {
		t.Fatalf("expected 2 endpoints, got %d", len(eps))
	}
	if eps[0].Mode != "packet-up" {
		t.Errorf("expected KeenDNS endpoint default mode=packet-up, got %q", eps[0].Mode)
	}
	if eps[0].UplinkMethod != "GET" || eps[0].XHTTPTuning == nil || eps[0].XHTTPTuning.Preset != "cdn_get" {
		t.Errorf("expected KeenDNS packet-up endpoint to preserve cdn_get/GET, got method=%q tuning=%+v", eps[0].UplinkMethod, eps[0].XHTTPTuning)
	}
	if eps[1].Mode != "packet-up" {
		t.Errorf("expected CDN endpoint default mode=packet-up, got %q", eps[1].Mode)
	}
	if eps[1].UplinkMethod != "GET" || eps[1].XHTTPTuning == nil || eps[1].XHTTPTuning.Preset != "cdn_get" {
		t.Errorf("expected CDN packet-up endpoint to preserve cdn_get/GET, got method=%q tuning=%+v", eps[1].UplinkMethod, eps[1].XHTTPTuning)
	}
}

func TestService_GenerateLinks_KeenDNSDefaultsPacketUpEndToEnd(t *testing.T) {
	svc := New(t.TempDir(), nil)
	if err := svc.UpdateConfig(Config{
		Enabled:      false,
		PublicDomain: "connect.example.crazedns.ru",
		PublicPort:   443,
		Path:         "/cdn-bridge",
		Transport:    "xhttp",
	}); err != nil {
		t.Fatalf("UpdateConfig: %v", err)
	}
	cl, err := svc.AddClient("Phone")
	if err != nil {
		t.Fatalf("AddClient: %v", err)
	}
	links, err := svc.GenerateLinks(cl.ID)
	if err != nil {
		t.Fatalf("GenerateLinks: %v", err)
	}
	u, err := url.Parse(links.VlessURL)
	if err != nil {
		t.Fatalf("url.Parse: %v", err)
	}
	if got := u.Query().Get("mode"); got != "packet-up" {
		t.Fatalf("expected Service.GenerateLinks for KeenDNS domain to emit mode=packet-up, got %q (%s)", got, links.VlessURL)
	}
}

func TestService_UpdatePublicDomainAndTuning_RespectModeCoercion(t *testing.T) {
	svc := New(t.TempDir(), nil)
	if err := svc.UpdateConfig(Config{
		Enabled:      false,
		PublicDomain: "connect.example.crazedns.ru",
		PublicPort:   443,
		Path:         "/cdn-bridge",
		Transport:    "xhttp",
		Endpoints: []EndpointConfig{
			{
				ID:            "ep-keendns",
				Name:          "KeenDNS",
				Enabled:       true,
				ConnectionWay: "direct",
				OriginType:    "public_address",
				PublicDomain:  "connect.example.crazedns.ru",
				Mode:          "stream-one",
			},
		},
	}); err != nil {
		t.Fatalf("UpdateConfig: %v", err)
	}

	if err := svc.UpdatePublicDomain("connect.example.crazedns.ru,cdn.example.com"); err != nil {
		t.Fatalf("UpdatePublicDomain: %v", err)
	}
	cfg := svc.GetConfig()
	if len(cfg.Endpoints) != 2 {
		t.Fatalf("expected 2 endpoints after UpdatePublicDomain, got %d", len(cfg.Endpoints))
	}
	if cfg.Endpoints[1].Mode != "packet-up" {
		t.Fatalf("expected newly discovered CDN endpoint to default to packet-up, got %q", cfg.Endpoints[1].Mode)
	}

	if err := svc.UpdateTuning(DefaultCDNGetTuning()); err != nil {
		t.Fatalf("UpdateTuning: %v", err)
	}
	cfg = svc.GetConfig()
	if cfg.Endpoints[0].UplinkMethod != "POST" || cfg.Endpoints[0].XHTTPTuning == nil || cfg.Endpoints[0].XHTTPTuning.Preset != "live_low_latency" {
		t.Fatalf("expected stream-one endpoint to coerce cdn_get/GET to live_low_latency/POST, got method=%q tuning=%+v", cfg.Endpoints[0].UplinkMethod, cfg.Endpoints[0].XHTTPTuning)
	}
	if cfg.Endpoints[0].Mode != "stream-one" {
		t.Fatalf("explicit KeenDNS mode lost after UpdatePublicDomain/UpdateTuning: got %q", cfg.Endpoints[0].Mode)
	}
	if cfg.Endpoints[1].UplinkMethod != "GET" || cfg.Endpoints[1].XHTTPTuning == nil || cfg.Endpoints[1].XHTTPTuning.Preset != "cdn_get" {
		t.Fatalf("expected packet-up endpoint to retain cdn_get/GET, got method=%q tuning=%+v", cfg.Endpoints[1].UplinkMethod, cfg.Endpoints[1].XHTTPTuning)
	}
}
