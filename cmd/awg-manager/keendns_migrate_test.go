package main

import (
	"context"
	"os"
	"path/filepath"
	"slices"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/singbox/awgoutbounds"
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

type awgSlotStub struct{ raw []byte }

func (s awgSlotStub) Load() ([]byte, error)                                    { return s.raw, nil }
func (awgSlotStub) Mutate(func(cur []byte, exists bool) ([]byte, error)) error { return nil }
func (awgSlotStub) Check([]byte) (string, error)                               { return "", nil }
func (awgSlotStub) CheckAlone([]byte) (string, error)                          { return "", nil }

// Облако KeenDNS 2.21.4 через выход AWG переезжает на интерфейс туннеля, а не
// выключается (M2 финального ревью 2.22).
func TestSingboxIfaceForTag_AWGOutbound(t *testing.T) {
	a := &app{awgoutboundsSvc: awgoutbounds.NewService(awgoutbounds.Deps{Slot: awgSlotStub{
		raw: []byte(`{"outbounds":[{"type":"direct","tag":"awg-home","bind_interface":"nwg0"}]}`),
	}})}
	if got := a.singboxIfaceForTag(context.Background(), "awg-home"); got != "nwg0" {
		t.Fatalf("iface = %q, want nwg0", got)
	}
	if got := a.singboxIfaceForTag(context.Background(), "awg-none"); got != "" {
		t.Fatalf("iface незнакомого тега = %q", got)
	}
}

// Выход прежнего облака — ссылка: перенос выходов AWG его не удаляет раньше,
// чем переезд облака прочтёт его интерфейс.
func TestAWGOutboundSettingsRefs_LegacyKeenDNSCloud(t *testing.T) {
	st := &storage.Settings{}
	st.SingboxRouter.LegacyKeenDNSCloudOutbound = "awg-home"
	if !slices.Contains(awgOutboundSettingsRefs(st), "awg-home") {
		t.Fatal("выход прежнего облака KeenDNS не считается ссылкой")
	}
}
