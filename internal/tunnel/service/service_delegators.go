package service

import (
	"context"
	"fmt"

	"github.com/hoaxisr/awg-manager/internal/orchestrator"
)

// Start delegates to orchestrator.
func (s *ServiceImpl) Start(ctx context.Context, tunnelID string) error {
	if s.orch == nil {
		return fmt.Errorf("orchestrator not initialized")
	}
	err := s.orch.HandleEvent(ctx, orchestrator.Event{
		Type: orchestrator.EventStart, Tunnel: tunnelID,
	})
	s.invalidateState(tunnelID)
	return err
}

// Stop delegates to orchestrator.
func (s *ServiceImpl) Stop(ctx context.Context, tunnelID string) error {
	if s.orch == nil {
		return fmt.Errorf("orchestrator not initialized")
	}
	err := s.orch.HandleEvent(ctx, orchestrator.Event{
		Type: orchestrator.EventStop, Tunnel: tunnelID,
	})
	s.invalidateState(tunnelID)
	return err
}

// Restart delegates to orchestrator.
func (s *ServiceImpl) Restart(ctx context.Context, tunnelID string) error {
	if s.orch == nil {
		return fmt.Errorf("orchestrator not initialized")
	}
	err := s.orch.HandleEvent(ctx, orchestrator.Event{
		Type: orchestrator.EventRestart, Tunnel: tunnelID,
	})
	s.invalidateState(tunnelID)
	return err
}

// Delete delegates to orchestrator. Refuses with ErrTunnelReferenced while
// an AWG outbound (15-awg.json) is bound to the tunnel interface.
func (s *ServiceImpl) Delete(ctx context.Context, tunnelID string) error {
	if err := s.checkBoundOutbounds(tunnelID); err != nil {
		return err
	}
	if s.orch == nil {
		return fmt.Errorf("orchestrator not initialized")
	}
	err := s.orch.HandleEvent(ctx, orchestrator.Event{
		Type: orchestrator.EventDelete, Tunnel: tunnelID,
	})
	s.invalidateState(tunnelID)
	return err
}
