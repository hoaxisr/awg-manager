package router

import "testing"

func TestAuditRules(t *testing.T) {
	for _, p := range []string{"10.0.0.1/32", "192.168.0.0/16", "64.0.0.0/2", "fc00::/7"} {
		if !validFlowTarget("cidr", p) {
			t.Fatal(p)
		}
	}
	if validFlowTarget("suffix", "co.uk") || !validFlowTarget("suffix", "example.org") {
		t.Fatal("public suffix")
	}
	c := NewEmptyConfig()
	c.Route.Rules = []Rule{{Action: "route", DomainSuffix: []string{"example.org"}, Outbound: "direct"}}
	o := FlowOptions{Mode: "tproxy", Revision: "a", Outbounds: []string{"direct", "test"}, First: 0, End: 1}
	if err := applyFlow(c, o, FlowEdit{Insert: true, Mode: "tproxy", Revision: "a", Index: 1, Kind: "domain", Value: "www.example.org", Outbound: "test"}); err == nil {
		t.Error("shadowed")
	}
}
