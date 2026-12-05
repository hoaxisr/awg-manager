package orchestrator

import (
	"strings"
	"testing"
)

func TestValidate_DetourUnknownAndCycles(t *testing.T) {
	t.Run("unknown detour target is rejected", func(t *testing.T) {
		o, dir := newTestOrch(t)
		_ = o.Register(SlotMeta{Slot: SlotTunnels, Filename: "10-tunnels.json"})
		_ = o.Bootstrap()
		writeSlot(t, dir, "10-tunnels.json", `{"outbounds":[{"tag":"vpn1","detour":"missing"}]}`)
		o.enabled[SlotTunnels] = true

		res := o.Validate()
		if res.Ok() {
			t.Fatal("expected unknown-outbound error, got ok")
		}
		if !strings.Contains(res.Error(), "unknown-outbound") || !strings.Contains(res.Error(), "outbounds[0=\"vpn1\"].detour") {
			t.Fatalf("unexpected validation error: %s", res.Error())
		}
	})

	t.Run("valid multi-hop cascade passes", func(t *testing.T) {
		o, dir := newTestOrch(t)
		_ = o.Register(SlotMeta{Slot: SlotAwg, Filename: "15-awg.json", AlwaysOn: true})
		_ = o.Register(SlotMeta{Slot: SlotTunnels, Filename: "10-tunnels.json"})
		_ = o.Register(SlotMeta{Slot: SlotSubscriptions, Filename: "13-subscriptions.json"})
		_ = o.Bootstrap()
		writeSlot(t, dir, "15-awg.json", `{"outbounds":[{"tag":"awg-1","type":"direct"}]}`)
		writeSlot(t, dir, "10-tunnels.json", `{"outbounds":[{"tag":"tun-a","detour":"awg-1"}]}`)
		writeSlot(t, dir, "13-subscriptions.json", `{"outbounds":[{"tag":"sub-1-m1","detour":"tun-a"},{"tag":"sub-1","type":"selector","outbounds":["sub-1-m1"]}]}`)
		o.enabled[SlotAwg] = true
		o.enabled[SlotTunnels] = true
		o.enabled[SlotSubscriptions] = true

		res := o.Validate()
		if !res.Ok() {
			t.Fatalf("expected valid cascade, got: %s", res.Error())
		}
	})

	t.Run("cross-slot cycle subscription -> tunnel -> subscription is rejected", func(t *testing.T) {
		o, dir := newTestOrch(t)
		_ = o.Register(SlotMeta{Slot: SlotTunnels, Filename: "10-tunnels.json"})
		_ = o.Register(SlotMeta{Slot: SlotSubscriptions, Filename: "13-subscriptions.json"})
		_ = o.Bootstrap()
		writeSlot(t, dir, "10-tunnels.json", `{"outbounds":[{"tag":"tun-a","detour":"sub-1"}]}`)
		writeSlot(t, dir, "13-subscriptions.json", `{"outbounds":[{"tag":"sub-1-m1","detour":"tun-a"},{"tag":"sub-1","type":"selector","outbounds":["sub-1-m1"]}]}`)
		o.enabled[SlotTunnels] = true
		o.enabled[SlotSubscriptions] = true

		res := o.Validate()
		if res.Ok() {
			t.Fatal("expected circular-outbound error, got ok")
		}
		if !strings.Contains(res.Error(), "circular-outbound") || !strings.Contains(res.Error(), "circular outbound dependency") {
			t.Fatalf("unexpected error: %s", res.Error())
		}
	})

	t.Run("aggregate group cycle via subscription member is rejected", func(t *testing.T) {
		o, dir := newTestOrch(t)
		_ = o.Register(SlotMeta{Slot: SlotSubscriptions, Filename: "13-subscriptions.json"})
		_ = o.Bootstrap()
		writeSlot(t, dir, "13-subscriptions.json", `{"outbounds":[{"tag":"sub-a-m1","detour":"agg-1"},{"tag":"sub-a","type":"selector","outbounds":["sub-a-m1"]},{"tag":"agg-1","type":"urltest","outbounds":["sub-a-m1"]}]}`)
		o.enabled[SlotSubscriptions] = true

		res := o.Validate()
		if res.Ok() {
			t.Fatal("expected circular-outbound error for aggregate group, got ok")
		}
		if !strings.Contains(res.Error(), "circular-outbound") {
			t.Fatalf("unexpected error: %s", res.Error())
		}
	})
}

func TestOrchestrator_CascadeGraphQueries(t *testing.T) {
	o, dir := newTestOrch(t)
	_ = o.Register(SlotMeta{Slot: SlotAwg, Filename: "15-awg.json", AlwaysOn: true})
	_ = o.Register(SlotMeta{Slot: SlotTunnels, Filename: "10-tunnels.json"})
	_ = o.Register(SlotMeta{Slot: SlotSubscriptions, Filename: "13-subscriptions.json"})
	_ = o.Bootstrap()
	writeSlot(t, dir, "15-awg.json", `{"outbounds":[{"tag":"awg-1","type":"direct"}]}`)
	writeSlot(t, dir, "10-tunnels.json", `{"outbounds":[{"tag":"tun-a","detour":"sub-1"},{"tag":"tun-b","detour":"awg-1"}]}`)
	writeSlot(t, dir, "13-subscriptions.json", `{"outbounds":[{"tag":"sub-1-m1","detour":"tun-b"},{"tag":"sub-1","type":"selector","outbounds":["sub-1-m1"]},{"tag":"sub-2-m1","detour":"sub-1"},{"tag":"sub-2","type":"selector","outbounds":["sub-2-m1"]},{"tag":"agg-all","type":"urltest","outbounds":["sub-1-m1","sub-2-m1"]}]}`)
	o.enabled[SlotAwg] = true
	o.enabled[SlotTunnels] = true
	o.enabled[SlotSubscriptions] = true

	// sub-1: если направить sub-1-m1 в tun-a или sub-2 или agg-all — будет цикл.
	// А в awg-1 — цикла нет!
	cyclic := o.CyclicDetourTargets([]string{"sub-1", "sub-1-m1"})
	for _, wantCyclic := range []string{"sub-1", "sub-1-m1", "tun-a", "sub-2", "sub-2-m1", "agg-all"} {
		if _, ok := cyclic[wantCyclic]; !ok {
			t.Errorf("expected %q to be cyclic for sub-1, got map=%v", wantCyclic, cyclic)
		}
	}
	if _, ok := cyclic["awg-1"]; ok {
		t.Errorf("awg-1 must not be cyclic for sub-1, got %v", cyclic["awg-1"])
	}
	if _, ok := cyclic["tun-b"]; ok {
		t.Errorf("tun-b must not be cyclic for sub-1, got %v", cyclic["tun-b"])
	}

	if err := o.CheckOutboundDetour([]string{"sub-1", "sub-1-m1"}, "tun-a"); err == nil {
		t.Fatal("expected CheckOutboundDetour to reject sub-1 -> tun-a cycle")
	}
	if err := o.CheckOutboundDetour([]string{"sub-1", "sub-1-m1"}, "agg-all"); err == nil {
		t.Fatal("expected CheckOutboundDetour to reject sub-1 -> agg-all cycle")
	}
	if err := o.CheckOutboundDetour([]string{"sub-1", "sub-1-m1"}, "awg-1"); err != nil {
		t.Fatalf("expected awg-1 to be allowed, got: %v", err)
	}
}
