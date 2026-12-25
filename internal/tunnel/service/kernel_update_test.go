package service

import (
	"context"
	"os"
	"strings"
	"sync"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/ops"
)

// F799: правка kernel-туннеля без линка доезжает до ядра сразу.

// confAtApply — оператор, запоминающий .conf в момент применения: он и есть то,
// что уходит в ядро.
type confAtApply struct {
	*MockOperator
	applied []string
}

var _ ops.Operator = (*confAtApply)(nil)

func (o *confAtApply) ApplyConfig(ctx context.Context, id, path string) error {
	b, _ := os.ReadFile(path)
	o.applied = append(o.applied, string(b))
	return o.MockOperator.ApplyConfig(ctx, id, path)
}

// stateBox — состояние, меняемое по ходу правки.
type stateBox struct {
	mu sync.Mutex
	st tunnel.State
}

func (b *stateBox) GetState(context.Context, string) tunnel.StateInfo {
	b.mu.Lock()
	defer b.mu.Unlock()
	return tunnel.StateInfo{State: b.st, BackendType: "kernel"}
}

func (b *stateBox) set(st tunnel.State) {
	b.mu.Lock()
	b.st = st
	b.mu.Unlock()
}

func kernelUpdateRig(t *testing.T, st tunnel.State) (*ServiceImpl, *confAtApply, *stateBox) {
	t.Helper()
	s, _ := serviceWithStore(t)
	op, box := &confAtApply{MockOperator: &MockOperator{SetupEndpointRouteIP: "198.51.100.2"}}, &stateBox{st: st}
	s.legacyOperator, s.state = op, box
	return s, op, box
}

// kernelEdit — чиним сервер, ключ, MTU и DNS одной правкой.
func kernelEdit() (old, upd *storage.AWGTunnel) {
	old = &storage.AWGTunnel{ID: "awg10", Name: "k", Backend: "kernel", ISPInterface: "ppp0",
		Interface: storage.AWGInterface{Address: "10.0.0.1/32", MTU: 1420, DNS: "1.1.1.1"},
		Peer:      storage.AWGPeer{PublicKey: "old-key", Endpoint: "198.51.100.1:51820", AllowedIPs: []string{"0.0.0.0/0"}}}
	cp := *old
	cp.Interface.MTU, cp.Interface.DNS = 1280, "8.8.8.8"
	cp.Peer.PublicKey, cp.Peer.Endpoint = "new-key", "198.51.100.2:51820"
	return old, &cp
}

func wantApplied(t *testing.T, op *confAtApply) {
	t.Helper()
	if len(op.applied) != 1 || !strings.Contains(op.applied[0], "new-key") {
		t.Errorf("в ядро ушло: %q", op.applied)
	}
	if len(op.SetMTUCalls) != 1 || op.SetMTUCalls[0].MTU != 1280 {
		t.Errorf("MTU: %v", op.SetMTUCalls)
	}
	if len(op.SyncDNSCalls) != 1 || op.SyncDNSCalls[0][0] != "8.8.8.8" {
		t.Errorf("DNS: %v", op.SyncDNSCalls)
	}
	if len(op.CleanupEndpointRouteCalls) != 1 || len(op.SetupEndpointRouteCalls) != 1 ||
		op.SetupEndpointRouteCalls[0].Endpoint != "198.51.100.2:51820" {
		t.Errorf("маршрут: снято %v, поставлено %v", op.CleanupEndpointRouteCalls, op.SetupEndpointRouteCalls)
	}
}

func readConf(t *testing.T) string {
	t.Helper()
	b, err := os.ReadFile(tunnel.NewNames("awg10").ConfPath)
	if err != nil && !os.IsNotExist(err) {
		t.Fatal(err)
	}
	return string(b)
}

