package server

import (
	"context"
	"fmt"
	"time"

	"github.com/hoaxisr/awg-manager/internal/orchestrator"
)

const backupQuiesceTimeout = 2 * time.Minute

// QuiesceForBackup stops awg-manager child processes (sing-box,
// WG tunnels) without disabling them in config. The awg-manager daemon itself
// keeps running so the HTTP handler can finish the export/import response.
func (s *Server) QuiesceForBackup(parent context.Context) error {
	ctx, cancel := context.WithTimeout(parent, backupQuiesceTimeout)
	defer cancel()
	pausedUplink := false
	completed := false
	if s.uplinkHandler != nil && s.uplinkHandler.Controller != nil {
		if err := s.uplinkHandler.Controller.Pause(ctx); err != nil {
			return err
		}
		pausedUplink = true
	}
	defer func() {
		if pausedUplink && !completed {
			s.uplinkHandler.Controller.Resume()
		}
	}()

	if s.pingCheckService != nil {
		s.pingCheckService.StopMonitoringAll()
	}

	if s.singboxOp != nil {
		if err := s.singboxOp.QuiesceStop(ctx); err != nil {
			return fmt.Errorf("sing-box: %w", err)
		}
	}

	if s.ndmsSaveCoord != nil {
		if err := s.ndmsSaveCoord.Flush(ctx); err != nil {
			s.appLog.Warn("backup-quiesce", "", "ndms flush: "+err.Error())
		}
	}

	if s.orch != nil {
		s.orch.LoadState(ctx)
		if err := s.orch.HandleEvent(ctx, orchestrator.Event{Type: orchestrator.EventQuiesce}); err != nil {
			return fmt.Errorf("tunnels: %w", err)
		}
	}

	completed = true
	return nil
}

// ResumeAfterBackup brings child services back after a successful export quiesce.
// Restore path relies on daemon restart instead (ScheduleRestart).
func (s *Server) ResumeAfterBackup(parent context.Context) {
	if s.uplinkHandler != nil && s.uplinkHandler.Controller != nil {
		s.uplinkHandler.Controller.BeginBackupResume()
	}
	defer func() {
		if s.uplinkHandler != nil && s.uplinkHandler.Controller != nil {
			s.uplinkHandler.Controller.Resume()
		}
	}()
	ctx, cancel := context.WithTimeout(parent, backupQuiesceTimeout)
	defer cancel()

	if s.orch != nil {
		s.orch.LoadState(ctx)
		_ = s.orch.HandleEvent(ctx, orchestrator.Event{Type: orchestrator.EventReconnect})
	}
}
