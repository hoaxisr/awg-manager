package tgwebproxy

import (
	"fmt"
	"os"
	"strconv"
	"syscall"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/testutil"
)

// holdListeners копирует дескрипторы слушателей, как это делает fork: копии
// живут, пока дочерний процесс не выполнит exec.
func holdListeners(t *testing.T) {
	t.Helper()
	entries, err := os.ReadDir("/proc/self/fd")
	if err != nil {
		t.Fatal(err)
	}
	held := 0
	for _, entry := range entries {
		fd, _ := strconv.Atoi(entry.Name())
		if v, err := syscall.GetsockoptInt(fd, syscall.SOL_SOCKET, syscall.SO_ACCEPTCONN); err != nil || v != 1 {
			continue
		}
		dup, err := syscall.Dup(fd)
		if err != nil {
			t.Fatal(err)
		}
		held++
		t.Cleanup(func() { _ = syscall.Close(dup) })
	}
	if held == 0 {
		t.Fatal("слушателей нет: проверять нечего")
	}
}

// Перезапуск при смене секрета совпал с запуском дочернего процесса — порты
// домена и его админки занимаются снова.
// Мутации: admin-слушатель через net.Listen; Listen без своего Close → красный.
func TestRotateSecret_DuringFork(t *testing.T) {
	svc, _ := newExternalPrimaryService(t)
	cfg := externalPrimaryConfig(t, true)
	serveExternal(t, cfg.Endpoints[0].ListenPort)
	if err := svc.UpdateConfig(cfg); err != nil {
		t.Fatalf("UpdateConfig: %v", err)
	}
	holdListeners(t)
	if err := svc.RotateSecret(); err != nil {
		t.Fatalf("RotateSecret: %v", err)
	}
	checkServedBy(t, "смена секрета", svc, "second.example.com", false)
}

// Мутации: Close вместо CloseListener у прямого и у внутреннего порта → красный.
func TestMtgEngine_RestartDuringFork(t *testing.T) {
	engine := NewMtgEngine()
	defer engine.Stop()
	if err := engine.Apply(Config{
		Enabled:    true,
		Scenario:   ScenarioDual,
		DirectPort: testutil.FreePort(t),
		Backend:    fmt.Sprintf("127.0.0.1:%d", testutil.FreePort(t)),
		Secret:     externalPrimarySecret,
		TlsDomain:  "example.com",
	}); err != nil {
		t.Fatal(err)
	}
	holdListeners(t)
	if err := engine.Restart(); err != nil {
		t.Fatalf("Restart: %v", err)
	}
}
