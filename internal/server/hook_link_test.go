package server

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"testing"
	"testing/synctest"

	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/ndms"
	ndmsevents "github.com/hoaxisr/awg-manager/internal/ndms/events"
	ndmsquery "github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel/systemtunnel"
)

// Хук link у системного туннеля: рукопожатие пропало или вернулось. Панель
// узнаёт об этом сразу и по подсказке читает уже новое состояние, хотя прежнее
// прочитано только что. Прочие интерфейсы, слои и уровни подсказки не дают.
func TestLinkHook_SystemTunnel_ListInvalidated(t *testing.T) {
	detail := func(state string, online bool) json.RawMessage {
		return json.RawMessage(fmt.Sprintf(`{"state":%q,"wireguard":{"peer":[{"public-key":"pk","online":%v}]}}`, state, online))
	}
	for name, tc := range map[string]struct {
		id, layer, level string
		want             bool
		reads            int    // чтений списка RCI на хук: чужие и свои туннели — ни одного
		stateWas         string // "" — up
		failList         error
	}{
		"рукопожатие есть":    {"Wireguard0", "link", "running", true, 1, "", nil},
		"рукопожатие пропало": {"Wireguard0", "link", "pending", true, 1, "", nil},
		"только что поднят":   {"Wireguard0", "link", "running", true, 1, "down", nil},
		"RCI не ответил":      {"Wireguard0", "link", "running", true, 1, "", errors.New("нет ответа")},
		"выключен":            {"Wireguard0", "link", "disabled", false, 0, "", nil},
		"другой слой":         {"Wireguard0", "ipv6", "running", false, 0, "", nil},
		"наш NativeWG":        {"Wireguard1", "link", "running", false, 0, "", nil},
		"сервер":              {"Wireguard2", "link", "running", false, 0, "", nil},
		"встроенный сервер":   {"Wireguard3", "link", "running", false, 1, "", nil},
		"ещё не поднят":       {"Wireguard4", "link", "pending", false, 1, "", nil},
		"не Wireguard":        {"ISP", "link", "running", false, 0, "", nil},
	} {
		t.Run(name, func(t *testing.T) {
			s, _ := newGuardServer(t)
			f := ndmsquery.NewFakeNDMS(
				ndms.Interface{ID: "Wireguard0", Type: "Wireguard"},
				ndms.Interface{ID: "Wireguard1", Type: "Wireguard"},
				ndms.Interface{ID: "Wireguard2", Type: "Wireguard"},
				ndms.Interface{ID: "Wireguard3", Type: "Wireguard", Description: ndms.BuiltInVPNServerDescription},
				ndms.Interface{ID: "Wireguard4", Type: "Wireguard"},
				ndms.Interface{ID: "ISP", Type: "GigabitEthernet"},
			)
			was := tc.level == "pending"
			for i := range 4 {
				f.SetDetail(fmt.Sprintf("Wireguard%d", i), detail(cmp.Or(tc.stateWas, "up"), was))
			}
			s.ndmsQueries = ndmsquery.NewQueries(ndmsquery.Deps{Getter: f, Logger: ndmsquery.NopLogger(), IsOS5: func() bool { return true }})
			s.systemTunnelService = systemtunnel.New(s.ndmsQueries, nil, nil, nil)
			dir := t.TempDir()
			s.tunnels = storage.NewAWGTunnelStoreWithLockDir(dir, dir)
			if err := s.tunnels.Create(&storage.AWGTunnel{ID: "awg20", Name: "n", Backend: "nativewg", NWGIndex: 1}); err != nil {
				t.Fatal(err)
			}
			if err := s.settings.MarkServerInterface("Wireguard2"); err != nil {
				t.Fatal(err)
			}
			s.hookSink = api.NewHookSink(nil, nil)
			s.registerRoutes(http.NewServeMux())

			ctx := context.Background()
			if _, err := s.systemTunnelService.ListFresh(ctx); err != nil { // панель читала только что
				t.Fatal(err)
			}
			for i := range 4 {
				f.SetDetail(fmt.Sprintf("Wireguard%d", i), detail("up", !was))
			}
			f.FailList(tc.failList)
			before := f.ListCalls()
			_, ch, unsub := s.bus.Subscribe()
			defer unsub()
			synctest.Test(t, func(t *testing.T) {
				s.hookSink.Handle(ndmsevents.Event{Type: ndmsevents.EventIfLayerChanged, ID: tc.id, Layer: tc.layer, Level: tc.level})
				synctest.Wait()
			})

			if got := f.ListCalls() - before; got != tc.reads {
				t.Errorf("чтений списка %d, ожидалось %d", got, tc.reads)
			}
			published := false
			for len(ch) > 0 {
				if e, ok := (<-ch).Data.(events.ResourceInvalidatedEvent); ok && e.Resource == events.ResourceTunnels {
					published = true
				}
			}
			if published != tc.want {
				t.Fatalf("подсказка %v, ожидалась %v", published, tc.want)
			}
			if !tc.want {
				return
			}
			f.FailList(nil)
			list, err := s.systemTunnelService.ListFresh(ctx)
			if err != nil {
				t.Fatal(err)
			}
			for _, tun := range list {
				if tun.ID == tc.id && (tun.Peer == nil || tun.Peer.Online == was) {
					t.Fatalf("по подсказке прочитано прежнее состояние: %+v", tun.Peer)
				}
			}
		})
	}
}
