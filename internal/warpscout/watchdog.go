package warpscout

import (
	"context"
	"errors"
	"fmt"
	"net"
	"reflect"
	"slices"
	"strconv"
	"strings"
	"time"
)

// backoffSteps — растущие паузы после неудачной замены: скан не нашёл ни
// одного узла (глобальный шатдаун WARP у провайдера), подмена не удалась или
// контрольная проверка после неё не прошла. Роутер не должен сканировать и
// переписывать endpoint без остановки; счётчик сбрасывает успешная проверка.
var backoffSteps = []time.Duration{time.Minute, 2 * time.Minute, 5 * time.Minute, 15 * time.Minute}

// Тайминги сторожа (переменные — для тестов).
var (
	watchStartDelay  = 15 * time.Second
	colorecheckDelay = 3 * time.Second
	verifyAfterSwap  = 6 * time.Second
	verifyRetryDelay = 1500 * time.Millisecond
	swapScanDeadline = 120 * time.Second
	swapScanMaxHits  = 3
	// scanDeadline — дедлайн ручного скана, scanKillGrace — запас сверх
	// дедлайна, после которого зависший процесс сканера снимается.
	scanDeadline  = 180 * time.Second
	scanKillGrace = 15 * time.Second
)

// watcher — запущенный сторож и профиль, с которым он запущен.
type watcher struct {
	cancel context.CancelFunc
	p      Profile
}

func (s *Service) reconcileWatchers(cfg Config) {
	now := s.d.Now()
	active := map[string]bool{}
	for _, p := range cfg.Profiles {
		if p.Enabled && (cfg.ProfileMode != ProfileModeSingle || p.ID == cfg.ActiveProfileID) {
			active[p.ID] = true
		}
	}
	s.mu.Lock()
	for _, p := range cfg.Profiles {
		w, running := s.watchers[p.ID]
		if running && active[p.ID] && reflect.DeepEqual(w.p, p) {
			// Профиль не менялся — сторож остаётся со своим cooldown и backoff.
			continue
		}
		if running {
			w.cancel()
			delete(s.watchers, p.ID)
		}
		if !active[p.ID] {
			continue
		}
		ctx, cancel := context.WithCancel(s.rootCtx)
		s.watchers[p.ID] = &watcher{cancel: cancel, p: p}
		if _, ok := s.watch[p.ID]; !ok {
			s.watch[p.ID] = &WatchStatus{ProfileID: p.ID, State: WatchIdle}
		}
		ps, ok := s.stats[p.ID]
		if !ok {
			ps = &ProfileStats{ProfileID: p.ID, StartedAt: now}
			s.stats[p.ID] = ps
		} else if ps.StartedAt.IsZero() {
			ps.StartedAt = now
		}
		s.wg.Add(1)
		go func(p Profile) {
			defer s.wg.Done()
			s.runWatcher(ctx, p)
		}(p)
	}
	for id, ws := range s.watch {
		if !active[id] {
			ws.State = WatchIdle
			ws.Message = ""
			ws.Fails = 0
		}
	}
	// Статусы и статистику удалённых профилей не держим.
	known := map[string]bool{}
	for _, p := range cfg.Profiles {
		known[p.ID] = true
	}
	removedStats := false
	for id, w := range s.watchers {
		if !known[id] {
			w.cancel()
			delete(s.watchers, id)
		}
	}
	for id := range s.watch {
		if !known[id] {
			delete(s.watch, id)
		}
	}
	for id := range s.stats {
		if !known[id] {
			delete(s.stats, id)
			removedStats = true
		}
	}
	s.mu.Unlock()
	if removedStats {
		s.flushStats()
	}
}

// watcherState — локальное состояние цикла одного профиля.
type watcherState struct {
	fails     int
	nextSwap  time.Time
	backoffIx int
}

func (s *Service) runWatcher(ctx context.Context, p Profile) {
	s.logInfo("autopilot", p.Name, fmt.Sprintf("Автопилот запущен: %s %s, проверка каждые %d с", p.TargetMode, p.TargetID, p.CheckIntervalSec))
	st := &watcherState{}
	timer := time.NewTimer(watchStartDelay)
	defer timer.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-timer.C:
		}
		s.checkOnce(ctx, p, st)
		timer.Reset(time.Duration(p.CheckIntervalSec) * time.Second)
	}
}

// setWatch и record* сверяют ctx под s.mu: reconcileWatchers отменяет сторожа
// под тем же замком, поэтому отменённый сторож уже не воскресит состояние
// удалённого профиля.
func (s *Service) setWatch(ctx context.Context, id string, mut func(ws *WatchStatus)) WatchStatus {
	s.mu.Lock()
	if ctx.Err() != nil {
		s.mu.Unlock()
		return WatchStatus{}
	}
	ws, ok := s.watch[id]
	if !ok {
		ws = &WatchStatus{ProfileID: id}
		s.watch[id] = ws
	}
	prevState := ws.State
	mut(ws)
	out := *ws
	stateChanged := prevState != ws.State
	s.mu.Unlock()
	s.publish(TopicWatchdog, out)
	if stateChanged && s.d.OnWatchChanged != nil {
		s.d.OnWatchChanged()
	}
	return out
}

