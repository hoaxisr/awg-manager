package server

import (
	"context"
	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/maintenance"
	"testing"
	"time"
)

func TestRestartWaitsForActivation(t *testing.T) {
	maintenance.Configure(t.TempDir())
	defer func() { maintenance.Default = nil }()
	s := &Server{appLog: logging.NewScopedLogger(nil, logging.GroupServer, logging.SubHTTP)}
	executed := make(chan bool, 2)
	s.restartExec = func(string, []string, []string) error { executed <- true; return nil }
	net, leave, _ := maintenance.Default.Begin(context.Background(), true)
	local, end, _ := maintenance.Default.Begin(context.Background(), true)
	if e := maintenance.Commit(local); e != nil {
		t.Fatal(e)
	}
	s.ScheduleRestart()
	s.ScheduleRestart()
	if net.Err() == nil || local.Err() != nil {
		t.Fatal("wrong cancellation")
	}
	leave()
	select {
	case <-executed:
		t.Fatal("exec during activation")
	case <-time.After(550 * time.Millisecond):
	}
	end()
	select {
	case <-executed:
	case <-time.After(15 * time.Second):
		t.Fatal("exec blocked")
	}
	s.exitMu.Lock()
	s.exitMu.Unlock()
}
