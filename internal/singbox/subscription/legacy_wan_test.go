package subscription

import "testing"

func TestStripLegacyWANDNS_KeepsReferenced(t *testing.T) {
	dns := map[string]any{"servers": []any{
		map[string]any{"tag": "awgm-uplink-dns-used"},
		map[string]any{"tag": "awgm-uplink-dns-free"},
		map[string]any{"tag": "local"},
	}}
	outbounds := []any{map[string]any{"tag": "m", "domain_resolver": map[string]any{"server": "awgm-uplink-dns-used"}}}
	stripLegacyWANDNS(dns, outbounds)
	servers := dns["servers"].([]any)
	if len(servers) != 2 || servers[0].(map[string]any)["tag"] != "awgm-uplink-dns-used" || servers[1].(map[string]any)["tag"] != "local" {
		t.Errorf("servers = %v", servers)
	}
}

func TestStripLegacyWANDialFields(t *testing.T) {
	ob := map[string]any{"tag": "m", "inet4_bind_address": "1.2.3.4", "inet6_bind_address": "::1",
		"domain_resolver": map[string]any{"server": "awgm-uplink-dns-x"}, "bind_interface": "ppp0"}
	out := stripLegacyWANDialFields(ob)
	for _, k := range []string{"inet4_bind_address", "inet6_bind_address", "domain_resolver"} {
		if _, ok := out[k]; ok {
			t.Errorf("%s kept", k)
		}
	}
	if _, ok := ob["inet4_bind_address"]; !ok {
		t.Error("input mutated")
	}
}