func (s *Service) recordCheckSample(ctx context.Context, id string, now time.Time, ep string, tr *TraceResult, ok bool, reason string) {
	s.mu.Lock()
	if ctx.Err() != nil {
		s.mu.Unlock()
		return
	}
	ps, exists := s.stats[id]
	if !exists {
		ps = &ProfileStats{ProfileID: id, StartedAt: now}
		s.stats[id] = ps
	}
	if ps.StartedAt.IsZero() {
		ps.StartedAt = now
	}
	if ep != "" && ps.CurrentEndpoint != ep {
		ps.CurrentEndpoint = ep
		ps.EndpointSince = now
	} else if ep != "" && ps.EndpointSince.IsZero() {
		ps.EndpointSince = now
	}
	ps.ChecksTotal++
	sample := CheckSample{At: now, OK: ok}
	if !ok && reason != "" {
		sample.Reason = reason
	}
	if tr != nil {
		sample.LatencyMs = tr.LatencyMs
		sample.Colo = tr.Colo
		sample.Loc = tr.Loc
	}
	if ok {
		ps.ChecksOK++
		if tr != nil && tr.LatencyMs > 0 {
			ps.LatencySumMs += int64(tr.LatencyMs)
			ps.LatencyCount++
			if ps.MinLatencyMs == 0 || tr.LatencyMs < ps.MinLatencyMs {
				ps.MinLatencyMs = tr.LatencyMs
			}
			if tr.LatencyMs > ps.MaxLatencyMs {
				ps.MaxLatencyMs = tr.LatencyMs
			}
			ps.AvgLatencyMs = int((ps.LatencySumMs + ps.LatencyCount/2) / ps.LatencyCount)
		}
		if tr != nil && tr.Colo != "" {
			if ps.Colos == nil {
				ps.Colos = map[string]int{}
			}
			ps.Colos[strings.ToUpper(tr.Colo)]++
		}
	} else {
		ps.ChecksFail++
	}
	ps.Samples = append(ps.Samples, sample)
	if len(ps.Samples) > maxCheckSamples {
		ps.Samples = ps.Samples[len(ps.Samples)-maxCheckSamples:]
	}
	// Счётчики проверок живут в памяти: на диск они уходят с подменой
	// endpoint и при остановке, а не по таймеру (износ флеша).
	s.statsDirty = true
	s.mu.Unlock()
}

func (s *Service) recordSwapResult(ctx context.Context, id string, now time.Time, ok bool, swapped bool, newEp string, tr *TraceResult) {
	s.mu.Lock()
	if ctx.Err() != nil {
		s.mu.Unlock()
		return
	}
	ps, exists := s.stats[id]
	if !exists {
		ps = &ProfileStats{ProfileID: id, StartedAt: now}
		s.stats[id] = ps
	}
	if ok {
		ps.SwapsOK++
	} else {
		ps.SwapsFail++
	}
	if swapped && newEp != "" {
		ps.CurrentEndpoint = newEp
		ps.EndpointSince = now
	}
	if n := len(ps.Samples); n > 0 {
		ps.Samples[n-1].Swapped = true
	} else {
		sm := CheckSample{At: now, OK: ok, Swapped: true}
		if tr != nil {
			sm.LatencyMs, sm.Colo, sm.Loc = tr.LatencyMs, tr.Colo, tr.Loc
		}
		ps.Samples = append(ps.Samples, sm)
	}
	s.statsDirty = true
	s.mu.Unlock()
	if swapped {
		s.flushStats()
	}
}

func evaluate(tr TraceResult, err error, f Filters) (reason string, coloBad bool) {
	return evaluateFor(tr, err, f, VerifyModeWarp)
}

func evaluateFor(tr TraceResult, err error, f Filters, verifyMode string) (reason string, coloBad bool) {
	if err != nil {
		return "нет связи через туннель: " + err.Error(), false
	}
	if verifyMode == VerifyModeProton {
		if strings.TrimSpace(tr.IP) == "" {
			return "выход через ProtonVPN не подтверждён", false
		}
	} else {
		for _, c := range f.ExcludeColos {
			if strings.EqualFold(c, tr.Colo) {
				return "узел переехал в запрещённый колокейшн " + tr.Colo, true
			}
		}
		if tr.Warp != "" && tr.Warp != "on" && tr.Warp != "plus" {
			return "трафик идёт мимо WARP (warp=" + tr.Warp + ")", false
		}
	}
	if len(f.AllowedCountries) > 0 {
		ok := false
		for _, c := range f.AllowedCountries {
			if strings.EqualFold(c, tr.Loc) {
				ok = true
				break
			}
		}
		if !ok {
			return "страна выхода " + tr.Loc + " не из разрешённых", true
		}
	}
	if f.MaxRTTMs > 0 && tr.LatencyMs > f.MaxRTTMs {
		return fmt.Sprintf("задержка %d мс выше лимита %d мс", tr.LatencyMs, f.MaxRTTMs), false
	}
	return "", false
}

func (s *Service) resolveProtonProfileSource(p Profile) string {
	switch p.ProtonSource {
	case ProtonSourceCustom:
		return ProtonSourceCustom
	case ProtonSourceFree:
		return ProtonSourceFree
	}
	if rec, ok := s.d.Store.FindProtonTunnel(p.TargetMode, p.TargetID); ok && rec.Source == ProtonSourceCustom {
		return ProtonSourceCustom
	}
	return ProtonSourceFree
}

func (s *Service) checkProtonProfileReady(ctx context.Context, p Profile, now time.Time) bool {
	if s.resolveProtonProfileSource(p) == ProtonSourceCustom {
		if len(s.d.Store.ProtonCustomConfigs()) == 0 {
			s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
				ws.State, ws.Message, ws.LastCheck = WatchNoAccount, "добавьте личные конфиги ProtonVPN", now
			})
			return false
		}
		return true
	}
	if s.d.Store.ProtonAccount() == nil {
		s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
			ws.State, ws.Message, ws.LastCheck = WatchNoAccount, "подключите учётную запись ProtonVPN", now
		})
		return false
	}
	return true
}

