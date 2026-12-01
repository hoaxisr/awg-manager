package singbox

import (
	"context"
	"errors"
	"testing"
)

// blockedOperator — оператор с «долгоживущим» бинарём под блокировкой AWGM Route.
func blockedOperator(t *testing.T) *Operator {
	t.Helper()
	op := newTestOperator(t, nil)
	sleepingBinary(t, op)
	if err := op.SetStoppedByEngine(true); err != nil {
		t.Fatal(err)
	}
	return op
}

func TestOperator_Control_RefusesWhileStoppedByEngine(t *testing.T) {
	for _, action := range []string{"start", "restart"} {
		t.Run(action, func(t *testing.T) {
			op := blockedOperator(t)
			op.manuallyStopped.Store(true)
			if err := op.Control(context.Background(), action); !errors.Is(err, ErrStoppedByEngine) {
				t.Fatalf("err = %v, want ErrStoppedByEngine", err)
			}
			if running, _ := op.IsRunning(); running {
				t.Fatal("процесс запущен")
			}
			if !op.IsStoppedByEngine() || !op.IsManuallyStopped() {
				t.Fatalf("отказ изменил флаги: byEngine=%v manual=%v", op.IsStoppedByEngine(), op.IsManuallyStopped())
			}
		})
	}
}

// Установка, обновление и прочие внутренние пути идут через start* напрямую.
func TestOperator_SpawnPoints_NoProcessWhileStoppedByEngine(t *testing.T) {
	op := blockedOperator(t)
	if spawned, err := op.startAndWait(context.Background()); spawned || err != nil {
		t.Fatalf("startAndWait = %v, %v", spawned, err)
	}
	if spawned, err := op.startSpawned(); spawned || err != nil {
		t.Fatalf("startSpawned = %v, %v", spawned, err)
	}
	if running, _ := op.IsRunning(); running {
		t.Fatal("процесс запущен")
	}
}

func TestOperator_Control_Start_ResumesParkedProxies(t *testing.T) {
	op := newTestOperator(t, nil)
	sleepingBinary(t, op)
	op.SetProxiesParked(true)
	if err := op.Control(context.Background(), "start"); err != nil {
		t.Fatalf("Control(start): %v", err)
	}
	if op.AreProxiesParked() {
		t.Fatal("ProxyN остались припаркованы после запуска")
	}
}
