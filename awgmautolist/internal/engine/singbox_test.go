package engine

import (
	"bytes"
	"context"
	"errors"
	"log"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/awgmautolist/internal/awgm"
)

func shortSingboxMonitor(t *testing.T) {
	t.Helper()
	old := singboxMonitorInterval
	singboxMonitorInterval = 5 * time.Millisecond
	t.Cleanup(func() { singboxMonitorInterval = old })
}

func TestSingboxPauseAndResumeLifecycle(t *testing.T) {
	shortSingboxMonitor(t)
	sb := &fakeSingbox{}
	h := newHarness(t, nil, sb)
	h.waitFor(func() bool { return sb.callCount() > 0 && h.engine.Status().CapturePaused })
	status := h.engine.Status()
	if status.CaptureRunning || status.PauseReason != pauseReasonSingbox {
		t.Fatalf("status=%+v, want sing-box pause", status)
	}
	if got := h.captureStarts(); got != 0 {
		t.Fatalf("capture started %d times while sing-box was stopped", got)
	}
	for name, run := range map[string]func() error{
		"add":     func() error { return h.engine.Add(context.Background(), "id") },
		"remove":  func() error { return h.engine.Delete(context.Background(), "id") },
		"recheck": func() error { return h.engine.Recheck(context.Background(), "id") },
	} {
		if err := run(); !errors.Is(err, ErrSingboxUnavailable) {
			t.Fatalf("%s error=%v, want %v", name, err, ErrSingboxUnavailable)
		}
	}

	ready := awgm.SingboxStatus{Installed: true, Running: true}
	sb.set(ready)
	h.waitFor(func() bool { return !h.engine.Status().CapturePaused && h.engine.Status().CaptureRunning })
	sb.set(awgm.SingboxStatus{Installed: true})
	h.waitFor(func() bool { return h.engine.Status().CapturePaused })
	sb.set(ready)
	h.waitFor(func() bool { return !h.engine.Status().CapturePaused && h.engine.Status().CaptureRunning })
	h.waitFor(func() bool { return h.captureStarts() == 2 })
	if got := h.captureStarts(); got != 2 {
		t.Fatalf("capture starts=%d, want initial resume and restart resume", got)
	}
}

func TestSingboxPauseSurvivesWANMonitorDisable(t *testing.T) {
	shortSingboxMonitor(t)
	sb := &fakeSingbox{status: awgm.SingboxStatus{Installed: true, Running: true}}
	h := wanSeriesHarness(t, nil, sb)
	h.probes.setWAN("error")
	h.waitFor(func() bool { return h.engine.Status().PauseReason == pauseReasonWAN })
	sb.set(awgm.SingboxStatus{Installed: true})
	h.waitFor(func() bool { return h.engine.Status().PauseReason == pauseReasonSingbox })
	h.probes.setWAN("reachable")
	if _, err := h.engine.PatchConfig([]byte(`{"wanMonitorEnabled":false}`)); err != nil {
		t.Fatal(err)
	}
	if status := h.engine.Status(); !status.CapturePaused || status.PauseReason != pauseReasonSingbox {
		t.Fatalf("WAN disable cleared sing-box pause: %+v", status)
	}
	sb.set(awgm.SingboxStatus{Installed: true, Running: true})
	h.waitFor(func() bool { return !h.engine.Status().CapturePaused && h.engine.Status().CaptureRunning })
}

type lockedLogBuffer struct {
	mu sync.Mutex
	b  bytes.Buffer
}

func (b *lockedLogBuffer) Write(p []byte) (int, error) {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.b.Write(p)
}

func (b *lockedLogBuffer) String() string {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.b.String()
}

func TestSingboxMonitorLogsOnlyStateChanges(t *testing.T) {
	h := newHarness(t, nil)
	out := &lockedLogBuffer{}
	h.engine.deps.Logger = log.New(out, "", 0)
	sb := &fakeSingbox{status: awgm.SingboxStatus{Installed: true}}
	h.engine.deps.Singbox = sb
	for i := 0; i < 4; i++ {
		h.engine.checkSingbox(context.Background())
	}
	if got := strings.Count(out.String(), "WARN SINGBOX not running"); got != 1 {
		t.Fatalf("WARN count=%d, logs=%q", got, out.String())
	}
	sb.set(awgm.SingboxStatus{Installed: true, Running: true})
	h.engine.checkSingbox(context.Background())
	h.engine.checkSingbox(context.Background())
	if got := strings.Count(out.String(), "INFO SINGBOX running"); got != 1 {
		t.Fatalf("INFO count=%d, logs=%q", got, out.String())
	}
}