func (s *Service) checkOnce(ctx context.Context, p Profile, st *watcherState) {
	now := s.d.Now()
	isProton := p.Provider == ProviderProton
	verifyMode := VerifyModeWarp
	if isProton {
		verifyMode = VerifyModeProton
		if !s.checkProtonProfileReady(ctx, p, now) {
			return
		}
	} else if s.d.Store.Account() == nil && s.d.Store.ProtonAccount() == nil && len(s.d.Store.ProtonCustomConfigs()) == 0 {
		s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
			ws.State, ws.Message, ws.LastCheck = WatchNoAccount, "зарегистрируйте учётную запись WARP", now
		})
		return
	}
	if _, up := s.d.WAN(ctx); !up {
		// Упал провайдер — менять узел бессмысленно.
		st.fails = 0
		s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
			ws.State, ws.Message, ws.LastCheck, ws.Fails = WatchWANDown, "нет подключения к провайдеру", now, 0
		})
		return
	}
	ref, err := s.d.Tunnels.Get(ctx, p.TargetMode, p.TargetID)
	if err != nil || ref == nil {
		s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
			ws.State, ws.LastCheck = WatchTargetMissing, now
			ws.Message = "туннель не найден"
			if err != nil {
				ws.Message += ": " + err.Error()
			}
		})
		return
	}
	if !isProton && p.Provider == "" && ref.IsProton && !ref.IsWarp {
		isProton = true
		verifyMode = VerifyModeProton
		if !s.checkProtonProfileReady(ctx, p, now) {
			return
		}
	} else if !isProton && s.d.Store.Account() == nil {
		s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
			ws.State, ws.Message, ws.LastCheck = WatchNoAccount, "зарегистрируйте учётную запись WARP", now
		})
		return
	}
	if isProton {
		if err := checkProtonTarget(ref); err != nil {
			state := WatchNotProton
			if errors.Is(err, ErrProtected) {
				state = WatchProtected
			}
			s.setWatch(ctx, p.ID, func(ws *WatchStatus) { ws.State, ws.Message, ws.LastCheck = state, err.Error(), now })
			return
		}
	} else {
		if err := checkTarget(ref); err != nil {
			state := WatchNotWarp
			if errors.Is(err, ErrProtected) {
				state = WatchProtected
			}
			s.setWatch(ctx, p.ID, func(ws *WatchStatus) { ws.State, ws.Message, ws.LastCheck = state, err.Error(), now })
			return
		}
	}
	if !ref.Running {
		st.fails = 0
		s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
			ws.State, ws.Message, ws.LastCheck, ws.Fails, ws.Endpoint = WatchTargetStopped, "туннель выключен — автопилот ждёт", now, 0, ref.Endpoint
		})
		return
	}
	if ref.ViaIface != "" && !ref.ViaRunning {
		st.fails = 0
		msg := "внешний туннель выключен — автопилот ждёт"
		if ref.ViaLabel != "" {
			msg = fmt.Sprintf("внешний туннель «%s» выключен — автопилот ждёт", ref.ViaLabel)
		}
		s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
			ws.State, ws.Message, ws.LastCheck, ws.Fails, ws.Endpoint = WatchTargetStopped, msg, now, 0, ref.Endpoint
		})
		return
	}

	tr, terr := s.d.Prober.Trace(ctx, ref.Iface)
	reason, coloBad := evaluateFor(tr, terr, p.Filters, verifyMode)
	if reason != "" && coloBad {
		// Колокейшн/локация могли мигнуть на одном запросе — подтверждаем вторым.
		select {
		case <-ctx.Done():
			return
		case <-time.After(colorecheckDelay):
		}
		tr2, terr2 := s.d.Prober.Trace(ctx, ref.Iface)
		if r2, bad2 := evaluateFor(tr2, terr2, p.Filters, verifyMode); r2 == "" || !bad2 {
			reason, coloBad, tr, terr = r2, false, tr2, terr2
		}
	}
	var trp *TraceResult
	if terr == nil {
		t := tr
		trp = &t
	}
	if reason == "" {
		st.fails, st.backoffIx = 0, 0
		s.recordCheckSample(ctx, p.ID, now, ref.Endpoint, trp, true, "")
		s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
			ws.State, ws.Message, ws.LastCheck, ws.Trace, ws.Fails, ws.Endpoint = WatchOK, "", now, trp, 0, ref.Endpoint
			ws.NextSwapAfter = st.nextSwap
		})
		return
	}
	st.fails++
	s.recordCheckSample(ctx, p.ID, now, ref.Endpoint, trp, false, reason)
	trigger := coloBad || st.fails >= p.FailThreshold
	s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
		ws.State, ws.Message, ws.LastCheck, ws.Fails, ws.Endpoint = WatchDegraded, reason, now, st.fails, ref.Endpoint
		if trp != nil {
			ws.Trace = trp
		}
		ws.NextSwapAfter = st.nextSwap
	})
	if !trigger {
		return
	}
	if now.Before(st.nextSwap) {
		return
	}
	if isProton {
		s.swapProton(ctx, p, ref, reason, st)
		return
	}
	s.swap(ctx, p, ref, reason, st)
}

func (s *Service) liveProfileName(id, fallback string) string {
	if s.d.Store == nil {
		return fallback
	}
	for _, cp := range s.d.Store.Config().Profiles {
		if cp.ID == id && cp.Name != "" {
			return cp.Name
		}
	}
	return fallback
}

