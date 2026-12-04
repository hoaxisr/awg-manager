package vlink

import (
	"encoding/json"
	"testing"
)

func TestParseNaive_HTTPS(t *testing.T) {
	link := "naive+https://user:pass@example.com:443#n"
	got, err := ParseLink(link)
	if err != nil {
		t.Fatalf("err: %v", err)
	}
	var ob map[string]any
	json.Unmarshal(got.Outbound, &ob)
	if ob["username"] != "user" || ob["password"] != "pass" {
		t.Errorf("creds wrong: %v", ob)
	}
	tls := ob["tls"].(map[string]any)
	if tls["enabled"] != true {
		t.Errorf("tls should be enabled for https")
	}
}

func TestParseNaive_HTTP_NoTLS(t *testing.T) {
	link := "naive+http://user:pass@example.com:8080#n"
	got, err := ParseLink(link)
	if err != nil {
		t.Fatalf("err: %v", err)
	}
	var ob map[string]any
	json.Unmarshal(got.Outbound, &ob)
	if tls, _ := ob["tls"].(map[string]any); tls != nil && tls["enabled"] == true {
		t.Errorf("naive+http should not have TLS enabled, got %v", tls)
	}
}

func TestParseNaive_EnablesUDPOverTCP(t *testing.T) {
	link := "naive+https://user:pass@example.com:443#n"
	got, err := ParseLink(link)
	if err != nil {
		t.Fatalf("err: %v", err)
	}
	var ob map[string]any
	json.Unmarshal(got.Outbound, &ob)
	uot, _ := ob["udp_over_tcp"].(map[string]any)
	if uot == nil || uot["enabled"] != true || uot["version"] != float64(2) {
		t.Errorf("udp_over_tcp=%v", uot)
	}
}

func TestParseNaive_MissingCreds(t *testing.T) {
	link := "naive+https://example.com:443"
	_, err := ParseLink(link)
	if err == nil {
		t.Error("expected error on missing credentials")
	}
}

func TestParseNaive_FragmentBecomesLabel(t *testing.T) {
	link := "naive+https://user:password@example.com:443?padding=true#Naive-CDN"
	got, err := ParseLink(link)
	if err != nil {
		t.Fatalf("err: %v", err)
	}
	if got.Label != "Naive-CDN" {
		t.Errorf("Label=%q want %q", got.Label, "Naive-CDN")
	}
}

func TestParseNaive_QUIC_AndSNI(t *testing.T) {
	link := "naive+quic://user:pass@edge.example.com:12452?sni=tr.example.com#TR"
	got, err := ParseLink(link)
	if err != nil {
		t.Fatalf("err: %v", err)
	}
	var ob map[string]any
	if err := json.Unmarshal(got.Outbound, &ob); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	if ob["quic"] != true {
		t.Errorf("quic=%v, want true", ob["quic"])
	}
	tls, _ := ob["tls"].(map[string]any)
	if tls == nil || tls["enabled"] != true {
		t.Fatalf("tls should be enabled for naive+quic, got %v", tls)
	}
	if tls["server_name"] != "tr.example.com" {
		t.Errorf("tls.server_name=%v, want tr.example.com", tls["server_name"])
	}
	if got.Label != "TR" {
		t.Errorf("Label=%q, want TR", got.Label)
	}

	// Round-trip encode preserves naive+quic:// and ?sni=
	reencoded, err := EncodeOutbound(got.Outbound, got.Label)
	if err != nil {
		t.Fatalf("EncodeOutbound: %v", err)
	}
	if reencoded != link {
		t.Errorf("round-trip got %q, want %q", reencoded, link)
	}
}

func TestParseNaive_HTTPS_CustomSNI(t *testing.T) {
	link := "naive+https://user:pass@edge.example.com:443?sni=nl.example.com#NL"
	got, err := ParseLink(link)
	if err != nil {
		t.Fatalf("err: %v", err)
	}
	var ob map[string]any
	if err := json.Unmarshal(got.Outbound, &ob); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	if _, hasQuic := ob["quic"]; hasQuic {
		t.Errorf("naive+https should not set quic, got %v", ob["quic"])
	}
	tls, _ := ob["tls"].(map[string]any)
	if tls == nil || tls["enabled"] != true || tls["server_name"] != "nl.example.com" {
		t.Errorf("tls=%v, want enabled with server_name=nl.example.com", tls)
	}
}
