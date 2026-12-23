package api

import (
	"context"
	"errors"
	"path/filepath"
	"testing"
	"time"

	ndmsquery "github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/ndmsinfo"
	"github.com/hoaxisr/awg-manager/internal/warpscout"
)

// F806: цепочка «через туннель» — отказ на себя, на цикл и на неизвестного
// родителя; обычная цепочка и не-цепочка проходят.
func TestValidateTunnelChain(t *testing.T) {
	dir := t.TempDir()
	store := storage.NewAWGTunnelStoreWithLockDir(dir, filepath.Join(dir, "locks"))
	for _, tun := range []*storage.AWGTunnel{
		{ID: "awg10", ISPInterface: "eth3"},
		{ID: "awg11", ISPInterface: "tunnel:awg10"},
		{ID: "awg12", ISPInterface: "tunnel:awg11"},
		// nativewg «через awg12»: хранит NDMS-имя, не tunnel:
		{ID: "awg20", Backend: "nativewg", NWGIndex: 3, ISPInterface: "OpkgTun12"},
	} {
		if err := store.Create(tun); err != nil {
			t.Fatal(err)
		}
	}
	cases := []struct {
		id, isp, code string
	}{
		{"awg11", "tunnel:awg10", ""},
		{"awg11", "eth3", ""},
		{"awg13", "tunnel:awg12", ""},
		{"awg11", "tunnel:awg11", "TUNNEL_CHAIN_CYCLE"},
		{"awg10", "tunnel:awg12", "TUNNEL_CHAIN_CYCLE"},
		{"awg11", "tunnel:awg99", "TUNNEL_CHAIN_PARENT_NOT_FOUND"},
		{"awg10", "tunnel:awg20", "TUNNEL_CHAIN_CYCLE"}, // awg10→awg20(nwg)→awg12→awg11→awg10
		{"awg13", "tunnel:awg20", ""},
	}
	for _, c := range cases {
		err := validateTunnelChain(store, c.id, c.isp)
		var te *TunnelEditError
		got := ""
		if errors.As(err, &te) {
			got = te.Code
		} else if err != nil {
			t.Fatalf("%s→%s: неожиданная ошибка %v", c.id, c.isp, err)
		}
		if got != c.code {
			t.Errorf("%s→%s: код %q, ожидали %q", c.id, c.isp, got, c.code)
		}
	}
}

// F1057: NativeWG хранит родителя NDMS-именем, и круг через него собирался
// правкой карточки. Отказ — до записи и до перезапуска туннеля.
func TestTunnelUpdate_NativeWGChainCycle(t *testing.T) {
	const okReply = ""
	cases := []struct {
		name     string
		parents  map[string]string // привязка остальных туннелей
		stored   string            // привязка awg21 до правки
		sent     string
		code     string
		wantSave string
	}{
		{"сам на себя", nil, "ISP", "tunnel:awg21", "TUNNEL_CHAIN_CYCLE", "ISP"},
		{"сам на себя именем NDMS", nil, "ISP", "Wireguard2", "TUNNEL_CHAIN_CYCLE", "ISP"},
		{"круг из двух NativeWG", map[string]string{"awg20": "Wireguard2"}, "ISP", "tunnel:awg20", "TUNNEL_CHAIN_CYCLE", "ISP"},
		{"круг с kernel", map[string]string{"awg12": "tunnel:awg21"}, "ISP", "tunnel:awg12", "TUNNEL_CHAIN_CYCLE", "ISP"},
		{"круг из трёх", map[string]string{"awg12": "tunnel:awg21", "awg20": "OpkgTun12"}, "ISP", "tunnel:awg20", "TUNNEL_CHAIN_CYCLE", "ISP"},
		{"цепочка без круга", map[string]string{"awg20": "OpkgTun12"}, "ISP", "tunnel:awg20", okReply, "Wireguard1"},
		// Круг сохранён раньше: правка имени проходит, разорвать можно.
		{"сохранённый круг", map[string]string{"awg20": "Wireguard2"}, "Wireguard1", "tunnel:awg20", okReply, "Wireguard1"},
		{"сохранённый круг прежним видом", map[string]string{"awg20": "Wireguard2"}, "tunnel:awg20", "tunnel:awg20", okReply, "Wireguard1"},
		{"сохранён сам на себя", nil, "Wireguard2", "Wireguard2", okReply, "Wireguard2"},
		{"круг разорван через WAN", map[string]string{"awg20": "Wireguard2"}, "Wireguard1", "eth3", okReply, "ISP"},
		{"круг разорван в авто", map[string]string{"awg20": "Wireguard2"}, "Wireguard1", "auto", okReply, ""},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			h, store := newISPChoiceHarness(t, tc.stored)
			for id, isp := range tc.parents {
				if err := store.Update(id, func(p *storage.AWGTunnel) error { p.ISPInterface = isp; return nil }); err != nil {
					t.Fatal(err)
				}
			}
			applied := false
			h.svc.(*ispChoiceSvc).updateFn = func(context.Context, *storage.AWGTunnel, *storage.AWGTunnel) error {
				applied = true
				return nil
			}
			_, err := h.EditTunnel(context.Background(), "awg21", storage.AWGTunnel{Name: "новое", ISPInterface: tc.sent})
			code := okReply
			var te *TunnelEditError
			if errors.As(err, &te) {
				code = te.Code
			} else if err != nil {
				t.Fatal(err)
			}
			after, gerr := store.Get("awg21")
			if gerr != nil {
				t.Fatal(gerr)
			}
			wantName := "новое"
			if tc.code != okReply {
				wantName = "proton"
			}
			if code != tc.code || applied != (tc.code == okReply) || after.ISPInterface != tc.wantSave || after.Name != wantName {
				t.Errorf("код %q (ждали %q), применено %v, в записи %q (ждали %q), имя %q",
					code, tc.code, applied, after.ISPInterface, tc.wantSave, after.Name)
			}
		})
	}
}