func (s *Service) swap(ctx context.Context, p Profile, ref *TunnelRef, reason string, st *watcherState) {
	p.Name = s.liveProfileName(p.ID, p.Name)
	if s.d.Store.Account() == nil {
		return
	}
	if _, ok := s.d.Runner.Available(); !ok {
		s.setWatch(ctx, p.ID, func(ws *WatchStatus) { ws.State, ws.Message = WatchEngineMissing, ErrEngineMissing.Error() })
		return
	}
	if !s.engineMu.TryLock() {
		s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
			ws.State, ws.Message = WatchEngineBusy, "сканер занят — повтор на следующей проверке"
		})
		return
	}
	defer s.engineMu.Unlock()
	s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
		ws.State, ws.Message = WatchSwapping, "поиск нового узла: "+reason
	})
	s.logWarn("autopilot", p.Name, "Замена узла WARP: "+reason)

	ev := SwapEvent{At: s.d.Now(), ProfileID: p.ID, ProfileName: p.Name, TargetMode: p.TargetMode,
		TargetID: p.TargetID, Reason: reason, OldEndpoint: ref.Endpoint}

	exclude := []string{}
	if endpointIPv4(ref.Endpoint) != "" {
		exclude = append(exclude, ref.Endpoint)
	}
	var scanOverride string
	var outerRef *TunnelRef
	if ref.ViaIface != "" {
		// Каскадный WARP-in-WARP обязан сканировать только через свой внешний туннель.
		scanOverride = ref.ViaIface
		if h := endpointIPv4(ref.ViaEndpoint); h != "" {
			exclude = append(exclude, h)
		}
		outerRef = s.resolveRouteTunnel(ctx, ref.ViaIface)
		if outerRef == nil {
			outerRef = &TunnelRef{
				Mode:     ref.ViaMode,
				ID:       ref.ViaTunnelID,
				Name:     ref.ViaLabel,
				Iface:    ref.ViaIface,
				Endpoint: ref.ViaEndpoint,
				IsWarp:   true,
				Running:  ref.ViaRunning,
			}
		}
	} else {
		// Нельзя сканировать изнутри самого заменяемого туннеля — упадём на WAN по умолчанию.
		scanOverride = s.d.Store.Config().ScanInterface
		if scanOverride != "" && ref.Iface != "" && scanOverride == ref.Iface {
			wan, _ := s.d.WAN(ctx)
			scanOverride = wan
		}
		outerRef = s.resolveRouteTunnel(ctx, s.resolveScanIface(ctx, scanOverride))
	}
	swapAcct, err := s.claimScanAccount(func() (*Account, error) { return s.pickSwapAccount(ctx, ref, outerRef) })
	if err != nil {
		s.finishSwap(ctx, p, ev, st, err, nil, false, false)
		return
	}
	defer s.releaseScanKey()
	awg := s.awgForUse()
	params, err := s.buildParams(ctx, swapAcct, awg, p.Filters, swapScanMaxHits, 0, nil, exclude, scanOverride, outerRef)
	if err != nil {
		s.finishSwap(ctx, p, ev, st, err, nil, false, false)
		return
	}
	params.DeadlineMs = int(swapScanDeadline / time.Millisecond)
	var hits []Hit
	scanCtx, cancel := context.WithTimeout(ctx, swapScanDeadline+scanKillGrace)
	runErr := s.d.Runner.Run(scanCtx, params, func(e EngineEvent) {
		if e.Type == "hit" {
			hits = append(hits, e.Hit())
		}
	})
	cancel()
	if ctx.Err() != nil {
		return
	}
	if len(hits) == 0 {
		if runErr == nil {
			runErr = errors.New("ни одного подходящего узла не найдено")
		}
		s.finishSwap(ctx, p, ev, st, runErr, nil, true, false)
		return
	}
	sortHits(hits)
	best := hits[0]
	ev.NewEndpoint, ev.Colo, ev.Loc, ev.PingMs = best.Endpoint, best.Colo, best.Loc, best.PingMs
	if err := validEndpoint(best.Endpoint); err != nil {
		s.finishSwap(ctx, p, ev, st, fmt.Errorf("сканер вернул узел %q: %w", best.Endpoint, err), nil, false, false)
		return
	}
	swapOpts, err := buildSwapOptions(p.Filters.Protocol, awg, ref.ViaIface != "" || (outerRef != nil && outerRef.IsWarp))
	if err != nil {
		s.finishSwap(ctx, p, ev, st, fmt.Errorf("параметры обфускации: %w", err), nil, false, false)
		return
	}
	if err := s.d.Tunnels.SwapEndpoint(ctx, p.TargetMode, p.TargetID, best.Endpoint, swapOpts); err != nil {
		s.finishSwap(ctx, p, ev, st, fmt.Errorf("подмена endpoint: %w", err), nil, false, false)
		return
	}
	curName := ref.Name
	if best.Colo != "" {
		curName = s.syncTunnelColoName(ctx, p.TargetMode, p.TargetID, curName, best.Colo)
	}
	// Контрольный trace после подмены.
	select {
	case <-ctx.Done():
		return
	case <-time.After(verifyAfterSwap):
	}
	var (
		verifyErr error
		verified  *TraceResult
	)
	cur, err := s.d.Tunnels.Get(ctx, p.TargetMode, p.TargetID)
	switch {
	case err != nil:
		verifyErr = fmt.Errorf("после подмены не удалось проверить туннель: %w", err)
	case cur == nil:
		verifyErr = errors.New("после подмены туннель не найден")
	case !cur.Running:
		verifyErr = errors.New("после подмены туннель выключен")
	default:
		if cur.Name != "" {
			curName = cur.Name
		}
		tr, terr := s.d.Prober.Trace(ctx, cur.Iface)
		if terr != nil && verifyRetryDelay > 0 {
			// Первый SYN через свежепереключённый туннель запускает рукопожатие WG —
			// если стартовый пакет потерялся на WAN, даём вторую попытку.
			select {
			case <-ctx.Done():
				return
			case <-time.After(verifyRetryDelay):
			}
			tr, terr = s.d.Prober.Trace(ctx, cur.Iface)
		}
		if terr == nil {
			t := tr
			verified = &t
		}
		if r, _ := evaluate(tr, terr, p.Filters); r != "" {
			verifyErr = errors.New("после подмены: " + r)
		} else {
			ev.Colo, ev.Loc = tr.Colo, tr.Loc
			if tr.Colo != "" {
				curName = s.syncTunnelColoName(ctx, p.TargetMode, p.TargetID, curName, tr.Colo)
			}
		}
	}
	if p.Name == ref.Name && curName != ref.Name {
		p.Name = curName
		ev.ProfileName = curName
	}
	s.finishSwap(ctx, p, ev, st, verifyErr, verified, false, true)
}

