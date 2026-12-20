package router

import (
	"errors"
	"testing"
)

func TestFlowEdit(t *testing.T) {
	for _, mode := range []string{"tproxy", "policy-tun", "fakeip-tun"} {
		c := NewEmptyConfig()
		c.Route.Rules = []Rule{{Action: "sniff"}, {Action: "route", Domain: []string{"one.test"}, Outbound: "direct"}}
		o := FlowOptions{Mode: mode, Revision: "a", Outbounds: []string{"direct"}, First: 1, End: 2}
		e := FlowEdit{Mode: mode, Revision: "a", Index: 1, Kind: "domain", Value: "two.test"}
		if err := applyFlow(c, o, e); err != nil || len(c.Route.Rules[1].Domain) != 2 {
			t.Fatal(mode, err)
		}
		if !errors.Is(applyFlow(c, o, e), ErrFlowDuplicate) {
			t.Fatal("duplicate")
		}
		e.Value = "three.test"
		e.Revision = "stale"
		if !errors.Is(applyFlow(c, o, e), ErrFlowChanged) {
			t.Fatal("revision")
		}
		e.Revision = "a"
		e.Index = 0
		if applyFlow(c, o, e) == nil {
			t.Fatal("system")
		}
		e.Insert = true
		e.Outbound = "direct"
		if applyFlow(c, o, e) == nil {
			t.Fatal("position")
		}
		e.Index = 1
		if err := applyFlow(c, o, e); err != nil || c.Route.Rules[1].Domain[0] != e.Value || len(c.Route.Rules[2].Domain) != 2 {
			t.Fatal("insert", err)
		}
	}
	for _, v := range []string{"0.0.0.0/0", "198.18.1.1/32", "::/0", "1.1.1.1/24", "127.0.0.1/32"} {
		if validFlowTarget("cidr", v) {
			t.Fatal(v)
		}
	}
	for _, r := range []Rule{{Type: "logical"}, {AwgmManaged: "owned"}, {Port: []int{443}}, {Inbound: []string{"lan"}}, {DomainSuffix: []string{"other.test"}}} {
		r.Domain = []string{"a.test"}
		r.Outbound = "direct"
		if _, v := flowField(&r); v != nil {
			t.Fatal("restricted")
		}
	}
}
