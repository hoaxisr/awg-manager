package main

import (
	"context"
	"encoding/json"
	"os"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	ndmscommand "github.com/hoaxisr/awg-manager/internal/ndms/command"
)

// Сохранение на остановке — на обоих путях: shutdown-хуки исполняются только
// перед syscall.Exec, SIGTERM выходит через onExit. Регистрация onExit — до
// shutdownCancel (исполнение после него, LIFO).
// Мутация: убрать deferOnExit(a.flushSaveOnShutdown) → красный.
func TestWiring_FlushOnBothShutdownPaths(t *testing.T) {
	src, err := os.ReadFile("wiring_server.go")
	if err != nil {
		t.Fatalf("чтение проводки: %v", err)
	}
	body := string(src)
	flush := strings.Index(body, "a.deferOnExit(a.flushSaveOnShutdown)")
	cancel := strings.Index(body, "a.deferOnExit(a.shutdownCancel)")
	if flush < 0 || cancel < 0 || flush > cancel {
		t.Fatalf("сохранение на SIGTERM не зарегистрировано до shutdownCancel: flush=%d cancel=%d", flush, cancel)
	}
	if !strings.Contains(body, "a.srv.AddShutdownHook(a.flushSaveOnShutdown)") {
		t.Fatal("нет сохранения перед самоперезапуском")
	}
}

type countingPoster struct{ calls atomic.Int32 }

func (p *countingPoster) Post(context.Context, any) (json.RawMessage, error) {
	p.calls.Add(1)
	return json.RawMessage(`{}`), nil
}

type nopPublisher struct{}

func (nopPublisher) Publish(string, any) {}

// F982: остановка без несохранённых правок не пишет флеш роутера.
// Мутация: FlushPending → Flush в flushSaveOnShutdown → красный.
func TestFlushSaveOnShutdown_SkipsWhenNothingPending(t *testing.T) {
	poster := &countingPoster{}
	a := &app{ndmsSaveCoord: ndmscommand.NewSaveCoordinator(poster, nopPublisher{}, time.Second, time.Second, 0, nil)}
	a.flushSaveOnShutdown()
	if got := poster.calls.Load(); got != 0 {
		t.Fatalf("save POSTs on idle shutdown: want 0, got %d", got)
	}
}