func protonSwapPorts(configured []int, currentPort int) []int {
	seen := map[int]bool{}
	var out []int
	add := func(p int) {
		if p > 0 && p <= 65535 && !seen[p] {
			seen[p] = true
			out = append(out, p)
		}
	}
	for _, p := range configured {
		add(p)
	}
	add(currentPort)
	for _, p := range []int{ProtonDefaultPort, 443, 4500, 500} {
		add(p)
	}
	return out
}

func (s *Service) swapProton(ctx context.Context, p Profile, ref *TunnelRef, reason string, st *watcherState) {
	p.Name = s.liveProfileName(p.ID, p.Name)
	source := s.resolveProtonProfileSource(p)
	var freeAcct *ProtonAccount
	var customs []ProtonCustomConfig
	if source == ProtonSourceCustom {
		customs = s.d.Store.ProtonCustomConfigs()
		if len(customs) == 0 {
			s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
				ws.State, ws.Message = WatchNoAccount, "добавьте личные конфиги ProtonVPN"
			})
			return
		}
	} else {
		freeAcct = s.d.Store.ProtonAccount()
		if freeAcct == nil {
			s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
				ws.State, ws.Message = WatchNoAccount, "подключите учётную запись ProtonVPN"
			})
			return
		}
	}
	if !s.engineMu.TryLock() {
		s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
			ws.State, ws.Message = WatchEngineBusy, "сканер занят — повтор на следующей проверке"
		})
		return
	}
	defer s.engineMu.Unlock()
	s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
		ws.State, ws.Message = WatchSwapping, "подбираю новый сервер ProtonVPN: "+reason
	})
	s.logWarn("autopilot", p.Name, "Замена сервера ProtonVPN: "+reason)

	ev := SwapEvent{
		At: s.d.Now(), ProfileID: p.ID, ProfileName: p.Name,
		TargetMode: p.TargetMode, TargetID: p.TargetID,
		Reason: reason, OldEndpoint: ref.Endpoint,
	}

	rec, _ := s.d.Store.FindProtonTunnel(p.TargetMode, p.TargetID)
	curPort := rec.Port
	if curPort <= 0 {
		curPort = endpointPortInt(ref.Endpoint)
	}
	ports := protonSwapPorts(p.Filters.Ports, curPort)

	var attempts []protonAttemptCandidate
	seenEp := map[string]bool{ref.Endpoint: true}

	if source == ProtonSourceCustom {
		matched := filterProtonCustomConfigs(customs, p.Filters.AllowedCountries, []string{ref.Endpoint}, "")
		if len(matched) == 0 {
			matched = filterProtonCustomConfigs(customs, p.Filters.AllowedCountries, nil, "")
		}
		if len(matched) == 0 {
			s.finishSwap(ctx, p, ev, st, ErrProtonServerNotFound, nil, true, false)
			return
		}
		addCustom := func(cc ProtonCustomConfig, port int) {
			if len(attempts) >= 5 {
				return
			}
			ep := net.JoinHostPort(cc.EntryIP, strconv.Itoa(port))
			if seenEp[ep] {
				return
			}
			seenEp[ep] = true
			attempts = append(attempts, customConfigToCandidate(cc, port, ep))
		}
		appendCustomSwapCandidates(matched, p.Filters.Ports, 0, ref.Endpoint, curPort, addCustom)
	} else {
		prefIface := ref.ViaIface
		if prefIface == "" {
			prefIface = s.d.Store.Config().ScanInterface
			if prefIface != "" && ref.Iface != "" && prefIface == ref.Iface {
				prefIface, _ = s.d.WAN(ctx)
			}
		}
		snap, err := s.ensureProtonServersSnapshotExcluding(ctx, prefIface, ref.Iface, time.Hour)
		if err != nil {
			s.finishSwap(ctx, p, ev, st, err, nil, true, false)
			return
		}
		candidates := filterProtonCandidates(snap.servers, p.Filters.AllowedCountries, []string{ref.Endpoint}, "")
		if len(candidates) == 0 {
			// Если в выбранной стране остался только текущий IP, пробуем альтернативные порты Proton.
			candidates = filterProtonCandidates(snap.servers, p.Filters.AllowedCountries, nil, "")
		}
		if len(candidates) == 0 {
			s.finishSwap(ctx, p, ev, st, ErrProtonServerNotFound, nil, true, false)
			return
		}
		if strings.TrimSpace(ref.ViaTunnelID) != "" && sanitizeIfaceName(ref.ViaIface) == "" {
			for i := range candidates {
				candidates[i].PingMs = 0
			}
			sortProtonServers(candidates)
		} else {
			probeIface := sanitizeIfaceName(ref.ViaIface)
			if probeIface == "" {
				probeIface = s.resolveDirectProtonProbeIface(ctx, prefIface, ref.Iface)
			}
			candidates = s.maybeProbeProtonCandidates(ctx, candidates, probeIface, false, snap.updatedAt, snap.pingIface, snap.pingAt)
		}
		if ctx.Err() != nil {
			return
		}
		if p.Filters.MaxRTTMs > 0 {
			candidates = preferProtonMaxRTT(candidates, p.Filters.MaxRTTMs)
		}
		addFree := func(srv ProtonServer, port int) bool {
			if len(attempts) >= 5 {
				return false
			}
			ep := net.JoinHostPort(srv.EntryIP, strconv.Itoa(port))
			if seenEp[ep] {
				return true
			}
			seenEp[ep] = true
			attempts = append(attempts, freeServerToCandidate(srv, ep, port, freeAcct, false))
			return true
		}
		if len(ports) == 1 {
			for _, srv := range candidates {
				if !addFree(srv, ports[0]) {
					break
				}
			}
		} else {
			// Сначала пробуем до 2 серверов на предпочтительном порту, затем
			// резервные порты (443, 4500, 500...) на лучших серверах, и добираем
			// остаток бюджета (5 попыток), чтобы блокировка одного UDP-порта не
			// съедала все слоты.
			primaryLimit := 2
			if len(ports) == 2 {
				primaryLimit = 3
			}
			for _, srv := range candidates {
				if len(attempts) >= primaryLimit {
					break
				}
				if !addFree(srv, ports[0]) {
					break
				}
			}
			for pi, port := range ports[1:] {
				before := len(attempts)
				n := len(candidates)
				for j := 0; j < n; j++ {
					srv := candidates[(pi+1+j)%n]
					if !addFree(srv, port) {
						break
					}
					if len(attempts) > before {
						break
					}
				}
				if len(attempts) >= 5 {
					break
				}
			}
			for _, port := range ports {
				for _, srv := range candidates {
					if !addFree(srv, port) {
						break
					}
				}
			}
		}
	}

	protocol := p.Filters.Protocol
	if p.TargetMode == TargetNative {
		protocol = ProtocolAWG
	}
	awg := s.awgForUse()
	baseOpts, err := buildSwapOptions(protocol, awg, ref.ViaIface != "")
	if err != nil {
		s.finishSwap(ctx, p, ev, st, fmt.Errorf("параметры обфускации: %w", err), nil, false, false)
		return
	}
	baseOpts.VerifyMode = VerifyModeProton
	if len(attempts) == 0 {
		s.finishSwap(ctx, p, ev, st, ErrProtonServerNotFound, nil, true, false)
		return
	}
	prevSecrets, baselineKnown := s.lookupBaselineProtonSecrets(ctx, ref, rec)

	startGen := s.manualSwapGen(p.TargetMode, p.TargetID)
	yieldToManual := func() {
		st.fails, st.backoffIx = 0, 0
		s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
			if ws.State == WatchSwapping {
				ws.State, ws.Message, ws.Fails = WatchIdle, "", 0
			}
		})
	}
	attemptedEps := map[string]bool{}
	attemptedKeys := map[string]bool{}
	attemptedLocalKeys := map[string]bool{}
	seenDNS := map[string]bool{}
	var attemptedDNS []string
	recordDNS := func(raw string) {
		for _, tok := range strings.FieldsFunc(raw, func(r rune) bool { return r == ',' || r == ' ' || r == '\t' }) {
			if tok != "" && !seenDNS[tok] {
				seenDNS[tok] = true
				attemptedDNS = append(attemptedDNS, tok)
			}
		}
	}
	curRef := *ref
	curSecrets := prevSecrets
	var lastErr error
	var lastCommittedOpts SwapOptions
	var lastAttemptedOpts SwapOptions
	var lastAttemptedEp string
	var lastAttemptedLocalPub string
	hasCommitted := false
	anySetPSK := false
	anySetDNS := false
	attemptedSwap := false
	for _, att := range attempts {
		opts, oerr := applyProtonCandidateSwapOpts(baseOpts, att, &curRef, curSecrets, p.TargetMode)
		if oerr != nil {
			lastErr = oerr
			continue
		}
		if (!baselineKnown || prevSecrets.PrivateKey == "") &&
			(opts.PrivateKey != "" || opts.SetPresharedKey || opts.SetDNS ||
				(opts.AddressV4 != "" && (ref.AddressV4 == "" || normalizeAddrCIDR(opts.AddressV4) != normalizeAddrCIDR(ref.AddressV4)))) {
			lastErr = fmt.Errorf("исходный конфиг для безопасного отката %s не найден — пересоздайте или выберите конфиг вручную", att.Server.Name)
			continue
		}

		s.protonSwapMu.Lock()
		if ctx.Err() != nil || s.manualSwapGen(p.TargetMode, p.TargetID) != startGen {
			s.protonSwapMu.Unlock()
			break
		}
		attemptedSwap = true
		lastAttemptedOpts = opts
		lastAttemptedEp = att.Endpoint
		lastAttemptedLocalPub = ""
		if opts.SetPresharedKey {
			anySetPSK = true
		}
		if opts.SetDNS {
			anySetDNS = true
			recordDNS(opts.DNSV4)
		}
		attemptedEps[att.Endpoint] = true
		if att.Server.PublicKey != "" {
			attemptedKeys[att.Server.PublicKey] = true
		}
		if lp := strings.TrimSpace(att.LocalPublicKey); lp != "" {
			attemptedLocalKeys[lp] = true
			lastAttemptedLocalPub = lp
		} else if opts.PrivateKey != "" {
			if lp, err := PublicKeyOf(opts.PrivateKey); err == nil && lp != "" {
				attemptedLocalKeys[lp] = true
				lastAttemptedLocalPub = lp
			}
		}
		swapErr := s.d.Tunnels.SwapEndpoint(ctx, p.TargetMode, p.TargetID, att.Endpoint, opts)
		s.protonSwapMu.Unlock()
		if swapErr != nil {
			lastErr = fmt.Errorf("подмена сервера %s: %w", att.Server.Name, swapErr)
			continue
		}
		lastCommittedOpts = opts
		hasCommitted = true
		curRef.Endpoint = att.Endpoint
		if att.Server.PublicKey != "" {
			curRef.PeerPublicKey = att.Server.PublicKey
		}
		if lastAttemptedLocalPub != "" {
			curRef.LocalPublicKey = lastAttemptedLocalPub
		}
		if att.AddressV4 != "" {
			curRef.AddressV4 = att.AddressV4
			curSecrets.AddressV4 = att.AddressV4
		}
		if att.PrivateKey != "" {
			curSecrets.PrivateKey = att.PrivateKey
		}
		if opts.SetPresharedKey {
			curSecrets.PresharedKey = opts.PresharedKey
		}
		if opts.SetDNS {
			curSecrets.DNSV4 = opts.DNSV4
		}
		if opts.Keepalive > 0 {
			curSecrets.Keepalive = opts.Keepalive
		}
		select {
		case <-ctx.Done():
			break
		case <-time.After(verifyAfterSwap):
		}
		if ctx.Err() != nil || s.manualSwapGen(p.TargetMode, p.TargetID) != startGen {
			break
		}
		cur, gerr := s.d.Tunnels.Get(ctx, p.TargetMode, p.TargetID)
		if gerr != nil || cur == nil || !cur.Running {
			if gerr != nil {
				lastErr = fmt.Errorf("после подмены %s: %w", att.Server.Name, gerr)
			} else {
				lastErr = fmt.Errorf("после подмены %s: туннель выключен", att.Server.Name)
			}
			continue
		}
		tr, terr := s.d.Prober.Trace(ctx, cur.Iface)
		if terr != nil && verifyRetryDelay > 0 {
			select {
			case <-ctx.Done():
				break
			case <-time.After(verifyRetryDelay):
			}
			if ctx.Err() == nil && s.manualSwapGen(p.TargetMode, p.TargetID) == startGen {
				tr, terr = s.d.Prober.Trace(ctx, cur.Iface)
			}
		}
		if ctx.Err() != nil || s.manualSwapGen(p.TargetMode, p.TargetID) != startGen {
			break
		}
		if r, _ := evaluateFor(tr, terr, p.Filters, VerifyModeProton); r != "" {
			lastErr = fmt.Errorf("%s (%s): %s", att.Server.Name, att.Endpoint, r)
			continue
		}
		verified := tr
		ev.NewEndpoint, ev.Colo, ev.Loc, ev.PingMs = att.Endpoint, tr.Colo, tr.Loc, tr.LatencyMs
		if ev.Loc == "" {
			ev.Loc = att.Server.ExitCountry
		}
		s.protonSwapMu.Lock()
		if ctx.Err() != nil || s.manualSwapGen(p.TargetMode, p.TargetID) != startGen {
			s.protonSwapMu.Unlock()
			if s.manualSwapGen(p.TargetMode, p.TargetID) != startGen {
				yieldToManual()
			}
			return
		}
		prevRec, _ := s.d.Store.FindProtonTunnel(p.TargetMode, p.TargetID)
		nextPub := strings.TrimSpace(att.LocalPublicKey)
		if nextPub == "" {
			nextPub = strings.TrimSpace(cur.LocalPublicKey)
		}
		if nextPub == "" {
			nextPub = strings.TrimSpace(ref.LocalPublicKey)
		}
		if nextPub == "" {
			nextPub = prevRec.PublicKey
		}
		recProtocol := p.Filters.Protocol
		if recProtocol == "" {
			recProtocol = prevRec.Protocol
		}
		_ = s.d.Store.UpsertProtonTunnel(ProtonTunnelRecord{
			TunnelMode:     p.TargetMode,
			TunnelID:       p.TargetID,
			Source:         att.Source,
			CustomConfigID: att.CustomConfigID,
			PublicKey:      nextPub,
			ServerID:       att.Server.ID,
			ServerName:     att.Server.Name,
			ExitCountry:    att.Server.ExitCountry,
			Port:           att.Port,
			Protocol:       recProtocol,
		})
		s.protonSwapMu.Unlock()
		s.finishSwap(ctx, p, ev, st, nil, &verified, false, true)
		return
	}

	// Если пользователь вручную переключил туннель во время работы автопилота,
	// откат запрещён — иначе он затрёт ручной выбор мёртвым сервером.
	if attemptedSwap && ref.Endpoint != "" && ref.PeerPublicKey != "" {
		s.protonSwapMu.Lock()
		if s.manualSwapGen(p.TargetMode, p.TargetID) != startGen {
			s.protonSwapMu.Unlock()
			yieldToManual()
			return
		}
		rbCtx, rbCancel := context.WithTimeout(context.WithoutCancel(ctx), 15*time.Second)
		cur, gerr := s.d.Tunnels.Get(rbCtx, p.TargetMode, p.TargetID)
		ours := gerr != nil || cur == nil || attemptedEps[cur.Endpoint] || attemptedKeys[cur.PeerPublicKey] ||
			(cur.LocalPublicKey != "" && attemptedLocalKeys[cur.LocalPublicKey]) ||
			(cur.AddressV4 != "" && cur.AddressV4 != ref.AddressV4 && lastAttemptedOpts.AddressV4 != "" &&
				normalizeAddrCIDR(cur.AddressV4) == normalizeAddrCIDR(lastAttemptedOpts.AddressV4))
		localKeyChanged := cur != nil && cur.LocalPublicKey != "" && ref.LocalPublicKey != "" && cur.LocalPublicKey != ref.LocalPublicKey
		baselineAddr := prevSecrets.AddressV4
		if baselineAddr == "" {
			baselineAddr = ref.AddressV4
		}
		addrChanged := cur != nil && baselineAddr != "" && cur.AddressV4 != "" &&
			normalizeAddrCIDR(cur.AddressV4) != normalizeAddrCIDR(baselineAddr)
		changed := cur == nil || cur.Endpoint != ref.Endpoint || cur.PeerPublicKey != ref.PeerPublicKey || localKeyChanged || addrChanged
		if ours && changed {
			peerFromLastAttempt := !hasCommitted || (cur != nil && cur.Endpoint == lastAttemptedEp)
			peerOpts := lastCommittedOpts
			if peerFromLastAttempt {
				peerOpts = lastAttemptedOpts
			}
			idFromLastAttempt := !hasCommitted || (cur != nil && lastAttemptedLocalPub != "" && cur.LocalPublicKey == lastAttemptedLocalPub)
			idOpts := lastCommittedOpts
			if idFromLastAttempt {
				idOpts = lastAttemptedOpts
			}
			rbAddr := baselineAddr
			prevAddrNow := idOpts.AddressV4
			if cur != nil && strings.TrimSpace(cur.AddressV4) != "" {
				prevAddrNow = cur.AddressV4
			}
			rbPrevDNS := strings.Join(attemptedDNS, ",")
			if rbPrevDNS == "" {
				rbPrevDNS = idOpts.DNSV4
			}
			rbOpts := SwapOptions{
				PeerPublicKey:    ref.PeerPublicKey,
				VerifyMode:       VerifyModeProton,
				PrivateKey:       prevSecrets.PrivateKey,
				AddressV4:        rbAddr,
				PresharedKey:     prevSecrets.PresharedKey,
				SetPresharedKey:  anySetPSK || prevSecrets.PresharedKey != "",
				DNSV4:            prevSecrets.DNSV4,
				SetDNS:           anySetDNS || prevSecrets.DNSV4 != "",
				PrevDNSV4:        rbPrevDNS,
				Keepalive:        prevSecrets.Keepalive,
				PrevKeepalive:    peerOpts.Keepalive,
				PrevPrivateKey:   idOpts.PrivateKey,
				PrevPresharedKey: peerOpts.PresharedKey,
				PrevAddressV4:    prevAddrNow,
			}
			if rbErr := s.d.Tunnels.SwapEndpoint(rbCtx, p.TargetMode, p.TargetID, ref.Endpoint, rbOpts); rbErr != nil {
				s.logWarn("autopilot", p.Name, "Не удалось откатить сервер ProtonVPN: "+rbErr.Error())
			}
		}
		rbCancel()
		s.protonSwapMu.Unlock()
	}
	if s.manualSwapGen(p.TargetMode, p.TargetID) != startGen {
		yieldToManual()
		return
	}
	if ctx.Err() != nil {
		return
	}
	if lastErr == nil {
		lastErr = errors.New("нет подтверждённого нового сервера ProtonVPN")
	}
	s.finishSwap(ctx, p, ev, st, lastErr, nil, false, false)
}

