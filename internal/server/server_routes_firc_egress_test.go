package server

import (
	"context"
	"errors"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/routing"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

type fakeFircReader struct {
	tunnels  []fircpkg.Tunnel
	states   []fircpkg.TunnelState
	err      error
	stateErr error
	hits     int
}

func (f *fakeFircReader) Tunnels(context.Context) ([]fircpkg.Tunnel, error) {
	f.hits++
	return f.tunnels, f.err
}

func (f *fakeFircReader) TunnelsState(context.Context) ([]fircpkg.TunnelState, error) {
	f.hits++
	return f.states, f.stateErr
}

func (f *fakeFircReader) Groups(context.Context) ([]fircpkg.GroupBrief, error) {
	f.hits++
	return nil, f.err
}

func (f *fakeFircReader) GroupsWithRules(context.Context) ([]fircpkg.GroupDetail, error) {
	return nil, f.err
}

func (f *fakeFircReader) Events(context.Context, int64) (fircpkg.EventsPage, error) {
	return fircpkg.EventsPage{}, f.err
}

func TestServerListFircEgressTunnels(t *testing.T) {
	reader := &fakeFircReader{
		tunnels: []fircpkg.Tunnel{
			{ID: "t1", Device: "tunvless0", Description: "Vless DE", Enable: true},
			{ID: "t2", Device: "tunvless1", Description: "Disabled NL", Enable: false},
			{ID: "t3", Device: "tunvless2", Enable: true},
			{ID: "t4", Device: "   ", Description: "Missing device", Enable: true},
		},
		states: []fircpkg.TunnelState{{ID: "t1", Device: "tunvless0", Status: "UP"}},
	}

	settings := storage.NewSettingsStore(t.TempDir())
	if err := settings.Update(func(st *storage.Settings) error {
		st.SingboxRouter.RoutingEngine = "sing-box"
		return nil
	}); err != nil {
		t.Fatalf("settings.Update(sing-box): %v", err)
	}
	srv := &Server{settings: settings, fircReader: reader}

	ctx := context.Background()
	if got := srv.listFircEgressTunnels(ctx); got != nil {
		t.Fatalf("expected nil entries when routingEngine=sing-box, got %+v", got)
	}
	if reader.hits != 0 {
		t.Fatalf("expected no daemon reads when routingEngine=sing-box, got %d", reader.hits)
	}

	if err := settings.Update(func(st *storage.Settings) error {
		st.SingboxRouter.RoutingEngine = "firc"
		return nil
	}); err != nil {
		t.Fatalf("settings.Update(firc): %v", err)
	}

	got := srv.listFircEgressTunnels(ctx)
	want := []routing.TunnelEntry{
		{ID: "firc:tunvless0", Name: "Vless DE", Iface: "tunvless0", Type: "firc", Status: "up", Available: true},
		{ID: "firc:tunvless1", Name: "Disabled NL", Iface: "tunvless1", Type: "firc", Status: "off", Available: false},
		{ID: "firc:tunvless2", Name: "tunvless2", Iface: "tunvless2", Type: "firc", Status: "unknown", Available: false},
	}
	if len(got) != len(want) {
		t.Fatalf("expected %d entries, got %d: %+v", len(want), len(got), got)
	}
	for i := range want {
		if got[i] != want[i] {
			t.Errorf("entry[%d] mismatch:\n  got:  %+v\n  want: %+v", i, got[i], want[i])
		}
	}

	// Без состояния туннели всё равно перечисляются.
	reader.stateErr = errors.New("state unavailable")
	if got := srv.listFircEgressTunnels(ctx); len(got) != 3 || got[0].Status != "unknown" || got[0].Available {
		t.Fatalf("entries without state: %+v", got)
	}
}

// Пакет не в ready или демон не отвечает — пустой список.
func TestServerListFircEgressTunnels_ReaderErrorIsEmpty(t *testing.T) {
	settings := storage.NewSettingsStore(t.TempDir())
	if err := settings.Update(func(st *storage.Settings) error {
		st.SingboxRouter.RoutingEngine = "firc"
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	reader := &fakeFircReader{tunnels: []fircpkg.Tunnel{{ID: "t1", Device: "tunvless0", Enable: true}}, err: errors.New("not ready")}
	srv := &Server{settings: settings, fircReader: reader}
	if got := srv.listFircEgressTunnels(context.Background()); got != nil {
		t.Fatalf("expected nil entries on reader error, got %+v", got)
	}
	if got := (&Server{settings: settings}).listFircEgressTunnels(context.Background()); got != nil {
		t.Fatalf("expected nil entries without reader, got %+v", got)
	}
}
