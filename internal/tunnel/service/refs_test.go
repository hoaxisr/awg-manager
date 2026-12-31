// internal/tunnel/service/refs_test.go
package service

import (
	"context"
	"errors"
	"slices"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/storage"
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
	if err := CheckOutboundTagReferences("awg-tun-a", "tun-a", dp, r, nil); err != nil {
		t.Errorf("expected nil, got %v", err)
	}
}

func TestCheckTunnelReferences_DeviceProxyRef(t *testing.T) {
	dp := &fakeDeviceProxyRefs{references: map[string]bool{"awg-tun-a": true}}
	r := &fakeRouterRefs{}
	err := CheckOutboundTagReferences("awg-tun-a", "tun-a", dp, r, nil)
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
	err := CheckOutboundTagReferences("awg-tun-a", "tun-a", dp, r, nil)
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
	err := CheckOutboundTagReferences("awg-tun-a", "tun-a", dp, r, nil)
	if err == nil {
		t.Fatalf("expected error, got nil")
	}
	refErr := err.(ErrTunnelReferenced)
	if !refErr.DeviceProxy || len(refErr.RouterRules) != 1 {
		t.Errorf("expected both flags set, got %+v", refErr)
	}
}

func TestCheckTunnelReferences_NilCheckers(t *testing.T) {
	if err := CheckOutboundTagReferences("awg-tun-a", "tun-a", nil, nil, nil); err != nil {
		t.Errorf("nil checkers should yield no error, got %v", err)
	}
}

func TestCheckTunnelReferences_RouterOtherRef(t *testing.T) {
	dp := &fakeDeviceProxyRefs{}
	r := &fakeRouterRefs{other: map[string][]string{
		"awg-tun-a": {"route.final", `dns.servers[0="dns1"].detour`},
	}}
	err := CheckOutboundTagReferences("awg-tun-a", "tun-a", dp, r, nil)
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

func TestCheckTunnelReferences_AllThreeRefs(t *testing.T) {
	dp := &fakeDeviceProxyRefs{references: map[string]bool{"awg-tun-a": true}}
	r := &fakeRouterRefs{
		rules: map[string][]int{"awg-tun-a": {2}},
		other: map[string][]string{"awg-tun-a": {"route.final"}},
	}
	err := CheckOutboundTagReferences("awg-tun-a", "tun-a", dp, r, nil)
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
	err := CheckOutboundTagReferences("my-vless", "my-vless", nil, r, nil)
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
	err := CheckOutboundTagsReferenced("sub-1", []string{"sub-sel", "sub-m1"}, nil, r, nil)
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

type fakeBoundOutbounds struct {
	byIface map[string][]string
	err     error
}

func (f fakeBoundOutbounds) OutboundsBoundTo(iface string) ([]string, error) {
	return f.byIface[iface], f.err
}

func newBoundTestService(t *testing.T, bound fakeBoundOutbounds) *ServiceImpl {
	t.Helper()
	store := storage.NewAWGTunnelStoreWithLockDir(t.TempDir(), t.TempDir())
	if err := store.Create(&storage.AWGTunnel{ID: "awg3", Name: "NL", Backend: "nativewg", NWGIndex: 4}); err != nil {
		t.Fatal(err)
	}
	return &ServiceImpl{store: store, boundOutbounds: bound}
}

// Outbound на интерфейсе туннеля (любой тег) в 15-awg.json или в слотах
// роутера блокирует удаление; места отдаются как есть.
func TestDelete_Refused_BoundOutbound(t *testing.T) {
	locs := []string{`15-awg.json: outbounds["my-nl"]`, `disabled/20-router.json: outbounds["r"]`}
	s := newBoundTestService(t, fakeBoundOutbounds{byIface: map[string][]string{"nwg4": locs}})
	err := s.Delete(context.Background(), "awg3")
	refErr, ok := err.(ErrTunnelReferenced)
	if !ok {
		t.Fatalf("expected ErrTunnelReferenced, got %T (%v)", err, err)
	}
	if strings.Join(refErr.RouterOther, "|") != strings.Join(locs, "|") {
		t.Errorf("RouterOther = %v", refErr.RouterOther)
	}
}

// Файл не прочитан — отказ (fail-closed), а не удаление вслепую.
func TestDelete_Refused_BoundOutboundUnreadable(t *testing.T) {
	s := newBoundTestService(t, fakeBoundOutbounds{err: errors.New("parse")})
	err := s.Delete(context.Background(), "awg3")
	if err == nil || !strings.Contains(err.Error(), "parse") {
		t.Fatalf("err = %v", err)
	}
}

// Ссылки на прежний тег awg-<id> больше не проверяются: outbound'ы AWG создаёт
// пользователь, единственная проверка — привязка к интерфейсу.
func TestDelete_NotRefused_WithoutBoundOutbound(t *testing.T) {
	s := newBoundTestService(t, fakeBoundOutbounds{byIface: map[string][]string{"nwg5": {"other"}}})
	err := s.Delete(context.Background(), "awg3")
	if _, ok := err.(ErrTunnelReferenced); ok {
		t.Fatalf("refused: %v", err)
	}
}

type fakeCascadeRefs map[string][2][]string

func (f fakeCascadeRefs) CascadeUsers(tags []string) ([]string, []string, error) {
	tag := tags[0]
	if tag == "unreadable" {
		return nil, nil, errors.New("slot unreadable")
	}
	return f[tag][0], f[tag][1], nil
}

func TestCheckOutboundTagReferences_CascadeRefs(t *testing.T) {
	c := fakeCascadeRefs{"awg-nl": {{"Provider"}, {"A", "B"}}}
	var refErr ErrTunnelReferenced
	err := CheckOutboundTagReferences("awg-nl", "awg-nl", nil, nil, c)
	if !errors.As(err, &refErr) || !slices.Equal(refErr.Subscriptions, []string{"Provider"}) || !slices.Equal(refErr.SingboxTunnels, []string{"A", "B"}) {
		t.Fatalf("got %v", err)
	}
	if err := CheckOutboundTagReferences("free", "free", nil, nil, c); err != nil {
		t.Fatalf("free: %v", err)
	}
	// Слоты не прочитаны — не «ссылок нет».
	if err := CheckOutboundTagReferences("unreadable", "unreadable", nil, nil, c); err == nil || errors.As(err, &refErr) {
		t.Fatalf("unreadable: %v", err)
	}
}
