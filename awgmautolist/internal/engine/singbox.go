package engine

import (
	"context"
	"time"
)

const (
	pauseReasonWAN     = "wan"
	pauseReasonSingbox = "sing-box"
)

var singboxMonitorInterval = 5 * time.Second

func (e *Engine) singboxUnavailable() error {
	e.mu.Lock()
	defer e.mu.Unlock()
	if e.singboxPaused {
		return ErrSingboxUnavailable
	}
	return nil
}

func (e *Engine) superviseSingbox(ctx context.Context) {
	defer e.monitor.Done()
	ticker := time.NewTicker(singboxMonitorInterval)
	defer ticker.Stop()
	for {
		e.checkSingbox(ctx)
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
		}
	}
}

func (e *Engine) checkSingbox(ctx context.Context) {
	status, err := e.deps.Singbox.SingboxStatus(ctx)
	if ctx.Err() != nil {
		return
	}
	detail := ""
	switch {
	case err != nil:
		detail = "status unavailable: " + err.Error()
	case !status.Installed:
		detail = "not installed"
	case !status.Running:
		detail = "not running"
	}

	e.commitMu.Lock()
	e.mu.Lock()
	if !e.running {
		e.mu.Unlock()
		e.commitMu.Unlock()
		return
	}
	changed := e.singboxDetail != detail
	wasPaused := e.singboxPaused
	e.singboxPaused = detail != ""
	e.singboxDetail = detail
	var action captureAction
	if e.singboxPaused {
		action = e.pauseCaptureLocked(pauseReasonSingbox)
	} else if wasPaused {
		action = e.resumeCaptureLocked("sing-box running")
	}
	e.mu.Unlock()
	e.commitMu.Unlock()

	if changed {
		if detail != "" {
			e.warnf("SINGBOX %s; autolist paused", detail)
		} else {
			e.logf("SINGBOX running; dependency pause cleared")
		}
	}
	if action.ref != nil {
		e.runCaptureAction(action)
	}
}