func TestUpdate_Kernel_NoLink_ReachesKernel(t *testing.T) {
	for _, st := range []tunnel.State{tunnel.StateRunning, tunnel.StateStarting, tunnel.StateBroken} {
		t.Run(st.String(), func(t *testing.T) {
			s, op, _ := kernelUpdateRig(t, st)
			old, upd := kernelEdit()
			if err := s.Update(context.Background(), old, upd); err != nil {
				t.Fatal(err)
			}
			wantApplied(t, op)
			if upd.ResolvedEndpointIP != "198.51.100.2" {
				t.Errorf("адрес сервера в запись не отдан: %q", upd.ResolvedEndpointIP)
			}
		})
	}
}

// waitCtx сообщает, что правка встала в ожидание per-tunnel замка.
type waitCtx struct {
	context.Context
	once    sync.Once
	waiting chan struct{}
}

func (c *waitCtx) Done() <-chan struct{} {
	c.once.Do(func() { close(c.waiting) })
	return c.Context.Done()
}

// updateDuring правит туннель, пока замок держит чужое действие, по завершении
// которого состояние становится after.
func updateDuring(t *testing.T, before, after tunnel.State) *confAtApply {
	t.Helper()
	s, op, box := kernelUpdateRig(t, before)
	orch := orchestrator.New(nil, nil, nil, nil, nil, nil)
	s.SetOrchestrator(orch)
	old, upd := kernelEdit()
	ctx := &waitCtx{Context: context.Background(), waiting: make(chan struct{})}
	done := make(chan error, 1)
	if err := orch.WithTunnelLock(context.Background(), "awg10", "start", func() error {
		go func() { done <- s.Update(ctx, old, upd) }()
		select {
		case <-ctx.waiting:
		case err := <-done:
			done <- err
			t.Error("правка прошла мимо замка")
		}
		// Идущий запуск применяет .conf сам: подменять файл под ним нельзя.
		if got := readConf(t); got != "" {
			t.Errorf(".conf переписан под чужим действием: %q", got)
		}
		box.set(after)
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(readConf(t), "new-key") {
		t.Error(".conf прежний")
	}
	return op
}

func TestUpdate_Kernel_DuringStart_AppliedAfter(t *testing.T) {
	wantApplied(t, updateDuring(t, tunnel.StateNotCreated, tunnel.StateRunning))
}

func TestUpdate_Kernel_DuringStop_InterfaceUntouched(t *testing.T) {
	op := updateDuring(t, tunnel.StateRunning, tunnel.StateDisabled)
	if len(op.applied)+len(op.SetMTUCalls)+len(op.SyncDNSCalls)+len(op.SetupEndpointRouteCalls)+len(op.CleanupEndpointRouteCalls) != 0 {
		t.Fatalf("команды остановленному: %+v", op.MockOperator)
	}
}

// Туннель приостановлен вместе с WAN (link down → Starting): маршрут поставить
// не через что, но правка — не отказ. У запущенного отказ остаётся отказом.
func TestUpdate_Kernel_RouteRefused(t *testing.T) {
	for st, refused := range map[tunnel.State]bool{tunnel.StateStarting: false, tunnel.StateRunning: true} {
		t.Run(st.String(), func(t *testing.T) {
			s, op, _ := kernelUpdateRig(t, st)
			op.setupRouteError = errStub("no route")
			old, upd := kernelEdit()
			if err := s.Update(context.Background(), old, upd); (err != nil) != refused {
				t.Fatalf("Update: %v", err)
			}
			wantApplied(t, op)
		})
	}
}

// Правка отвергнута — запись останется прежней, и .conf обязан с ней сойтись:
// Reconcile применяет файл как есть.
func TestUpdate_Kernel_Refused_ConfRestored(t *testing.T) {
	s, op, _ := kernelUpdateRig(t, tunnel.StateStarting)
	op.applyConfigError = errStub("setconf")
	old, upd := kernelEdit()
	if err := s.Update(context.Background(), old, upd); err == nil {
		t.Fatal("ожидался отказ")
	}
	if got := readConf(t); !strings.Contains(got, "old-key") || strings.Contains(got, "new-key") {
		t.Fatalf(".conf: %q", got)
	}
}
