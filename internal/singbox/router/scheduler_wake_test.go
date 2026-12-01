package router

import (
	"context"
	"testing"
	"time"
)

// Запуск sing-box по кнопке не ждёт стартовой задержки планировщика.
func TestScheduler_WakeRunsDuringInitialDelay(t *testing.T) {
	s := NewScheduler(nil, nil)
	s.initialDelay = time.Hour
	s.nudgeWait = time.Millisecond
	ticked := make(chan struct{}, 1)
	s.tick = func(context.Context) {
		select {
		case ticked <- struct{}{}:
		default:
		}
	}
	s.Start()
	defer s.Stop()

	s.Nudge() // смена WAN на загрузке стартовую задержку не обходит
	select {
	case <-ticked:
		t.Fatal("Nudge обошёл стартовую задержку")
	case <-time.After(100 * time.Millisecond):
	}
	s.Wake()
	select {
	case <-ticked:
	case <-time.After(10 * time.Second):
		t.Fatal("Wake не запустил проход")
	}
}
