package api

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/service"
)

type threeTunnelsSvc struct{ stubTunnelSvc }

func (*threeTunnelsSvc) List(context.Context) ([]service.TunnelWithStatus, error) {
	return []service.TunnelWithStatus{{ID: "awg10", Enabled: true}, {ID: "awg11", Enabled: true}, {ID: "awg12", Enabled: true}}, nil
}

// F1085: клиент ушёл после первого туннеля — за остальные не берёмся, и сбоев
// по ним не записываем. Мутация: без выхода из цикла → красный.
func TestRestartAll_ClientGoneStopsQueue(t *testing.T) {
	for name, want := range map[string]int{"ушёл": 1, "ждёт": 3} {
		ctx, cancel := context.WithCancel(context.Background())
		defer cancel()
		_, store := newTunnelsUpdateHarness(t, nil)
		svc := &threeTunnelsSvc{stubTunnelSvc{stateFn: func(string) tunnel.StateInfo {
			if name == "ушёл" {
				cancel()
			}
			return tunnel.StateInfo{}
		}}}
		h := NewControlHandler(svc, store, nil)
		h.orch = orchestrator.New(store, nil, nil, nil, nil, nil)

		rec := httptest.NewRecorder()
		h.RestartAll(rec, httptest.NewRequest(http.MethodPost, "/control/restart-all", nil).WithContext(ctx))

		var resp struct {
			Data []struct{ ID string } `json:"data"`
		}
		if err := json.Unmarshal(rec.Body.Bytes(), &resp); err != nil {
			t.Fatal(err)
		}
		if len(resp.Data) != want {
			t.Errorf("%s: взято туннелей %d, ожидалось %d: %s", name, len(resp.Data), want, rec.Body)
		}
	}
}
