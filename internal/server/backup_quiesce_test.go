package server

import (
	"context"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/wan"
)

type ctxProbe struct{ errs []error }

func (p *ctxProbe) GetState(ctx context.Context, _ string) tunnel.StateInfo {
	p.errs = append(p.errs, ctx.Err())
	return tunnel.StateInfo{}
}

// Клиент оборвал запрос восстановления: подъём всё равно идёт на живом контексте.
func TestResumeAfterBackupSurvivesCancelledParent(t *testing.T) {
	store := storage.NewAWGTunnelStoreWithLockDir(t.TempDir(), t.TempDir())
	if err := store.Create(&storage.AWGTunnel{ID: "awg10", Name: "a"}); err != nil {
		t.Fatal(err)
	}
	probe := &ctxProbe{}
	s := &Server{orch: orchestrator.New(store, nil, nil, probe, wan.NewModel(), nil)}
	parent, cancel := context.WithCancel(context.Background())
	cancel()

	s.ResumeAfterBackup(parent)

	if len(probe.errs) == 0 {
		t.Fatal("оркестратор не опрошен")
	}
	for _, err := range probe.errs {
		if err != nil {
			t.Fatalf("контекст подъёма отменён: %v", err)
		}
	}
}
