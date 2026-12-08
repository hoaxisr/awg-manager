package main

import (
	"context"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// I6: DNS для маршрута загрузчика через выход AWG берётся по интерфейсу
// выхода (bind_interface → туннель → его DNS): тег выхода любой.
func TestAWGIfaceDNS(t *testing.T) {
	store := storage.NewAWGTunnelStoreWithLockDir(t.TempDir(), t.TempDir())
	for _, tun := range []*storage.AWGTunnel{
		{ID: "awg11", Name: "Work", Interface: storage.AWGInterface{DNS: "10.8.0.1, 1.1.1.1"}},
		{ID: "awg12", Name: "NL", Backend: "nativewg", NWGIndex: 4, Interface: storage.AWGInterface{DNS: "9.9.9.9"}},
	} {
		if err := store.Create(tun); err != nil {
			t.Fatal(err)
		}
	}
	a := awgIfaceDNS{store: store}
	ctx := context.Background()
	kernel := awgKernelIface(&storage.AWGTunnel{ID: "awg11"})
	if got := a.DNSForIface(ctx, kernel); strings.Join(got, ",") != "10.8.0.1,1.1.1.1" {
		t.Fatalf("%s = %v", kernel, got)
	}
	if got := a.DNSForIface(ctx, "nwg4"); strings.Join(got, ",") != "9.9.9.9" {
		t.Fatalf("nwg4 = %v", got)
	}
	// Системный туннель DNS не несёт.
	if got := a.DNSForIface(ctx, "nwg5"); got != nil {
		t.Fatalf("nwg5 = %v", got)
	}
}
