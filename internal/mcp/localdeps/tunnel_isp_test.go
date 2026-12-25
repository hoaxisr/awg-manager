package localdeps

import (
	"context"
	"reflect"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/api"
	mcpsrv "github.com/hoaxisr/awg-manager/internal/mcp"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/service"
	"github.com/hoaxisr/awg-manager/internal/tunnel/wan"
)

// ispTunnels читает ISPInterface из записи, как настоящий сервис.
type ispTunnels struct {
	*fakeTunnels
	store *storage.AWGTunnelStore
	wan   *wan.Model
}

func (f *ispTunnels) Get(_ context.Context, id string) (*service.TunnelWithStatus, error) {
	st, err := f.store.Get(id)
	if err != nil {
		return nil, err
	}
	return &service.TunnelWithStatus{ID: id, Name: st.Name, Backend: st.Backend, ISPInterface: st.ISPInterface}, nil
}
func (f *ispTunnels) WANModel() *wan.Model { return f.wan }
func (f *ispTunnels) Update(context.Context, *storage.AWGTunnel, *storage.AWGTunnel) error {
	return nil
}
func (f *ispTunnels) GetState(context.Context, string) tunnel.StateInfo      { return tunnel.StateInfo{} }
func (f *ispTunnels) CheckAddressConflicts(context.Context, string) []string { return nil }

// TestLocal_ISPInterfaceRoundTrip — прочитанную привязку можно прислать
// обратно: она в том виде, который принимает правка, и запись та же. Правку
// ведёт настоящий обработчик карточки.
func TestLocal_ISPInterfaceRoundTrip(t *testing.T) {
	for _, tc := range []struct {
		name, backend, stored, want string
		refused                     bool
	}{
		{name: "nativewg авто", backend: "nativewg", want: "auto"},
		{name: "nativewg через WAN", backend: "nativewg", stored: "ISP", want: "wan:ppp0"},
		{name: "nativewg через nativewg", backend: "nativewg", stored: "Wireguard1", want: "tunnel:awg20"},
		{name: "nativewg через kernel", backend: "nativewg", stored: "OpkgTun12", want: "tunnel:awg12"},
		{name: "kernel авто", backend: "kernel", want: "auto"},
		{name: "kernel через WAN", backend: "kernel", stored: "ppp0", want: "wan:ppp0"},
		{name: "kernel через туннель", backend: "kernel", stored: "tunnel:awg20", want: "tunnel:awg20"},
		// Такого выхода правка не предлагает — показываем как есть.
		{name: "чужой интерфейс", backend: "nativewg", stored: "Wireguard7", want: "Wireguard7", refused: true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			l, ft, _, _ := newLocal(t)
			store := l.c.TunnelStore
			for _, tun := range []*storage.AWGTunnel{
				{ID: "awg12", Name: "kernel", Backend: "kernel"},
				{ID: "awg20", Name: "WARP", Backend: "nativewg", NWGIndex: 1},
				{ID: "awg21", Name: "proton", Backend: tc.backend, NWGIndex: 2, ISPInterface: tc.stored},
			} {
				if err := store.Create(tun); err != nil {
					t.Fatal(err)
				}
			}
			model := wan.NewModel()
			model.Populate([]wan.Interface{{Name: "ppp0", ID: "ISP", Label: "ISP", Up: true}})
			svc := &ispTunnels{fakeTunnels: ft, store: store, wan: model}
			l.c.Tunnels = svc
			l.c.TunnelEdit = api.NewTunnelsHandler(svc, store, nil).EditTunnelWith
			l.c.Targets = fakeCatalog{
				{ID: "awg12", Name: "kernel", Type: "managed"},
				{ID: "awg20", Name: "WARP", Type: "managed"},
				{ID: "wan:ppp0", Name: "ISP", Type: "wan"},
			}

			ctx := context.Background()
			before, err := store.Get("awg21")
			if err != nil {
				t.Fatal(err)
			}
			read, err := l.GetTunnel(ctx, "awg21")
			if err != nil {
				t.Fatal(err)
			}
			if read.ISPInterface != tc.want {
				t.Fatalf("прочитано %q, want %q", read.ISPInterface, tc.want)
			}
			back, _, err := l.UpdateTunnelSettings(ctx, mcpsrv.TunnelSettingsInput{TunnelID: "awg21", ISPInterface: &read.ISPInterface})
			if (err != nil) != tc.refused {
				t.Fatalf("прислали обратно %q: %v", read.ISPInterface, err)
			}
			if !tc.refused && back.ISPInterface != tc.want {
				t.Fatalf("после правки %q, want %q", back.ISPInterface, tc.want)
			}
			after, err := store.Get("awg21")
			if err != nil {
				t.Fatal(err)
			}
			// Подпись правка берёт из каталога.
			after.ISPInterfaceLabel = before.ISPInterfaceLabel
			if !reflect.DeepEqual(after, before) {
				t.Fatalf("запись изменилась: %+v, была %+v", after, before)
			}
		})
	}
}