// pickSwapAccount — запись для скана автоподмены. Конфликт — только ключ
// другого или внешнего туннеля: их сессию Cloudflare порвал бы. Целевой туннель заменяют как неисправный, поэтому скан
// его собственным ключом допустим (на нём живут туннели, созданные на ключе
// основной записи). Берутся только готовые записи: регистрировать слот без
// пользователя автоподмена не должна.
func (s *Service) pickSwapAccount(ctx context.Context, ref, outer *TunnelRef) (*Account, error) {
	acct := s.d.Store.Account()
	if acct == nil {
		return nil, ErrNoAccount
	}
	// Без списка туннелей подмена отказывает и для туннеля со своей записью:
	// сканирует не его ключ, а ключ учётной записи, и занят ли тот соседом,
	// знает только этот список.
	keys, hasInv, err := s.listTunnelKeys(ctx)
	if err != nil {
		return nil, err
	}
	keys = slices.DeleteFunc(keys, func(k TunnelKeyRef) bool { return k.Mode == ref.Mode && k.ID == ref.ID })
	if ref.ViaIface != "" {
		free := s.existingFreeAccountFrom(keys, hasInv, outer.LocalPublicKey)
		if free == nil {
			return nil, errors.New("нет свободной учётной записи WARP с ключом, отличным от внешнего туннеля, — запустите скан вручную")
		}
		return free, nil
	}
	inUse, owner := s.findKeyOwnerInList(keys, hasInv, acct.PublicKey)
	avoid := []string{acct.PublicKey}
	if outer != nil && outer.IsWarp && outer.LocalPublicKey != "" {
		// Скан через WARP его же ключом недопустим, даже если это сам целевой туннель.
		if !inUse && strings.TrimSpace(acct.PublicKey) == strings.TrimSpace(outer.LocalPublicKey) {
			inUse, owner = true, outer.Name
		}
		avoid = append(avoid, outer.LocalPublicKey)
	}
	if inUse {
		if acct = s.existingFreeAccountFrom(keys, hasInv, avoid...); acct == nil {
			return nil, fmt.Errorf("ключ аккаунта WARP занят туннелем %q — автоподмена пропущена, чтобы не разорвать соединение", owner)
		}
	}
	return acct, nil
}