// Отказ «на OS4» — про kernel: у NativeWG «подключение через» держит прошивка.
// Круг NativeWG отклоняется и там.
func TestTunnelUpdate_ChainOnOS4(t *testing.T) {
	ndmsinfo.Reset()
	t.Cleanup(ndmsinfo.Reset)
	fg := ndmsquery.NewFakeGetter()
	fg.SetJSON("/show/version", `{"release":"4.03.C.1.0-1","ndw":{"components":"base"}}`)
	if err := ndmsinfo.Init(context.Background(), ndmsquery.NewSystemInfoStore(fg, nil), 10*time.Second); err != nil {
		t.Fatal(err)
	}
	h, store := newISPChoiceHarness(t, "ISP")
	for _, c := range []struct{ id, sent, code, saved string }{
		{"awg12", "tunnel:awg20", "TUNNEL_CHAIN_UNSUPPORTED", ""},
		{"awg21", "tunnel:awg21", "TUNNEL_CHAIN_CYCLE", "ISP"},
		{"awg21", "tunnel:awg20", "", "Wireguard1"},
	} {
		_, err := h.EditTunnel(context.Background(), c.id, storage.AWGTunnel{ISPInterface: c.sent})
		var te *TunnelEditError
		code := ""
		if errors.As(err, &te) {
			code = te.Code
		}
		after, gerr := store.Get(c.id)
		if gerr != nil {
			t.Fatal(gerr)
		}
		if code != c.code || after.ISPInterface != c.saved {
			t.Errorf("%s→%s: код %q (ждали %q), в записи %q (ждали %q)", c.id, c.sent, code, c.code, after.ISPInterface, c.saved)
		}
	}
}

// Внешний туннель ссылается на номер удалённого, а новый каскадный занял
// именно его: привязка нового к внешнему замкнула бы круг.
func TestWarpOps_CascadeRefusesCycle(t *testing.T) {
	ops, _ := newSystemSwapTestHarness(t)
	dir := t.TempDir()
	ops.Store = storage.NewAWGTunnelStoreWithLockDir(dir, filepath.Join(dir, "locks"))
	for _, tun := range []*storage.AWGTunnel{
		{ID: "awg50", Backend: "nativewg", NWGIndex: 1, ISPInterface: "Wireguard5"},
		{ID: "awg60", Backend: "nativewg", NWGIndex: 5, Peer: storage.AWGPeer{PublicKey: warpscout.WarpPeerPublicKey}},
	} {
		if err := ops.Store.Create(tun); err != nil {
			t.Fatal(err)
		}
	}
	err := ops.bindManagedVia(context.Background(), "awg60", "Wireguard1", "WARP")
	var te *TunnelEditError
	if !errors.As(err, &te) || te.Code != "TUNNEL_CHAIN_CYCLE" {
		t.Errorf("err = %v, ждали отказ о круге", err)
	}
	if got, _ := ops.Store.Get("awg60"); got.ISPInterface != "" {
		t.Errorf("привязка записана: %q", got.ISPInterface)
	}
	// Без круга привязка проходит.
	if err := ops.Store.Update("awg50", func(t *storage.AWGTunnel) error { t.ISPInterface = "ISP"; return nil }); err != nil {
		t.Fatal(err)
	}
	if err := ops.bindManagedVia(context.Background(), "awg60", "Wireguard1", "WARP"); err != nil {
		t.Errorf("обычная привязка: %v", err)
	}
	if got, _ := ops.Store.Get("awg60"); got.ISPInterface != "Wireguard1" {
		t.Errorf("в записи %q", got.ISPInterface)
	}
}
