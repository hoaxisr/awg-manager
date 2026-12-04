package warpscout

import (
	"context"
	"errors"
	"fmt"
	"slices"
	"strings"
	"time"
)

// protonSwapTries — сколько серверов перебирает одна замена автопилота.
var protonSwapTries = 3

// swapProton — замена сервера туннеля Proton: следующий из списка (страна —
// из фильтра профиля, быстрые по пингу и менее нагруженные выше) с проверкой
// трафика после каждой попытки.
func (s *Service) swapProton(ctx context.Context, p Profile, ref *TunnelRef, reason string, st *watcherState) {
	p.Name = s.liveProfileName(p.ID, p.Name)
	a := s.d.Store.Proton()
	if a == nil {
		return
	}
	s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
		ws.State, ws.Message = WatchSwapping, "смена сервера ProtonVPN: "+reason
	})
	s.logWarn("autopilot", p.Name, "Смена сервера ProtonVPN: "+reason)
	ev := SwapEvent{At: s.d.Now(), ProfileID: p.ID, ProfileName: p.Name, TargetMode: p.TargetMode,
		TargetID: p.TargetID, Reason: reason, OldEndpoint: ref.Endpoint}
	cands := protonCandidates(a.Servers, p.Filters, ref.Endpoint)
	if len(cands) == 0 {
		s.finishSwap(ctx, p, ev, st, errors.New("в списке ProtonVPN нет другого подходящего сервера"), nil, true, false)
		return
	}
	var lastErr error
	swapped := false
	for _, srv := range cands[:min(len(cands), protonSwapTries)] {
		ev.NewEndpoint, ev.Loc, ev.PingMs = srv.Endpoint, srv.Country, srv.PingMs
		if err := s.d.Tunnels.SwapEndpoint(ctx, p.TargetMode, p.TargetID, srv.Endpoint, SwapOptions{PeerPublicKey: srv.PublicKey}); err != nil {
			lastErr = fmt.Errorf("смена сервера %s: %w", srv.Name, err)
			continue
		}
		swapped = true
		tr, err := s.verifyProtonSwap(ctx, p)
		if ctx.Err() != nil {
			return
		}
		if err == nil {
			s.finishSwap(ctx, p, ev, st, nil, tr, false, true)
			return
		}
		lastErr = fmt.Errorf("%s: %w", srv.Name, err)
	}
	s.finishSwap(ctx, p, ev, st, lastErr, nil, false, swapped)
}

func protonCandidates(list []ProtonServer, f Filters, current string) []ProtonServer {
	out := []ProtonServer{}
	for _, srv := range list {
		if srv.Endpoint == current {
			continue
		}
		if len(f.AllowedCountries) > 0 && !slices.ContainsFunc(f.AllowedCountries, func(c string) bool { return strings.EqualFold(c, srv.Country) }) {
			continue
		}
		out = append(out, srv)
	}
	return out
}

// verifyProtonSwap — контрольный trace через туннель после смены сервера.
func (s *Service) verifyProtonSwap(ctx context.Context, p Profile) (*TraceResult, error) {
	wait := func(d time.Duration) bool {
		select {
		case <-ctx.Done():
			return false
		case <-time.After(d):
			return true
		}
	}
	if !wait(verifyAfterSwap) {
		return nil, ctx.Err()
	}
	cur, err := s.d.Tunnels.Get(ctx, p.TargetMode, p.TargetID)
	if err != nil {
		return nil, fmt.Errorf("после смены не удалось проверить туннель: %w", err)
	}
	if cur == nil || !cur.Running {
		return nil, errors.New("после смены туннель выключен или не найден")
	}
	tr, terr := s.d.Prober.Trace(ctx, cur.Iface)
	if terr != nil && verifyRetryDelay > 0 {
		// Первый пакет запускает рукопожатие: даём вторую попытку.
		if !wait(verifyRetryDelay) {
			return nil, ctx.Err()
		}
		tr, terr = s.d.Prober.Trace(ctx, cur.Iface)
	}
	if r, _ := evaluateFor(tr, terr, p.Filters, true); r != "" {
		return nil, errors.New("после смены: " + r)
	}
	return &tr, nil
}
