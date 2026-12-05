// internal/tunnel/service/refs_test.go
package service

import (
	"context"
	"testing"
)

type fakeDeviceProxyRefs struct {
	references map[string]bool
}

func (f *fakeDeviceProxyRefs) HasSelectorReference(tag string) bool {
	return f.references[tag]
}

type fakeRouterRefs struct {
	rules map[string][]int
	other map[string][]string
}

func (f *fakeRouterRefs) RulesReferencing(tag string) []int {
	return f.rules[tag]
}

func (f *fakeRouterRefs) OutboundReferenceLocations(tag string) []string {
	return f.other[tag]
}

func TestCheckTunnelReferences_NoRefs(t *testing.T) {
	dp := &fakeDeviceProxyRefs{}
	r := &fakeRouterRefs{}
	if err := checkTunnelReferences("tun-a", dp, r); err != nil {
		t.Errorf("expected nil, got %v", err)
	}
}

func TestCheckTunnelReferences_DeviceProxyRef(t *testing.T) {
	dp := &fakeDeviceProxyRefs{references: map[string]bool{"awg-tun-a": true}}
	r := &fakeRouterRefs{}
	err := checkTunnelReferences("tun-a", dp, r)
	if err == nil {
		t.Fatalf("expected error, got nil")
	}
	refErr, ok := err.(ErrTunnelReferenced)
	if !ok {
		t.Fatalf("expected ErrTunnelReferenced, got %T", err)
	}
	if !refErr.DeviceProxy {
		t.Errorf("expected DeviceProxy=true, got %+v", refErr)
	}
	if len(refErr.RouterRules) != 0 {
		t.Errorf("expected no router rules, got %v", refErr.RouterRules)
	}
}

func TestCheckTunnelReferences_RouterRulesRef(t *testing.T) {
	dp := &fakeDeviceProxyRefs{}
	r := &fakeRouterRefs{rules: map[string][]int{"awg-tun-a": {3, 7}}}
	err := checkTunnelReferences("tun-a", dp, r)
	if err == nil {
		t.Fatalf("expected error, got nil")
	}
	refErr := err.(ErrTunnelReferenced)
	if refErr.DeviceProxy {
		t.Errorf("expected DeviceProxy=false, got true")
	}
	if len(refErr.RouterRules) != 2 || refErr.RouterRules[0] != 3 || refErr.RouterRules[1] != 7 {
		t.Errorf("expected [3 7], got %v", refErr.RouterRules)
	}
}

func TestCheckTunnelReferences_BothRefs(t *testing.T) {
	dp := &fakeDeviceProxyRefs{references: map[string]bool{"awg-tun-a": true}}
	r := &fakeRouterRefs{rules: map[string][]int{"awg-tun-a": {1}}}
	err := checkTunnelReferences("tun-a", dp, r)
	if err == nil {
		t.Fatalf("expected error, got nil")
	}
	refErr := err.(ErrTunnelReferenced)
	if !refErr.DeviceProxy || len(refErr.RouterRules) != 1 {
		t.Errorf("expected both flags set, got %+v", refErr)
	}
}

func TestCheckTunnelReferences_NilCheckers(t *testing.T) {
	if err := checkTunnelReferences("tun-a", nil, nil); err != nil {
		t.Errorf("nil checkers should yield no error, got %v", err)
	}
}

func TestCheckTunnelReferences_RouterOtherRef(t *testing.T) {
	dp := &fakeDeviceProxyRefs{}
	r := &fakeRouterRefs{other: map[string][]string{
		"awg-tun-a": {"route.final", `dns.servers[0="dns1"].detour`},
	}}
	err := checkTunnelReferences("tun-a", dp, r)
	if err == nil {
		t.Fatalf("expected error, got nil")
	}
	refErr, ok := err.(ErrTunnelReferenced)
	if !ok {
		t.Fatalf("expected ErrTunnelReferenced, got %T", err)
	}
	if refErr.DeviceProxy {
		t.Errorf("expected DeviceProxy=false, got true")
	}
	if len(refErr.RouterRules) != 0 {
		t.Errorf("expected no router rules, got %v", refErr.RouterRules)
	}
	if len(refErr.RouterOther) != 2 {
		t.Errorf("expected 2 router-other refs, got %v", refErr.RouterOther)
	}
}

// Smoke-check that the Service.Delete path uses the helper.
func TestDelete_Refused_DeviceProxy(t *testing.T) {
	s := &ServiceImpl{
		deviceProxyRefs: &fakeDeviceProxyRefs{references: map[string]bool{"awg-tun-a": true}},
	}
	err := s.Delete(context.Background(), "tun-a")
	if err == nil {
		t.Fatalf("expected error, got nil")
	}
	if _, ok := err.(ErrTunnelReferenced); !ok {
		t.Errorf("expected ErrTunnelReferenced, got %T (%v)", err, err)
	}
}

