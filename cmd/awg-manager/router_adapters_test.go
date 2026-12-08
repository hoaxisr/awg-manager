package main

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/singbox/router"
)

// filterBindable must offer egress interfaces (security-level "public") minus
// our own auto-managed ones, while rescuing KeenOS-native proxies in the native
// set (#323). Already bound interfaces stay: which to hide is the picker's call (#961).
// Покрытие занятости OpkgTun (живая половина, пины NDMS, fail-closed на отказе
// /sys) живёт в opkgtun_occupancy_test.go — туда его перенёс develop вместе с
// переходом адаптера на поле listSys.
func TestFilterBindable(t *testing.T) {
	ifaces := []ndms.AllInterface{
		{Name: "t2s0", SecurityLevel: "public", Type: "Proxy", Label: "My-Socks5"}, // native, free — keep
		{Name: "t2s1", SecurityLevel: "public", Type: "Proxy", Label: "ours"},      // our sing-box proxy — drop
		{Name: "t2s2", SecurityLevel: "public", Type: "Proxy"},                     // native, already bound — keep
		{Name: "ipsec0", SecurityLevel: "public", Type: "IPSec"},                   // user VPN, free — keep
		{Name: "ppp0", SecurityLevel: "public", Type: "PPPoE"},                     // already bound — keep
		{Name: "Home", SecurityLevel: "private", Type: "Bridge"},                   // LAN bridge — drop (private)
		{Name: "opkgtun0", SecurityLevel: "public", Type: "Wireguard"},             // managed AWG — drop
		{Name: "ra0", SecurityLevel: "public", Type: "AccessPoint"},                // Wi-Fi AP, public у NDMS — drop
		{Name: "rai0", SecurityLevel: "public", Type: "WifiMaster"},                // радио — drop
		{Name: "apcli0", SecurityLevel: "public", Type: "WifiStation"},             // Wi-Fi-клиент как выход — keep
	}
	native := map[string]bool{"t2s0": true, "t2s2": true}
	got := filterBindable(ifaces, native, nil)

	names := map[string]bool{}
	for _, g := range got {
		names[g.Name] = true
	}
	for _, want := range []string{"t2s0", "t2s2", "ipsec0", "ppp0", "apcli0"} {
		if !names[want] {
			t.Errorf("expected %q kept, missing from %v", want, names)
		}
	}
	for _, drop := range []string{"t2s1", "Home", "opkgtun0", "ra0", "rai0"} {
		if names[drop] {
			t.Errorf("expected %q dropped, still present in %v", drop, names)
		}
	}
}

// D1: интерфейс AWG-туннеля определяется каталогом awgoutbounds (выходы через
// него — только в 15-awg.json), а не именем: член каталога с любым именем
// в список роутера не идёт, прочие — как раньше.
func TestFilterBindable_AWGCatalogMembers(t *testing.T) {
	ifaces := []ndms.AllInterface{
		{Name: "tun7", SecurityLevel: "public", Type: "Wireguard"}, // туннель каталога — drop
		{Name: "zt0", SecurityLevel: "public", Type: "ZeroTier"},   // не в каталоге — keep
		{Name: "nwg9", SecurityLevel: "public", Type: "Wireguard"}, // наш сервер, не в каталоге — drop
	}
	got := filterBindable(ifaces, nil, map[string]bool{"tun7": true})
	if len(got) != 1 || got[0].Name != "zt0" {
		t.Fatalf("got %+v", got)
	}
}

func TestForeignBindable(t *testing.T) {
	sysNet := t.TempDir()
	_ = os.MkdirAll(filepath.Join(sysNet, "csqtt0"), 0o755)
	_ = os.WriteFile(filepath.Join(sysNet, "csqtt0", "carrier"), []byte("1\n"), 0o644)
	list := []ndms.Interface{
		// SystemName пуст — сопоставление по номеру. Connected устарел: события
		// NDMS обновляют только Link (стенд: программа убита, connected "yes").
		{ID: "OpkgTun7", SystemName: "", Description: "csqtt", Link: "down", Connected: "yes"},
		{ID: "OpkgTun5", Link: "up", Connected: "no"},
		{ID: "OpkgTun9", SystemName: "opkgtun9", Link: "up", Connected: "yes"},
	}
	got := foreignBindable([]string{"opkgtun7", "opkgtun5", "csqtt0", "zt9"}, list, sysNet)
	byName := map[string]router.WANInterfaceInfo{}
	for _, g := range got {
		byName[g.Name] = g
	}
	if len(got) != 4 {
		t.Fatalf("got %+v", got)
	}
	if o := byName["opkgtun5"]; !o.Up {
		t.Errorf("opkgtun5 = %+v, ждали up по Link", o)
	}
	if o := byName["opkgtun7"]; !o.Foreign || o.Up || o.Absent || o.Label != "csqtt" {
		t.Errorf("opkgtun7 = %+v", o)
	}
	if k := byName["csqtt0"]; !k.Foreign || !k.Up || k.Absent {
		t.Errorf("csqtt0 = %+v", k)
	}
	if z := byName["zt9"]; !z.Foreign || !z.Absent || z.Up {
		t.Errorf("zt9 = %+v", z)
	}
	if _, ok := byName["opkgtun9"]; ok {
		t.Error("неотмеченный opkgtun9 попал в список")
	}
}

func TestKeenDNSBypassZones(t *testing.T) {
	zones := keenDNSBypassZones("dlinxephopper.netcraze.club")
	foundClub := false
	for _, z := range zones {
		if z == "netcraze.club" {
			foundClub = true
		}
		if z == "dlinxephopper.netcraze.club" {
			t.Errorf("known zone FQDN should not be duplicated in zones: %v", zones)
		}
	}
	if !foundClub {
		t.Fatalf("expected netcraze.club in keenDNSBypassZones, got %v", zones)
	}

	custom := keenDNSBypassZones("Router.Keenetic.Center.")
	if custom[len(custom)-1] != "router.keenetic.center" {
		t.Fatalf("unlisted FQDN should be appended to bypass zones, got %v", custom)
	}
}