func (s *Service) finishSwap(ctx context.Context, p Profile, ev SwapEvent, st *watcherState, err error, tr *TraceResult, noHits, swapped bool) {
	if ctx.Err() != nil {
		return
	}
	now := s.d.Now()
	ev.OK = err == nil
	if err != nil {
		ev.Error = err.Error()
	}
	var state, msg string
	if err != nil {
		d := backoffSteps[min(st.backoffIx, len(backoffSteps)-1)]
		st.backoffIx++
		st.nextSwap = now.Add(d)
		msg = fmt.Sprintf("%s — повтор через %s", ev.Error, d)
	}
	switch {
	case noHits:
		state = WatchBackoff
		s.logWarn("autopilot", p.Name, "Скан не нашёл узлов: "+ev.Error)
	case !swapped:
		state = WatchDegraded
		s.logWarn("autopilot", p.Name, "Замена не удалась: "+ev.Error)
	case err != nil:
		st.fails = 0
		state = WatchDegraded
		s.logWarn("autopilot", p.Name, fmt.Sprintf("Узел заменён %s → %s, но проверка не прошла: %s", ev.OldEndpoint, ev.NewEndpoint, ev.Error))
	default:
		st.fails, st.backoffIx = 0, 0
		st.nextSwap = now.Add(time.Duration(p.CooldownSec) * time.Second)
		state = WatchOK
		s.logInfo("autopilot", p.Name, fmt.Sprintf("Узел заменён: %s → %s (%s %s, %d мс)", ev.OldEndpoint, ev.NewEndpoint, ev.Colo, ev.Loc, ev.PingMs))
	}
	_ = s.d.Store.AppendHistory(ev)
	s.recordSwapResult(ctx, p.ID, now, ev.OK, swapped, ev.NewEndpoint, tr)
	evCopy := ev
	s.setWatch(ctx, p.ID, func(ws *WatchStatus) {
		ws.State, ws.Message, ws.NextSwapAfter, ws.LastSwap = state, msg, st.nextSwap, &evCopy
		if swapped {
			ws.Endpoint, ws.Fails, ws.Trace = ev.NewEndpoint, st.fails, tr
		}
	})
}
