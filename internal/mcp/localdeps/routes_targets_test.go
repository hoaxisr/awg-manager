package localdeps

import (
	"context"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/routing"
)

type fakeCatalog []routing.TunnelEntry

func (f fakeCatalog) ListAll(context.Context) []routing.TunnelEntry { return f }

func catalogHarness() fakeCatalog {
	return fakeCatalog{
		{ID: "tn-1", Name: "AMS", Type: "managed", Status: "running", Available: true},
		{ID: "system:Proxy0", Name: "Proxy0", Type: "system", Status: "up", Available: true},
		{ID: "system:Wireguard1", Name: "Home server", Type: "system", Status: "up", Available: true, Server: true},
		{ID: "wan:ppp0", Name: "ISP", Type: "wan", Status: "down", Available: false, Warning: "нет адреса\nв NDMS"},
	}
}

// TestLocal_ListRoutingTargets — те же цели, что в выборе веб-интерфейса,
// кроме WireGuard-серверов: это вход для клиентов, а не выход.
func TestLocal_ListRoutingTargets(t *testing.T) {
	l := New(Config{Targets: catalogHarness()})
	got, err := l.ListRoutingTargets(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if len(got) != 3 || got[1].ID != "system:Proxy0" || got[2].ID != "wan:ppp0" || got[2].Available {
		t.Fatalf("got %+v", got)
	}
	for _, g := range got {
		if g.ID == "system:Wireguard1" {
			t.Fatal("a WireGuard server is not a routing target")
		}
		if strings.Contains(g.Warning, "\n") {
			t.Fatalf("a warning must be one line: %q", g.Warning)
		}
	}
	if _, err := New(Config{}).ListRoutingTargets(context.Background()); err == nil {
		t.Fatal("without the catalog the tool must say it is unavailable")
	}
}
