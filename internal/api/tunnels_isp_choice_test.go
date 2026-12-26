package api

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/service"
	"github.com/hoaxisr/awg-manager/internal/tunnel/wan"
)

// ispChoiceSvc отдаёт один туннель, как настоящий сервис: ISPInterface — из
// записи, WAN-модель знает один ISP.
type ispChoiceSvc struct {
	stubTunnelSvc
	item service.TunnelWithStatus
	wan  *wan.Model
}

func (s *ispChoiceSvc) List(context.Context) ([]service.TunnelWithStatus, error) {
	return []service.TunnelWithStatus{s.item}, nil
}

func (s *ispChoiceSvc) Get(context.Context, string) (*service.TunnelWithStatus, error) {
	it := s.item
	return &it, nil
}

func (s *ispChoiceSvc) WANModel() *wan.Model { return s.wan }

type ispView struct {
	ISPInterface              string `json:"ispInterface"`
	ISPInterfaceLabel         string `json:"ispInterfaceLabel"`
	ResolvedISPInterface      string `json:"resolvedIspInterface"`
	ResolvedISPInterfaceLabel string `json:"resolvedIspInterfaceLabel"`
}

// newISPChoiceHarness — туннель awg21 (nativewg, Wireguard2), запущенный через
// isp; рядом awg20 (nativewg, Wireguard1) и awg12 (kernel, OpkgTun12).
func newISPChoiceHarness(t *testing.T, isp string) (*TunnelsHandler, *storage.AWGTunnelStore) {
	t.Helper()
	model := wan.NewModel()
	model.Populate([]wan.Interface{{Name: "eth3", ID: "ISP", Label: "Провайдер", Up: true}})
	svc := &ispChoiceSvc{wan: model, item: service.TunnelWithStatus{
		ID: "awg21", Name: "proton", ISPInterface: isp, State: tunnel.StateRunning,
		StateInfo: tunnel.StateInfo{State: tunnel.StateRunning, PeerVia: isp},
	}}
	h, store := newTunnelsUpdateHarness(t, &svc.stubTunnelSvc)
	h.svc = svc
	for _, tun := range []*storage.AWGTunnel{
		{ID: "awg12", Name: "kernel", Backend: "kernel"},
		{ID: "awg20", Name: "WARP HEL", Backend: "nativewg", NWGIndex: 1},
		{ID: "awg21", Name: "proton", Backend: "nativewg", NWGIndex: 2, Enabled: true,
			ISPInterface: isp, ISPInterfaceLabel: "сохранённая",
			Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420},
			Peer:      storage.AWGPeer{PublicKey: "pub", Endpoint: "1.2.3.4:51820"}},
	} {
		if err := store.Create(tun); err != nil {
			t.Fatalf("Create %s: %v", tun.ID, err)
		}
	}
	return h, store
}

