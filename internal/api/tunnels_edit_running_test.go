package api

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"testing/synctest"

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

			edited, err := h.EditTunnel(context.Background(), "awg10", storage.AWGTunnel{
				Peer:         storage.AWGPeer{Endpoint: "198.51.100.2:51820", PublicKey: "pub"},
				ISPInterface: "eth3",
				PingCheck:    &storage.TunnelPingCheck{Enabled: true},
			})
			if err != nil {
				t.Fatal(err)
			}
			// Операторов у оркестратора нет: перезапуск виден по его отказу.
			if got := strings.Contains(strings.Join(log.lines, "\n"), "Restart for routing changes"); got != tc.restarted {
				t.Errorf("перезапуск %v, ожидался %v: %q", got, tc.restarted, log.lines)
			}
			if got := edited.StartError != ""; got != tc.restarted {
				t.Errorf("StartError = %q, отказ перезапуска %v", edited.StartError, tc.restarted)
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

// F1082: подключение сменили, перезапуск не удался — выбор сохранён, а ответ
// называет причину. Удачной правке поля startError не достаётся.
func TestTunnelUpdate_FailedRestartInResponse(t *testing.T) {
	for body, wantError := range map[string]bool{
		`{"ispInterface":"eth3"}`: true,
		`{"name":"новое"}`:        false,
	} {
		h, store := newTunnelsUpdateHarness(t, nil)
		h.svc = &ispChoiceSvc{wan: wan.NewModel(), stubTunnelSvc: stubTunnelSvc{
			stateFn: func(string) tunnel.StateInfo { return tunnel.StateInfo{State: tunnel.StateRunning} }}}
		h.orch = orchestrator.New(store, nil, nil, nil, nil, nil)
		seedTunnel(t, store, &storage.AWGTunnel{ID: "awg10", Name: "t", Enabled: true, Backend: "nativewg",
			Peer: storage.AWGPeer{Endpoint: "198.51.100.1:51820", PublicKey: "pub"}})

		rec := httptest.NewRecorder()
		h.Update(rec, httptest.NewRequest(http.MethodPost, "/tunnels/update?id=awg10", strings.NewReader(body)))

		var resp struct {
			Success bool `json:"success"`
			Data    struct {
				StartError string `json:"startError"`
			} `json:"data"`
		}
		if err := json.Unmarshal(rec.Body.Bytes(), &resp); err != nil || !resp.Success {
			t.Fatalf("%s: %d %s", body, rec.Code, rec.Body)
		}
		if got := resp.Data.StartError; (got != "") != wantError {
			t.Errorf("%s: startError = %q", body, got)
		}
		if saved, _ := store.Get("awg10"); wantError && saved.ISPInterface != "eth3" {
			t.Errorf("выбор подключения не сохранён: %q", saved.ISPInterface)
		}
	}
}

// Вкладку закрыли, пока правка применялась: она сохранена, и перезапуск на новое
// подключение доходит до запуска, а DNS — до выходов AWG. Оркестратор уже
// отменённый перезапуск не начинает. Мутация: контекст запроса → красный.
func TestEditTunnel_ClientGoneRestartCompletes(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	h, store := newTunnelsUpdateHarness(t, nil)
	h.svc = &ispChoiceSvc{wan: wan.NewModel(), stubTunnelSvc: stubTunnelSvc{
		stateFn:  func(string) tunnel.StateInfo { return tunnel.StateInfo{State: tunnel.StateRunning} },
		updateFn: func(context.Context, *storage.AWGTunnel, *storage.AWGTunnel) error { cancel(); return nil },
	}}
	h.orch = orchestrator.New(store, nil, nil, nil, nil, nil)
	synced := false
	h.awgDNSSync = func(ctx context.Context, _ string) error {
		_, limited := ctx.Deadline()
		synced = ctx.Err() == nil && limited
		return nil
	}
	seedTunnel(t, store, &storage.AWGTunnel{ID: "awg10", Name: "t", Enabled: true, Backend: "nativewg",
		Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420},
		Peer:      storage.AWGPeer{Endpoint: "198.51.100.1:51820", PublicKey: "pub"}})

	edited, err := h.EditTunnel(ctx, "awg10", storage.AWGTunnel{ISPInterface: "eth3",
		Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420, DNS: "9.9.9.9"}})
	if err != nil {
		t.Fatal(err)
	}
	// Операторов у оркестратора нет: дошедший до запуска отказывает этим.
	if !strings.Contains(edited.StartError, "backend not available") {
		t.Errorf("до запуска не дошло: %q", edited.StartError)
	}
	if !synced {
		t.Error("DNS выходов AWG: контекст отменён или без срока")
	}
}

// slowConflictsSvc съедает весь срок, данный доведению правки.
type slowConflictsSvc struct{ *ispChoiceSvc }

func (s slowConflictsSvc) CheckAddressConflicts(ctx context.Context, _ string) []string {
	<-ctx.Done()
	return nil
}

// Перезапуск съел общий срок — DNS выходов AWG получает свой, а не истёкший.
// Мутация: awgDNSSync(ctx, …) → красный.
func TestEditTunnel_DNSSyncHasOwnDeadline(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		h, store := newTunnelsUpdateHarness(t, nil)
		h.svc = slowConflictsSvc{&ispChoiceSvc{wan: wan.NewModel()}}
		var syncErr error = errors.New("не вызван")
		h.awgDNSSync = func(ctx context.Context, _ string) error { syncErr = ctx.Err(); return nil }
		seedTunnel(t, store, &storage.AWGTunnel{ID: "awg10", Name: "t", Backend: "nativewg",
			Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420},
			Peer:      storage.AWGPeer{Endpoint: "198.51.100.1:51820", PublicKey: "pub"}})

		if _, err := h.EditTunnel(context.Background(), "awg10", storage.AWGTunnel{
			Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420, DNS: "9.9.9.9"}}); err != nil {
			t.Fatal(err)
		}
		if syncErr != nil {
			t.Errorf("DNS выходов AWG: %v", syncErr)
		}
	})
}
