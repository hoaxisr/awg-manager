package main

import (
	"os"
	"path/filepath"
	"testing"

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
	p := filepath.Join(t.TempDir(), "awgm-ext.json")
	write := func(body string) {
		t.Helper()
		if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	if got, err := legacyFircKeenDNSIface(p); err != nil || got != "" {
		t.Errorf("no file: got %q, %v", got, err)
	}
	write(`{"proxyGroups":[{"id":"pg1","interfaces":["nwg1","eth3"]}],"keenDnsCloud":{"enabled":true,"proxyGroupId":"pg1","interfaces":["tunvless0"]}}`)
	if got, err := legacyFircKeenDNSIface(p); err != nil || got != "nwg1" {
		t.Errorf("proxy group chain: got %q, %v", got, err)
	}
	write(`{"keenDnsCloud":{"enabled":true,"interfaces":["dns","tunvless0"]}}`)
	if got, err := legacyFircKeenDNSIface(p); err != nil || got != "tunvless0" {
		t.Errorf("interfaces: got %q, %v", got, err)
	}
	write(`{"keenDnsCloud":{"enabled":false,"interfaces":["tunvless0"]}}`)
	if got, err := legacyFircKeenDNSIface(p); err != nil || got != "" {
		t.Errorf("disabled: got %q, %v", got, err)
	}
	write(`{"keenDnsCloud":`)
	if _, err := legacyFircKeenDNSIface(p); err == nil {
		t.Error("corrupt: err = nil")
	}
}
