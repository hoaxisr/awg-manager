package singbox

import (
	"encoding/json"
	"testing"
)

func TestStripLegacyWAN(t *testing.T) {
	var raw map[string]any
	if err := json.Unmarshal([]byte(`{
		"outbounds": [
			{"tag": "managed", "server": "vpn.example", "bind_interface": "ppp0", "inet4_bind_address": "1.2.3.4",
			 "domain_resolver": {"server": "awgm-uplink-dns-ab", "strategy": "ipv4_only"}},
			{"tag": "user", "server": "1.1.1.1", "bind_interface": "eth3"},
			{"tag": "member", "server": "m.example", "domain_resolver": {"server": "awgm-uplink-dns-cd"}},
			{"tag": "own-dns", "domain_resolver": {"server": "local"}}
		],
		"dns": {"servers": [{"tag": "awgm-uplink-dns-ab"}, {"tag": "awgm-uplink-dns-cd"}, {"tag": "local"}]}
	}`), &raw); err != nil {
		t.Fatal(err)
	}
	if !stripLegacyWAN(raw, map[string]bool{"managed": true}) {
		t.Fatal("changed = false")
	}
	obs := raw["outbounds"].([]any)
	managed := obs[0].(map[string]any)
	for _, k := range []string{"inet4_bind_address", "domain_resolver"} {
		if _, ok := managed[k]; ok {
			t.Errorf("managed outbound keeps %s", k)
		}
	}
	if managed["bind_interface"] != "ppp0" {
		t.Error("via (bind_interface) of a managed outbound removed")
	}
	if obs[1].(map[string]any)["bind_interface"] != "eth3" {
		t.Error("bind_interface of an unmanaged outbound removed")
	}
	if _, ok := obs[2].(map[string]any)["domain_resolver"]; ok {
		t.Error("reference to a removed resolver kept")
	}
	if _, ok := obs[3].(map[string]any)["domain_resolver"]; !ok {
		t.Error("foreign domain_resolver removed")
	}
	servers := raw["dns"].(map[string]any)["servers"].([]any)
	if len(servers) != 1 || servers[0].(map[string]any)["tag"] != "local" {
		t.Errorf("dns servers = %v", servers)
	}
	if stripLegacyWAN(raw, map[string]bool{"managed": true}) {
		t.Error("second pass reports a change")
	}
}