func TestCheckTunnelReferences_AllThreeRefs(t *testing.T) {
	dp := &fakeDeviceProxyRefs{references: map[string]bool{"awg-tun-a": true}}
	r := &fakeRouterRefs{
		rules: map[string][]int{"awg-tun-a": {2}},
		other: map[string][]string{"awg-tun-a": {"route.final"}},
	}
	err := checkTunnelReferences("tun-a", dp, r)
	if err == nil {
		t.Fatalf("expected error, got nil")
	}
	refErr, ok := err.(ErrTunnelReferenced)
	if !ok {
		t.Fatalf("expected ErrTunnelReferenced, got %T", err)
	}
	if !refErr.DeviceProxy {
		t.Errorf("expected DeviceProxy=true")
	}
	if len(refErr.RouterRules) != 1 || refErr.RouterRules[0] != 2 {
		t.Errorf("expected RouterRules [2], got %v", refErr.RouterRules)
	}
	if len(refErr.RouterOther) != 1 || refErr.RouterOther[0] != "route.final" {
		t.Errorf("expected RouterOther [route.final], got %v", refErr.RouterOther)
	}
}

func TestCheckOutboundTagReferences_SingboxTag(t *testing.T) {
	r := &fakeRouterRefs{other: map[string][]string{
		"my-vless": {`outbounds[0="vpn-default"].outbounds[1]`},
	}}
	err := CheckOutboundTagReferences("my-vless", "my-vless", nil, r)
	if err == nil {
		t.Fatal("expected error, got nil")
	}
	refErr, ok := err.(ErrTunnelReferenced)
	if !ok {
		t.Fatalf("expected ErrTunnelReferenced, got %T", err)
	}
	if refErr.TunnelID != "my-vless" {
		t.Errorf("TunnelID = %q, want my-vless", refErr.TunnelID)
	}
}

func TestCheckOutboundTagsReferenced_MergesTags(t *testing.T) {
	r := &fakeRouterRefs{
		rules: map[string][]int{"sub-sel": {1}},
		other: map[string][]string{"sub-m1": {"route.final"}},
	}
	err := CheckOutboundTagsReferenced("sub-1", []string{"sub-sel", "sub-m1"}, nil, r)
	if err == nil {
		t.Fatal("expected error, got nil")
	}
	refErr, ok := err.(ErrTunnelReferenced)
	if !ok {
		t.Fatalf("expected ErrTunnelReferenced, got %T", err)
	}
	if len(refErr.RouterRules) != 1 || refErr.RouterRules[0] != 1 {
		t.Errorf("RouterRules = %v", refErr.RouterRules)
	}
	if len(refErr.RouterOther) != 1 || refErr.RouterOther[0] != "route.final" {
		t.Errorf("RouterOther = %v", refErr.RouterOther)
	}
}

func TestDelete_Refused_RouterOther(t *testing.T) {
	s := &ServiceImpl{
		routerRefs: &fakeRouterRefs{other: map[string][]string{
			"awg-tun-a": {`outbounds[0="sel"].outbounds[0]`},
		}},
	}
	err := s.Delete(context.Background(), "tun-a")
	if err == nil {
		t.Fatalf("expected error, got nil")
	}
	refErr, ok := err.(ErrTunnelReferenced)
	if !ok {
		t.Fatalf("expected ErrTunnelReferenced, got %T (%v)", err, err)
	}
	if len(refErr.RouterOther) != 1 {
		t.Errorf("expected 1 RouterOther ref, got %v", refErr.RouterOther)
	}
}

type fakeCascadeRefs struct {
	subs    map[string][]string
	tunnels map[string][]string
}

func (f fakeCascadeRefs) SubscriptionsReferencing(tag string) []string { return f.subs[tag] }
func (f fakeCascadeRefs) TunnelsReferencing(tag string) []string       { return f.tunnels[tag] }

func TestCheckOutboundTagReferences_CascadeRefs(t *testing.T) {
	c := fakeCascadeRefs{
		subs:    map[string][]string{"awg-vpn1": {`подписка "MySub" (sub-1)`}},
		tunnels: map[string][]string{"awg-vpn1": {"vless-fr"}},
	}
	err := CheckOutboundTagReferences("awg-vpn1", "vpn1", nil, nil, c)
	if err == nil {
		t.Fatal("expected ErrTunnelReferenced, got nil")
	}
	refErr, ok := err.(ErrTunnelReferenced)
	if !ok {
		t.Fatalf("expected ErrTunnelReferenced, got %T", err)
	}
	if len(refErr.Subscriptions) != 1 || len(refErr.SingboxTunnels) != 1 {
		t.Fatalf("unexpected cascade refs: %+v", refErr)
	}
}
