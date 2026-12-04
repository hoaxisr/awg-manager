package firc

import (
	"context"
	"net/netip"
	"reflect"
	"slices"
	"testing"
)

func TestGlobalKeepsRulesAndPrecedence(t *testing.T) {
	ordinary := Group{ID: "12345678", Name: "ordinary", Enable: true}
	ext := ExtConfig{GlobalTarget: "pg:test", ProxyGroups: []ProxyGroup{{ID: "test", Interfaces: []string{"eth3", "tunvless1"}}}}
	groups, changed := syncGroupsWithExt([]Group{ordinary}, ext)
	if !changed || len(groups) != 2 || groups[0].ID != globalGroupID || !reflect.DeepEqual(groups[1], ordinary) {
		t.Fatalf("unexpected projection: %+v", groups)
	}
	if _, changed := syncGroupsWithExt(groups, ext); changed {
		t.Fatal("repeated projection changed groups")
	}
	for _, tc := range []struct {
		addr string
		want bool
	}{{"8.8.8.8", true}, {"192.168.90.3", false}, {"100.64.0.1", false}, {"2606:4700:4700::1111", true}, {"fe80::1", false}} {
		match := false
		for _, r := range groups[0].Rules {
			if netip.MustParsePrefix(r.Rule).Contains(netip.MustParseAddr(tc.addr)) {
				match = true
			}
		}
		if match != tc.want {
			t.Fatalf("unexpected coverage for %s", tc.addr)
		}
	}
	restored, changed := syncGroupsWithExt(groups, ExtConfig{})
	if !changed || !reflect.DeepEqual(restored, []Group{ordinary}) {
		t.Fatalf("restore: %+v", restored)
	}
}

func TestGlobalGroupCheckConfiguration(t *testing.T) {
	multiExt := ExtConfig{
		GlobalTarget: "pg:test",
		ProxyGroups:  []ProxyGroup{{ID: "test", Interfaces: []string{"qmi_br0", "opkgtun18"}}},
	}
	groups, changed := syncGroupsWithExt(nil, multiExt)
	if !changed || len(groups) != 1 {
		t.Fatalf("unexpected sync result: changed=%v groups=%+v", changed, groups)
	}
	if groups[0].Check != nil {
		t.Fatalf("proxy group without check must not set one on Global, got %+v", groups[0].Check)
	}

	// Прокси-группа без check не трогает проверку Global: ни выключенную, ни свою.
	for _, own := range []*GroupCheck{nil, {Mode: "none"}, {Mode: "url", URL: "https://own.example/204", IntervalSec: 30}} {
		cur := groups[0]
		cur.Check = own
		kept, changed := syncGroupsWithExt([]Group{cur}, multiExt)
		if changed || !groupCheckEqual(kept[0].Check, own) {
			t.Fatalf("Global must keep its own check %+v: changed=%v got %+v", own, changed, kept[0].Check)
		}
	}

	// Global inherits explicit ProxyGroup.Check settings (url, keendns, none).
	customURLExt := ExtConfig{
		GlobalTarget: "pg:test",
		ProxyGroups: []ProxyGroup{{
			ID:         "test",
			Interfaces: []string{"qmi_br0", "opkgtun18"},
			Check:      &GroupCheck{Mode: "url", URL: "https://cp.cloudflare.com/generate_204"},
		}},
	}
	customGroups, changed := syncGroupsWithExt(nil, customURLExt)
	if !changed || customGroups[0].Check == nil || customGroups[0].Check.Mode != "url" || customGroups[0].Check.URL != "https://cp.cloudflare.com/generate_204" {
		t.Fatalf("Global must inherit PG url check, got %+v", customGroups[0].Check)
	}

	kdExt := ExtConfig{
		GlobalTarget: "pg:test",
		ProxyGroups: []ProxyGroup{{
			ID:         "test",
			Interfaces: []string{"qmi_br0", "opkgtun18"},
			Check:      &GroupCheck{Mode: "keendns", URL: "https://ignored.example"},
		}},
	}
	kdGroups, changed := syncGroupsWithExt(customGroups, kdExt)
	if !changed || kdGroups[0].Check == nil || kdGroups[0].Check.Mode != "keendns" || kdGroups[0].Check.TimeoutMs != 5000 || kdGroups[0].Check.URL != "" {
		t.Fatalf("Global must inherit PG keendns check with TimeoutMs=5000 and cleared URL, got %+v", kdGroups[0].Check)
	}

	noneExt := ExtConfig{
		GlobalTarget: "pg:test",
		ProxyGroups: []ProxyGroup{{
			ID:         "test",
			Interfaces: []string{"qmi_br0", "opkgtun18"},
			Check:      &GroupCheck{Mode: "none"},
		}},
	}
	noneGroups, changed := syncGroupsWithExt(kdGroups, noneExt)
	if !changed || noneGroups[0].Check == nil || noneGroups[0].Check.Mode != "none" {
		t.Fatalf("Global must inherit explicit PG Check.Mode=none, got %+v", noneGroups[0].Check)
	}
}

