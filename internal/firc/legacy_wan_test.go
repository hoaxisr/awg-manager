package firc

import "testing"

func TestReleaseLegacyWANTunnels(t *testing.T) {
	tunnels := []Tunnel{
		{ID: "a", Uplink: TunnelUplink{Kind: "iface", Ref: "ppp0"}, EndpointDNS: []string{"1.1.1.1"},
			Inbounds: []TunnelInbound{
				{Port: 1099, Listen: "br0", Node: TunnelNodePool},
				{Port: 41000, Listen: "lo", Node: TunnelNodePool},
				{Port: 42000, Listen: "br0", Node: TunnelNodePool},
			}},
		{ID: "b", Uplink: TunnelUplink{Kind: "iface", Ref: "eth3"},
			Inbounds: []TunnelInbound{{Port: 43000, Listen: "lo", Node: TunnelNodePool}, {Port: 1099, Listen: "lo", Node: TunnelNodePool}}},
		{ID: "user", Uplink: TunnelUplink{Kind: "iface", Ref: "eth3"}},
	}
	records := map[string]uint16{"a": 42000}
	if !releaseLegacyWANTunnels(tunnels, map[string]bool{"a": true, "b": true}, records, 1099) {
		t.Fatal("changed = false")
	}
	a := tunnels[0]
	if a.Uplink != (TunnelUplink{Kind: "auto"}) || a.EndpointDNS == nil || len(a.EndpointDNS) != 0 {
		t.Errorf("a not reset: %+v %v", a.Uplink, a.EndpointDNS)
	}
	// С записью опознаётся только записанный порт (в том числе перенесённый на br0).
	if len(a.Inbounds) != 2 || a.Inbounds[0].Port != 1099 || a.Inbounds[1].Port != 41000 {
		t.Errorf("a inbounds = %+v", a.Inbounds)
	}
	// Без записи — вход пула на lo, кроме входа панели.
	b := tunnels[1]
	if len(b.Inbounds) != 1 || b.Inbounds[0].Port != 1099 {
		t.Errorf("b inbounds = %+v", b.Inbounds)
	}
	if tunnels[2].Uplink.Kind != "iface" {
		t.Error("tunnel outside the policies was reset")
	}
	if releaseLegacyWANTunnels(tunnels, map[string]bool{"a": true, "b": true}, records, 1099) {
		t.Error("second pass reports a change")
	}
}
