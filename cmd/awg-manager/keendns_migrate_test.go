package main

import (
	"testing"

	"github.com/hoaxisr/awg-manager/internal/firc"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

func TestChooseLegacyKeenDNS(t *testing.T) {
	cases := []struct {
		engine, fircIface, sbIface string
		want                       storage.KeenDNSCloudSettings
	}{
		{"firc", "tunvless0", "t2s1", storage.KeenDNSCloudSettings{Enabled: true, Interface: "tunvless0"}},
		{"sing-box", "tunvless0", "t2s1", storage.KeenDNSCloudSettings{Enabled: true, Interface: "t2s1"}},
		{"", "", "t2s1", storage.KeenDNSCloudSettings{Enabled: true, Interface: "t2s1"}},
		{"sing-box", "tunvless0", "", storage.KeenDNSCloudSettings{Enabled: true, Interface: "tunvless0"}},
		{"firc", "", "", storage.KeenDNSCloudSettings{}},
	}
	for _, c := range cases {
		if got := chooseLegacyKeenDNS(c.engine, c.fircIface, c.sbIface); got != c.want {
			t.Errorf("%+v: got %+v", c, got)
		}
	}
}

func TestLegacyFircKeenDNSIface(t *testing.T) {
	ext := firc.ExtConfig{
		ProxyGroups:        []firc.ProxyGroup{{ID: "pg1", Interfaces: []string{"nwg1", "eth3"}}},
		LegacyKeenDNSCloud: &firc.LegacyKeenDNSCloud{Enabled: true, ProxyGroupID: "pg1", Interfaces: []string{"tunvless0"}},
	}
	if got := legacyFircKeenDNSIface(ext); got != "nwg1" {
		t.Errorf("proxy group chain: got %q", got)
	}
	ext.LegacyKeenDNSCloud.ProxyGroupID = ""
	ext.LegacyKeenDNSCloud.Interfaces = []string{firc.DNSOnlyInterface, "tunvless0"}
	if got := legacyFircKeenDNSIface(ext); got != "tunvless0" {
		t.Errorf("interfaces: got %q", got)
	}
	ext.LegacyKeenDNSCloud.Enabled = false
	if got := legacyFircKeenDNSIface(ext); got != "" {
		t.Errorf("disabled: got %q", got)
	}
}