func getView[T any](t *testing.T, handler http.HandlerFunc, url string) T {
	t.Helper()
	rec := httptest.NewRecorder()
	handler(rec, httptest.NewRequest(http.MethodGet, url, nil))
	var body struct {
		Data T `json:"data"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil || rec.Code != http.StatusOK {
		t.Fatalf("%s: код %d, %v: %s", url, rec.Code, err, rec.Body.String())
	}
	return body.Data
}

// Карточка и список отдают привязку NativeWG тем же значением, каким её
// предлагает список «подключение через»: иначе сохранённый выбор не показан.
func TestTunnelView_NativeWGISPChoice(t *testing.T) {
	cases := []struct {
		name, stored, want, label string
		resolved, resolvedLabel   string
	}{
		{"через nativewg", "Wireguard1", "tunnel:awg20", "Через WARP HEL", "", "Через WARP HEL"},
		{"через kernel", "OpkgTun12", "tunnel:awg12", "Через kernel", "", "Через kernel"},
		{"через WAN", "ISP", "eth3", "сохранённая", "eth3", "Провайдер"},
		{"чужой интерфейс", "Wireguard7", "Wireguard7", "сохранённая", "", "Wireguard7"},
		{"родителя нет", "OpkgTun99", "OpkgTun99", "сохранённая", "", "OpkgTun99"},
		{"сам на себя", "Wireguard2", "Wireguard2", "сохранённая", "", "Wireguard2"},
		{"авто", "", "", "сохранённая", "", ""},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			h, store := newISPChoiceHarness(t, tc.stored)
			before, err := store.Get("awg21")
			if err != nil {
				t.Fatal(err)
			}

			got := getView[ispView](t, h.Get, "/tunnels/get?id=awg21")
			if want := (ispView{ISPInterface: tc.want, ISPInterfaceLabel: tc.label}); got != want {
				t.Errorf("карточка = %+v, want %+v", got, want)
			}
			list := getView[[]ispView](t, h.List, "/tunnels/list")
			if want := (ispView{tc.want, tc.label, tc.resolved, tc.resolvedLabel}); len(list) != 1 || list[0] != want {
				t.Errorf("список = %+v, want %+v", list, want)
			}

			// Круг: окна панели шлют привязку обратно тем же значением.
			var applied string
			h.svc.(*ispChoiceSvc).updateFn = func(_ context.Context, _, next *storage.AWGTunnel) error {
				applied = next.ISPInterface
				return nil
			}
			echo, _ := json.Marshal(map[string]string{"ispInterface": got.ISPInterface, "ispInterfaceLabel": got.ISPInterfaceLabel})
			rec := httptest.NewRecorder()
			h.Update(rec, httptest.NewRequest(http.MethodPost, "/tunnels/update?id=awg21", strings.NewReader(string(echo))))
			if rec.Code != http.StatusOK {
				t.Fatalf("update: код %d: %s", rec.Code, rec.Body.String())
			}
			after, err := store.Get("awg21")
			if err != nil {
				t.Fatal(err)
			}
			if applied != tc.stored || after.ISPInterface != tc.stored {
				t.Errorf("после возврата %q: сервису %q, в записи %q, want %q", got.ISPInterface, applied, after.ISPInterface, tc.stored)
			}
			// Подпись цепочки — текущее имя родителя, остальные прежние.
			before.ISPInterfaceLabel = tc.label
			if !reflect.DeepEqual(after, before) {
				t.Errorf("запись изменилась:\n%+v\n%+v", after, before)
			}
		})
	}
}

// Родителя уже нет: правка отклоняется до записи и до перезапуска туннеля.
// Привязку, которую не меняли, правка другого поля не проверяет.
func TestTunnelUpdate_NativeWGChainParentGone(t *testing.T) {
	update := func(t *testing.T, stored, body string) (*httptest.ResponseRecorder, bool, *storage.AWGTunnel, *storage.AWGTunnel) {
		h, store := newISPChoiceHarness(t, stored)
		called := false
		h.svc.(*ispChoiceSvc).updateFn = func(context.Context, *storage.AWGTunnel, *storage.AWGTunnel) error {
			called = true
			return nil
		}
		before, err := store.Get("awg21")
		if err != nil {
			t.Fatal(err)
		}
		rec := httptest.NewRecorder()
		h.Update(rec, httptest.NewRequest(http.MethodPost, "/tunnels/update?id=awg21", strings.NewReader(body)))
		after, err := store.Get("awg21")
		if err != nil {
			t.Fatal(err)
		}
		return rec, called, before, after
	}

	rec, called, before, after := update(t, "ISP", `{"name":"новое","ispInterface":"tunnel:awg99"}`)
	if rec.Code != http.StatusBadRequest || !strings.Contains(rec.Body.String(), "TUNNEL_CHAIN_PARENT_NOT_FOUND") ||
		!strings.Contains(rec.Body.String(), "туннель awg99 не найден") {
		t.Fatalf("код %d: %s", rec.Code, rec.Body.String())
	}
	if called || !reflect.DeepEqual(after, before) {
		t.Fatalf("отклонённая правка дошла до туннеля (%v) или записи: %+v", called, after)
	}

	rec, _, _, after = update(t, "tunnel:awg99", `{"name":"новое","ispInterface":"tunnel:awg99"}`)
	if rec.Code != http.StatusOK || after.Name != "новое" || after.ISPInterface != "tunnel:awg99" {
		t.Fatalf("правка имени: код %d, %+v", rec.Code, after)
	}
}
