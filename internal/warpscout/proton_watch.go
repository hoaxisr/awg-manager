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

// protonRenewEvery — как часто сверять срок ключа, за которым не следит автопилот.
const protonRenewEvery = time.Hour

func (a *ProtonAccount) expired(now time.Time) bool {
	return a.Source == ProtonSourceFree && !a.CertExpires.IsZero() && !now.Before(a.CertExpires)
}

// setProtonResult запоминает исход продления: err показывает раздел ProtonVPN,
// tried — обстоятельства, при которых новая попытка ничего не даст.
func (s *Service) setProtonResult(tried string, err error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.protonTried, s.protonErr = tried, ""
	if err != nil {
		s.protonErr = err.Error()
	}
}

// protonRetry — обстоятельства сменились (вернулся интернет, туннель включили):
// продление можно пробовать снова.
func (s *Service) protonRetry() {
	s.mu.Lock()
	s.protonTried = ""
	s.mu.Unlock()
}

// protonMaintain продлевает сертификат и список серверов Free по срокам.
// После неудачи новая попытка — только когда что-то изменилось: маршрут,
// связь через туннель (tunnelOK), наступил следующий срок. Повторять то же
// самое каждой проверкой незачем.
func (s *Service) protonMaintain(ctx context.Context, ifname string, tunnelOK bool) {
	due := func() (*ProtonAccount, string) {
		a, now := s.d.Store.Proton(), s.d.Now()
		if a == nil || a.Source != ProtonSourceFree {
			return nil, ""
		}
		cert, servers := !now.Before(a.CertRefresh), now.Sub(a.ServersAt) >= protonServersTTL
		if !cert && !servers {
			return nil, ""
		}
		return a, fmt.Sprint(s.resolveScanIface(ctx, ifname), tunnelOK, cert, servers, a.expired(now))
	}
	a, why := due()
	if a == nil {
		return
	}
	s.mu.Lock()
	tried := s.protonTried == why
	s.mu.Unlock()
	if tried || !s.protonMu.TryLock() {
		return
	}
	defer s.protonMu.Unlock()
	if a, why = due(); a == nil {
		return
	}
	c, err := s.protonHTTP(ctx, ifname)
	if err == nil {
		_, err = s.protonRenew(ctx, c, a, false)
	}
	if ctx.Err() != nil {
		return
	}
	if err == nil {
		s.setProtonResult("", nil)
		return
	}
	s.setProtonResult(why, err)
	s.logWarn("proton", "ProtonVPN", "Продление ключа не удалось: "+err.Error())
}

// runProtonRenewal следит за сроком ключа без автопилота: иначе сертификат
// через неделю истекал бы, и туннель молча переставал работать.
func (s *Service) runProtonRenewal(ctx context.Context) {
	timer := time.NewTimer(watchStartDelay)
	defer timer.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-timer.C:
		}
		s.renewUnwatchedProton(ctx)
		timer.Reset(protonRenewEvery)
	}
}

func (s *Service) renewUnwatchedProton(ctx context.Context) {
	a := s.d.Store.Proton()
	if a == nil || a.Source != ProtonSourceFree || s.d.Now().Before(a.CertRefresh) {
		return
	}
	s.mu.Lock()
	watched := false
	for _, w := range s.watchers {
		watched = watched || w.p.Provider == ProviderProton
	}
	s.mu.Unlock()
	if watched {
		return // продлевает проверка автопилота
	}
	if _, up := s.d.WAN(ctx); !up {
		s.protonRetry()
		return
	}
	via := ""
	if list, err := s.d.Tunnels.List(ctx); err == nil {
		for _, t := range list {
			if t.IsProton {
				via = t.ViaIface
			}
		}
	}
	s.protonMaintain(ctx, via, true)
}

// swapProton — замена сервера туннеля Proton: следующий из списка (страна —
// из фильтра профиля, быстрые по пингу и менее нагруженные выше) с проверкой
// трафика после каждой попытки.
func (s *Service) swapProton(ctx context.Context, p Profile, ref *TunnelRef, reason string, st *watcherState) {
	p.Name = s.liveProfileName(p.ID, p.Name)
	a := s.d.Store.Proton()
	if a == nil {
		return
	}
	if a.expired(s.d.Now()) {
		// С истёкшим ключом не пустит ни один сервер.
		s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
			ws.State, ws.Message = WatchDegraded, "срок ключа ProtonVPN истёк — нажмите «Сменить ключ» в разделе ProtonVPN"
		})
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
		if _, err := s.protonSwitch(ctx, p.TargetMode, p.TargetID, srv.Endpoint); err != nil {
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
