package mcp_test

import "testing"

// TestTools_ListRoutingTargets — цели не только туннели: интерфейсы NDMS
// (Proxy0) и WAN раньше было не выбрать.
func TestTools_ListRoutingTargets(t *testing.T) {
	s, _ := newTestSession(t)
	_, out := callTool(t, s, "list_routing_targets", nil)
	ids := map[string]bool{}
	for _, tg := range out["targets"].([]any) {
		ids[tg.(map[string]any)["id"].(string)] = true
	}
	for _, want := range []string{"tn-1", "system:Proxy0", "wan:ppp0"} {
		if !ids[want] {
			t.Errorf("%s missing: %v", want, ids)
		}
	}
}
