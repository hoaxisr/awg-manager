package orchestrator

import (
	"context"
	"errors"
	"fmt"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel/wan"
)

// forgetRecorder — исполнитель клиентских маршрутов: пишет, что звали.
type forgetRecorder struct {
	name  string
	calls *[]string
}

func (r forgetRecorder) rec(what string) error {
	*r.calls = append(*r.calls, r.name+":"+what)
	return nil
}
func (r forgetRecorder) OnTunnelStop(context.Context, string) error   { return nil }
func (r forgetRecorder) OnTunnelDelete(context.Context, string) error { return nil }
func (r forgetRecorder) ForgetTunnel(_ context.Context, id string) error {
	return r.rec("forget " + id)
}

type clientForget struct{ forgetRecorder }

func (r clientForget) OnTunnelStart(context.Context, string, string) error { return nil }

// F609: правила туннеля уходят из хранилищ только после успешного удаления.
// Отказ удаления (список интерфейсов не прочитан) оставляет их целыми.
func TestExecuteDeleteKernel_ForgetsRoutesOnlyAfterSuccess(t *testing.T) {
	store := lifecycleStore(t, &storage.AWGTunnel{ID: "awg10", Name: "g"})
	op := &fakeKernelOp{deleteErr: errors.New("read OpkgTun record: rci down")}
	var calls []string
	o := &Orchestrator{state: newState(), store: store, kernelOp: op, wanModel: wan.NewModel(),
		clientRoute: clientForget{forgetRecorder{"client", &calls}},
	}

	if err := o.executeOne(context.Background(), Action{Type: ActionDeleteKernel, Tunnel: "awg10"}); err == nil {
		t.Fatal("отказ Delete обязан вернуться")
	}
	if len(calls) != 0 {
		t.Fatalf("после отказа удаления: %v, правила забывать нельзя", calls)
	}

	calls = nil
	op.deleteErr = nil
	if err := o.executeOne(context.Background(), Action{Type: ActionDeleteKernel, Tunnel: "awg10"}); err != nil {
		t.Fatal(err)
	}
	if got := fmt.Sprint(calls); got != "[client:forget awg10]" {
		t.Fatalf("после удаления: %s", got)
	}
	if store.Exists("awg10") {
		t.Fatal("запись жива после успешного Delete")
	}
}