func TestGlobalPreservesAndSyncsDevices(t *testing.T) {
	baseExt := ExtConfig{
		GlobalTarget: "iface:tunvless0",
	}
	groups, changed := syncGroupsWithExt(nil, baseExt)
	if !changed || len(groups) != 1 || groups[0].ID != globalGroupID {
		t.Fatalf("expected Global group created, got changed=%v groups=%+v", changed, groups)
	}

	// 1. User configures devices.deny (device MAC + Keenetic policy) and devices.allow on Global.
	globalWithDevices := groups[0]
	globalWithDevices.Devices = GroupDevices{
		Allow: []string{"192.168.50.10", "mac:aa:bb:cc:dd:ee:01"},
		Deny:  []string{"mac:11:22:33:44:55:66", "policy:Guest"},
	}

	synced, changed := syncGroupsWithExt([]Group{globalWithDevices}, baseExt)
	if changed {
		t.Fatalf("expected Global devices preserved with changed=false on clean pass, got %+v", synced[0].Devices)
	}
	if !slices.Equal(synced[0].Devices.Allow, []string{"192.168.50.10", "mac:aa:bb:cc:dd:ee:01"}) {
		t.Fatalf("Global devices.allow mismatch: %v", synced[0].Devices.Allow)
	}
	if !slices.Equal(synced[0].Devices.Deny, []string{"mac:11:22:33:44:55:66", "policy:Guest"}) {
		t.Fatalf("Global devices.deny mismatch: %v", synced[0].Devices.Deny)
	}

	// 2. Changing GlobalTarget must preserve Global.Devices.
	retried, changed := syncGroupsWithExt(synced, ExtConfig{GlobalTarget: "iface:tunvless1"})
	if !changed || !slices.Equal(retried[0].Interface, []string{"tunvless1"}) {
		t.Fatalf("expected GlobalTarget switch, got changed=%v iface=%v", changed, retried[0].Interface)
	}
	if !slices.Equal(retried[0].Devices.Deny, []string{"mac:11:22:33:44:55:66", "policy:Guest"}) ||
		!slices.Equal(retried[0].Devices.Allow, []string{"192.168.50.10", "mac:aa:bb:cc:dd:ee:01"}) {
		t.Fatalf("Global.Devices lost after GlobalTarget switch: %+v", retried[0].Devices)
	}

	// 3. Enabling inbound server routing syncs server subnets into Global.Devices.Allow
	// and enforces serverDenyRules on Global.Devices.Deny.
	op := NewOperator(Options{ConfigDir: t.TempDir()})
	op.SetWGServersProvider(func(context.Context) []DynamicWGServer {
		return []DynamicWGServer{
			{ID: "managed:Wireguard5", NDMSName: "Wireguard5", Category: "awgm", Subnet: "10.88.0.0/24", Policy: "ServerOnly"},
		}
	})
	op.SetRouterPoliciesProvider(func(context.Context) (RouterPolicies, bool) {
		return RouterPolicies{
			Policies: []RouterPolicy{
				{Name: "ServerOnly", Description: "ServerOnly"},
				{Name: "Mixed", Description: "Mixed"},
			},
			Interfaces: map[string]string{
				"Wireguard5": "ServerOnly",
				"Wireguard6": "Mixed",
			},
			Hosts: map[string]string{
				"aa:bb:cc:dd:ee:99": "Mixed",
			},
		}, true
	})

	srvExt := ExtConfig{
		GlobalTarget: "iface:tunvless0",
		ServerRouting: ServerRoutingConfig{
			EnabledServers: []string{"managed:Wireguard5"},
		},
	}
	withServerDeny := retried[0]
	withServerDeny.Devices = GroupDevices{
		Allow: []string{"192.168.50.10"},
		Deny:  []string{"10.88.0.0/24", "policy:ServerOnly", "policy:Mixed", "mac:11:22:33:44:55:66"},
	}

	srvSynced, srvChanged := op.syncGroupsWithExt(context.Background(), []Group{withServerDeny}, srvExt)
	if !srvChanged {
		t.Fatal("expected Global.Devices synced for enabled server")
	}
	wantAllow := []string{"192.168.50.10", "10.88.0.0/24"}
	wantDeny := []string{"policy:Mixed", "mac:11:22:33:44:55:66"}
	if !slices.Equal(srvSynced[0].Devices.Allow, wantAllow) {
		t.Fatalf("Global.Devices.Allow = %v, want %v", srvSynced[0].Devices.Allow, wantAllow)
	}
	if !slices.Equal(srvSynced[0].Devices.Deny, wantDeny) {
		t.Fatalf("Global.Devices.Deny = %v, want %v", srvSynced[0].Devices.Deny, wantDeny)
	}
	if _, again := op.syncGroupsWithExt(context.Background(), srvSynced, srvExt); again {
		t.Fatal("expected second sync with synced Global devices to report changed=false")
	}

	// Disabling inbound server routing removes managed server subnets while keeping user Allow.
	offSynced, offChanged := op.syncGroupsWithExt(context.Background(), srvSynced, ExtConfig{GlobalTarget: "iface:tunvless0"})
	if !offChanged || !slices.Equal(offSynced[0].Devices.Allow, []string{"192.168.50.10"}) {
		t.Fatalf("expected managed server subnet removed from Global.Devices.Allow, got changed=%v allow=%v", offChanged, offSynced[0].Devices.Allow)
	}
}
