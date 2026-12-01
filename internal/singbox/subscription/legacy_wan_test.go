package subscription

import (
	"context"
	"testing"
)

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
	if out["bind_interface"] != "ppp0" {
		t.Error("bind_interface removed")
	}
}

// Снятие механики Multi-WAN не меняет выход подписки (via).
func TestService_ReleaseLegacyWAN_KeepsBindInterface(t *testing.T) {
	withFakeIface(t, "eth3")
	svc, _ := newTestService(t)
	ctx := context.Background()
	sub, err := svc.Create(ctx, CreateInput{Label: "i", Inline: inlineSeedURL, Enabled: true})
	if err != nil {
		t.Fatal(err)
	}
	bind := "eth3"
	if sub, err = svc.Update(sub.ID, UpdatePatch{BindInterface: &bind}); err != nil {
		t.Fatal(err)
	}
	if err := svc.ReleaseLegacyWAN(ctx, sub.ID); err != nil {
		t.Fatal(err)
	}
	got, err := svc.store.Get(sub.ID)
	if err != nil || got.BindInterface != "eth3" {
		t.Fatalf("BindInterface = %q, %v", got.BindInterface, err)
	}
}
