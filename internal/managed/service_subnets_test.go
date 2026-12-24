package managed

import (
	"net"
	"strings"
	"testing"
)

// TestValidatePeerTunnelIP locks the canonical peer-IP rule set used by AddPeer,
// restore preflight and merge preflight. Regression: preflight paths previously
// lacked the network/broadcast carve-out that AddPeer had, so a broadcast IP was
// accepted on restore but rejected on AddPeer.
func TestValidatePeerTunnelIP(t *testing.T) {
	subnet, err := parseManagedSubnet("10.0.0.0", "24")
	if err != nil {
		t.Fatal(err)
	}
	serverIP := net.ParseIP("10.0.0.1")

	cases := []struct {
		ip      string
		wantErr string // substring, "" = must pass
	}{
		{"10.0.0.2", ""},
		{"10.0.0.0", "это адрес сети"},
		{"10.0.0.255", "широковещательный"},
		{"10.0.0.1", "занят самим сервером"},
		{"10.9.0.5", "не из подсети сервера"},
	}
	for _, c := range cases {
		ip, _, perr := net.ParseCIDR(c.ip + "/32")
		if perr != nil {
			t.Fatalf("parse %s: %v", c.ip, perr)
		}
		err := validatePeerTunnelIP(subnet, serverIP, ip)
		if c.wantErr == "" {
			if err != nil {
				t.Errorf("%s: unexpected error %v", c.ip, err)
			}
			continue
		}
		if err == nil || !strings.Contains(err.Error(), c.wantErr) {
			t.Errorf("%s: got %v, want substring %q", c.ip, err, c.wantErr)
		}
	}

	// /31 has no network/broadcast addresses — both hosts are valid.
	p2p, _ := parseManagedSubnet("10.0.0.0", "31")
	for _, h := range []string{"10.0.0.0", "10.0.0.1"} {
		ip, _, _ := net.ParseCIDR(h + "/32")
		if err := validatePeerTunnelIP(p2p, nil, ip); err != nil {
			t.Errorf("/31 host %s rejected: %v", h, err)
		}
	}
}

// Одна проверка на серверы панели и системные (api): текст уходит на экран.
func TestValidateClientTunnelIP(t *testing.T) {
	for ip, want := range map[string]string{
		"10.9.0.2/32":   "",
		"10.9.1.2/32":   "адрес 10.9.1.2 не из подсети сервера 10.9.0.0/24",
		"10.9.0.1/32":   "адрес 10.9.0.1 занят самим сервером",
		"10.9.0.0/32":   "адрес 10.9.0.0 — это адрес сети",
		"10.9.0.255/32": "адрес 10.9.0.255 — широковещательный",
		"10.9.0.2":      "неверный адрес клиента «10.9.0.2», нужен вида 10.0.0.2/32",
		"10.9.0.2/24":   "адрес клиента 10.9.0.2/24 должен быть с маской /32", // F296: на роутер уходит голый хост
	} {
		got := ""
		if err := ValidateClientTunnelIP("10.9.0.1", "255.255.255.0", ip); err != nil {
			got = err.Error()
		}
		if got != want {
			t.Errorf("%s: %q, want %q", ip, got, want)
		}
	}
	// Подсеть неизвестна — проверить не с чем: отказ (F1037).
	if err := ValidateClientTunnelIP("", "", "10.9.1.2/32"); err == nil {
		t.Error("адрес принят при неизвестной подсети сервера")
	}
}
