package routesmigrate

import (
	"context"
	"errors"
	"reflect"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
)

type fakeNames struct {
	resolve map[string]string
	nwg     map[string]int
	system  map[string]string
	exists  map[string]bool
}

func (f fakeNames) Exists(_ context.Context, id string) bool { return f.exists[id] }

func (f fakeNames) ResolveSystemName(_ context.Context, ndms string) string {
	if k, ok := f.system[ndms]; ok {
		return k
	}
	return ndms
}

func (f fakeNames) ResolveInterface(_ context.Context, id string) (string, error) {
	if n, ok := f.resolve[id]; ok {
		return n, nil
	}
	return "", errors.New("unknown")
}

func (f fakeNames) IsNativeWG(id string) (int, bool) { i, ok := f.nwg[id]; return i, ok }

var liveIfaces = []fircpkg.Iface{
	{ID: "nwg0", NDMSName: "Wireguard0"},
	{ID: "blackhole"},
}

func TestKernelNames_ByNDMSName(t *testing.T) {
	names, losses := KernelNames(context.Background(),
		[]Target{{TunnelID: "x", NDMSName: "Wireguard0"}}, liveIfaces, fakeNames{})
	if !reflect.DeepEqual(names, []string{"nwg0"}) || len(losses) != 0 {
		t.Fatalf("names=%v losses=%v", names, losses)
	}
}

func TestKernelNames_StaticResolvesViaSource(t *testing.T) {
	names, losses := KernelNames(context.Background(),
		[]Target{{TunnelID: "nwgtun"}}, liveIfaces,
		fakeNames{resolve: map[string]string{"nwgtun": "Wireguard0"}})
	if !reflect.DeepEqual(names, []string{"nwg0"}) || len(losses) != 0 {
		t.Fatalf("names=%v losses=%v", names, losses)
	}
}

func TestKernelNames_StoppedTunnelStillNamed(t *testing.T) {
	names, losses := KernelNames(context.Background(),
		[]Target{{TunnelID: "awg10", NDMSName: "OpkgTun10"}}, liveIfaces,
		fakeNames{exists: map[string]bool{"awg10": true}})
	if !reflect.DeepEqual(names, []string{"opkgtun10"}) || len(losses) != 0 {
		t.Fatalf("names=%v losses=%v", names, losses)
	}
}

// Удалённый туннель: имя по TunnelID указало бы на несуществующий выход.
func TestKernelNames_DeletedTunnelIsLoss(t *testing.T) {
	names, losses := KernelNames(context.Background(),
		[]Target{{TunnelID: "awg11"}, {TunnelID: "nw2", NDMSName: "Wireguard7"}}, liveIfaces, fakeNames{})
	if len(names) != 0 || len(losses) != 2 ||
		!strings.Contains(losses[0], "awg11") || !strings.Contains(losses[1], "Wireguard7") {
		t.Fatalf("names=%v losses=%v", names, losses)
	}
}

func TestKernelNames_GoneWANIsLoss(t *testing.T) {
	names, losses := KernelNames(context.Background(),
		[]Target{{TunnelID: "wan:ppp9"}}, liveIfaces, fakeNames{})
	if len(names) != 0 || len(losses) != 1 || !strings.Contains(losses[0], "wan:ppp9") {
		t.Fatalf("names=%v losses=%v", names, losses)
	}
}

func TestKernelNames_NativeWGStopped(t *testing.T) {
	names, _ := KernelNames(context.Background(),
		[]Target{{TunnelID: "nw1", NDMSName: "Wireguard5"}}, liveIfaces,
		fakeNames{nwg: map[string]int{"nw1": 5}, exists: map[string]bool{"nw1": true}})
	if !reflect.DeepEqual(names, []string{"nwg5"}) {
		t.Fatalf("names=%v", names)
	}
}

func TestKernelNames_WAN(t *testing.T) {
	names, _ := KernelNames(context.Background(),
		[]Target{{TunnelID: "wan:ppp0"}}, liveIfaces, fakeNames{exists: map[string]bool{"wan:ppp0": true}})
	if !reflect.DeepEqual(names, []string{"ppp0"}) {
		t.Fatalf("names=%v", names)
	}
}

func TestKernelNames_OS4LiveID(t *testing.T) {
	live := []fircpkg.Iface{{ID: "SomeIf"}}
	names, _ := KernelNames(context.Background(),
		[]Target{{TunnelID: "system:SomeIf", NDMSName: "SomeIf"}}, live, fakeNames{})
	if !reflect.DeepEqual(names, []string{"SomeIf"}) {
		t.Fatalf("names=%v", names)
	}
}

func TestKernelNames_Unresolved(t *testing.T) {
	names, losses := KernelNames(context.Background(),
		[]Target{{TunnelID: "system:Gone", NDMSName: "Gone"}}, liveIfaces, fakeNames{})
	if len(names) != 0 || len(losses) != 1 || !strings.Contains(losses[0], "Gone") {
		t.Fatalf("names=%v losses=%v", names, losses)
	}
}

func TestKernelNames_OrderAndDedupe(t *testing.T) {
	names, _ := KernelNames(context.Background(), []Target{
		{TunnelID: "wan:ppp0"}, {TunnelID: "x", NDMSName: "Wireguard0"}, {TunnelID: "wan:ppp0"},
	}, liveIfaces, fakeNames{exists: map[string]bool{"wan:ppp0": true}})
	if !reflect.DeepEqual(names, []string{"ppp0", "nwg0"}) {
		t.Fatalf("names=%v", names)
	}
}

func TestKernelNames_StoppedSystemTunnel(t *testing.T) {
	src := fakeNames{system: map[string]string{"Wireguard1": "nwg1"}, exists: map[string]bool{"system:Wireguard1": true}}
	names, losses := KernelNames(context.Background(),
		[]Target{{TunnelID: "system:Wireguard1", NDMSName: "Wireguard1"}}, liveIfaces, src)
	if !reflect.DeepEqual(names, []string{"nwg1"}) || len(losses) != 0 {
		t.Fatalf("names=%v losses=%v", names, losses)
	}
	// Резолвер вернул то же имя — это «не знаю».
	names, losses = KernelNames(context.Background(),
		[]Target{{TunnelID: "system:Wireguard9", NDMSName: "Wireguard9"}}, liveIfaces, fakeNames{})
	if len(names) != 0 || len(losses) != 1 {
		t.Fatalf("names=%v losses=%v", names, losses)
	}
}
