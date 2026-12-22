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

// protonRenewEvery — как часто сверять срок ключа. Это предохранитель, а не
// повтор: причины приносят события (WAN, туннель-маршрут, освободившийся
// туннель), а срок без события видно только по часам. Сверка раз в час, а не
// один таймер до срока: он не пережил бы прыжок часов, пока NTP не выставил
// время. Та же неудача при тех же обстоятельствах сверкой не повторяется.
const protonRenewEvery = time.Hour

func (a *ProtonAccount) expired(now time.Time) bool {
	return a.Source == ProtonSourceFree && !a.CertExpires.IsZero() && !now.Before(a.CertExpires)
}

// setProtonResult запоминает исход продления: err показывает раздел ProtonVPN,
// tried — обстоятельства, при которых новая попытка ничего не даст, iface —
// маршрут этой попытки.
func (s *Service) setProtonResult(tried, iface string, err error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.protonTried, s.protonIface, s.protonErr = tried, iface, ""
	s.protonNoAuto = false
	if err != nil {
		s.protonErr = err.Error()
	}
}

// protonStopAuto — новый ключ сам не зарегистрировался: дальше только по
// кнопке. Отметка переживает перезапуск, а в памяти держится и тогда, когда
// хранилище не пишется.
func (s *Service) protonStopAuto(err error) {
	msg := "ключ больше не действует, а новый зарегистрировать не удалось: " + err.Error() + " — нажмите «Сменить ключ»"
	s.logWarn("proton", "ProtonVPN", msg)
	s.mu.Lock()
	s.protonNoAuto, s.protonErr = true, msg
	s.mu.Unlock()
	a := s.d.Store.Proton()
	if a == nil {
		return
	}
	a.NeedKey = msg
	if serr := s.d.Store.SetProton(a); serr != nil {
		s.logWarn("proton", "ProtonVPN", "Состояние ключа не сохранено: "+serr.Error())
	}
}

// protonRetry — обстоятельства сменились (вернулся интернет, туннель включили):
// продление можно пробовать снова.
func (s *Service) protonRetry() {
	s.mu.Lock()
	s.protonTried = ""
	s.mu.Unlock()
}

// wakeProton будит runProtonRenewal, не дожидаясь сверки.
func (s *Service) wakeProton() {
	select {
	case s.protonWake <- struct{}{}:
	default:
	}
}

// ProtonWANChanged — переход WAN: неудачное продление пробуется снова. Не блокирует.
func (s *Service) ProtonWANChanged() {
	s.protonRetry()
	s.wakeProton()
}

// ProtonRouteUp — поднялся интерфейс: если неудачное продление шло через него
// (туннель WARP), оно пробуется снова. Имя спрашивается, только когда есть что
// повторять.
func (s *Service) ProtonRouteUp(name func() string) {
	s.mu.Lock()
	iface := s.protonIface
	failed := s.protonErr != "" && iface != ""
	s.mu.Unlock()
	if failed && name() == iface {
		s.protonRetry()
		s.wakeProton()
	}
}

// ProtonTunnelFreed — освободился туннель, которому кому-то пришлось отказать:
// незаконченный перевод на новый ключ продолжается. Не блокирует.
func (s *Service) ProtonTunnelFreed() {
	if s.protonMovePending() {
		s.wakeProton()
	}
}

// protonMaintain продлевает сертификат и список серверов Free по срокам.
// После неудачи новая попытка — только когда что-то изменилось: маршрут,
// интернет, туннель-маршрут, наступил следующий срок. Повторять то же самое
// каждой проверкой незачем. Качество связи через сам туннель причиной не
// считается: оно мигает, а на API Proton не влияет.
func (s *Service) protonMaintain(ifname string) {
	ctx := s.rootCtx // не ctx сторожа: правка профиля не оборвёт регистрацию
	iface := s.resolveScanIface(ctx, ifname)
	due := func() (*ProtonAccount, string) {
		a, now := s.d.Store.Proton(), s.d.Now()
		if a == nil || a.Source != ProtonSourceFree || a.NeedKey != "" {
			return nil, ""
		}
		cert, servers := !now.Before(a.CertRefresh), now.Sub(a.ServersAt) >= protonServersTTL
		if !cert && !servers {
			return nil, ""
		}
		return a, fmt.Sprint(iface, cert, servers, a.expired(now))
	}
	a, why := due()
	if a == nil {
		return
	}
	s.mu.Lock()
	skip := s.protonTried == why || s.protonNoAuto
	s.mu.Unlock()
	if skip || !s.protonMu.TryLock() {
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
	var me *protonMoveError
	if errors.As(err, &me) {
		err = nil // запись новая; незаконченный перевод туннеля виден отдельно
	}
	s.mu.Lock()
	stopped := s.protonNoAuto
	s.mu.Unlock()
	if stopped {
		return // причина уже в записи
	}
	if err != nil {
		s.setProtonResult(why, iface, err)
		s.logWarn("proton", "ProtonVPN", "Продление ключа не удалось: "+err.Error())
		return
	}
	// Срок не прошёл и после продления — часы роутера ушли вперёд. Повтор дал
	// бы то же самое, поэтому причина запоминается и при удаче (см. State).
	if a, why = due(); a != nil && a.expired(s.d.Now()) {
		s.logWarn("proton", "ProtonVPN", protonClockHint)
	}
	s.setProtonResult(why, iface, nil)
}

const protonClockHint = "по часам роутера ключ истёк сразу после продления — проверьте время роутера"

// runProtonRenewal следит за сроком ключа и доводит перевод туннелей. Без
// него ключ продлевала бы только проверка автопилота: у остальных
// сертификат через неделю истекал бы, и туннель молча переставал работать.
func (s *Service) runProtonRenewal(ctx context.Context) {
	timer := time.NewTimer(watchStartDelay)
	defer timer.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-s.protonWake:
			// Интернет или туннель только поднялись — дать им заработать.
			timer.Reset(watchStartDelay)
			continue
		case <-timer.C:
		}
		s.protonTick(ctx)
		timer.Reset(protonRenewEvery)
	}
}

func (s *Service) protonTick(ctx context.Context) {
	s.protonFinishMove(ctx)
	a := s.d.Store.Proton()
	if a == nil || a.Source != ProtonSourceFree || s.d.Now().Before(a.CertRefresh) {
		return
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
	s.protonMaintain(via)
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
		var me *protonMoveError // сервер сменён, не записалась только учётная запись
		if _, err := s.protonSwitch(ctx, p.TargetMode, p.TargetID, srv.Endpoint); err != nil && !errors.As(err, &me) {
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
