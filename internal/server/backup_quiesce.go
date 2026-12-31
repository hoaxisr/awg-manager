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
// keeps running so the HTTP handler can finish the restore response.
func (s *Server) QuiesceForBackup(parent context.Context) error {
	ctx, cancel := context.WithTimeout(parent, backupQuiesceTimeout)
	defer cancel()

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

	return nil
}

// ResumeAfterBackup brings child services back after a failed restore.
// A successful restore relies on daemon restart instead (ScheduleRestart).
// parent — контекст запроса: клиент мог уже уйти, а поднимать надо всё равно.
func (s *Server) ResumeAfterBackup(parent context.Context) {
	ctx, cancel := context.WithTimeout(context.WithoutCancel(parent), backupQuiesceTimeout)
	defer cancel()

	if s.orch != nil {
		s.orch.LoadState(ctx)
		_ = s.orch.HandleEvent(ctx, orchestrator.Event{Type: orchestrator.EventReconnect})
	}
}
