package api

import (
	"context"
	"fmt"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/wan"
)

type messageLog struct{ lines []string }

func (l *messageLog) AppLog(_ logging.Level, _, _, _, _, message string) {
	l.lines = append(l.lines, message)
}

type startedMonitors struct {
	mockPingCheckService
	ids []string
}

func (m *startedMonitors) StartMonitoring(id, _ string, _ ...bool) { m.ids = append(m.ids, id) }

// Правка меняет сервер, WAN и включает проверку связи разом. Пир поставлен
// заново, рукопожатия ещё нет, и состояние после правки уже не «работает» — но
// туннель работал: он перезапускается на новый WAN, и мониторинг включается.
// Не работавший или остановленный по ходу правки не поднимают. Туннель, который
// не может подняться, перезапускается на выбранный WAN тоже: одной привязки
// правка роутеру не шлёт (kernel маршрут переносит сам).
func TestEditTunnel_ServerWithWANAndPingCheck(t *testing.T) {
	for name, tc := range map[string]struct {
		before    tunnel.State
		stopped   bool
		off       bool // выключен в панели
		backend   string
		restarted bool
		monitored bool
	}{
		"работал":    {tunnel.StateRunning, false, false, "nativewg", true, true},
		"не работал": {tunnel.StateStopped, false, false, "nativewg", false, false},
		"остановлен, пока правили": {tunnel.StateRunning, true, false, "nativewg", false, false},
		"поднимается":              {tunnel.StateStarting, false, false, "nativewg", true, false},
		"сломан":                   {tunnel.StateBroken, false, false, "nativewg", true, false},
		"сломан и остановлен, пока правили": {tunnel.StateBroken, true, false, "nativewg", false, false},
		"выключен": {tunnel.StateDisabled, false, true, "nativewg", false, false},
		"выключен, но поднят снаружи": {tunnel.StateStarting, false, true, "nativewg", false, false},
		"kernel сломан":               {tunnel.StateBroken, false, false, "kernel", false, false},
	} {
		t.Run(name, func(t *testing.T) {
			state := tc.before
			var store *storage.AWGTunnelStore
			stub := &stubTunnelSvc{
				stateFn: func(string) tunnel.StateInfo { return tunnel.StateInfo{State: state} },
				updateFn: func(context.Context, *storage.AWGTunnel, *storage.AWGTunnel) error {
					state = tunnel.StateBroken
					if tc.stopped {
						return store.Update("awg10", func(rec *storage.AWGTunnel) error { rec.Enabled = false; return nil })
					}
					return nil
				},
			}
			h, st := newTunnelsUpdateHarness(t, stub)
			store = st
			h.svc = &ispChoiceSvc{stubTunnelSvc: *stub, wan: wan.NewModel()}
			log, pings := &messageLog{}, &startedMonitors{}
			h.log = logging.NewScopedLogger(log, logging.GroupTunnel, logging.SubLifecycle)
			h.pingCheck = pings
			h.orch = orchestrator.New(store, nil, nil, nil, nil, nil)
			seedTunnel(t, store, &storage.AWGTunnel{ID: "awg10", Name: "t", Enabled: !tc.off, Backend: tc.backend,
				Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420},
				Peer:      storage.AWGPeer{Endpoint: "198.51.100.1:51820", PublicKey: "pub"}})

			if _, err := h.EditTunnel(context.Background(), "awg10", storage.AWGTunnel{
				Peer:         storage.AWGPeer{Endpoint: "198.51.100.2:51820", PublicKey: "pub"},
				ISPInterface: "eth3",
				PingCheck:    &storage.TunnelPingCheck{Enabled: true},
			}); err != nil {
				t.Fatal(err)
			}
			// Операторов у оркестратора нет: перезапуск виден по его отказу.
			if got := strings.Contains(strings.Join(log.lines, "\n"), "Restart for routing changes"); got != tc.restarted {
				t.Errorf("перезапуск %v, ожидался %v: %q", got, tc.restarted, log.lines)
			}
			if got := len(pings.ids) == 1; got != tc.monitored {
				t.Errorf("мониторинг %v, ожидался %v", pings.ids, tc.monitored)
			}
		})
	}
}

// Правка туннеля без связи, чей сервер сейчас не узнать, сохраняется с
// предупреждением, а не отвергается.
func TestEditTunnel_ApplyDeferred_SavedWithWarning(t *testing.T) {
	h, store := newTunnelsUpdateHarness(t, &stubTunnelSvc{
		updateFn: func(context.Context, *storage.AWGTunnel, *storage.AWGTunnel) error {
			return fmt.Errorf("%w: setconf", tunnel.ErrApplyDeferred)
		},
	})
	seedTunnel(t, store, &storage.AWGTunnel{ID: "awg10", Name: "t", Enabled: true,
		Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420},
		Peer:      storage.AWGPeer{Endpoint: "198.51.100.1:51820", PublicKey: "pub"}})
	edited, err := h.EditTunnel(context.Background(), "awg10", storage.AWGTunnel{
		Peer: storage.AWGPeer{Endpoint: "198.51.100.2:51820", PublicKey: "pub"}})
	if err != nil || len(edited.Warnings) != 1 || !strings.Contains(edited.Warnings[0], "когда появится связь") {
		t.Fatalf("edited = %+v, err = %v", edited, err)
	}
	if saved, _ := store.Get("awg10"); saved.Peer.Endpoint != "198.51.100.2:51820" {
		t.Fatalf("правка не сохранена: %+v", saved.Peer)
	}
}
