package warpscout

import (
	"context"
	"net"
	"slices"
	"strconv"
	"time"

	"github.com/hoaxisr/awg-manager/internal/signature"
)

const (
	adaptiveSearchDefaultSec = 30
	adaptiveSearchMinSec     = 12
	adaptiveSearchMaxSec     = 120
	adaptiveMinTrialMs       = 2500
	adaptivePoorTTL          = 10 * time.Minute
)

// adaptiveSearchBudget вынесена в переменную, чтобы тесты могли проверять
// истечение бюджета без многосекундного ожидания.
var adaptiveSearchBudget = func(f Filters) time.Duration {
	return time.Duration(adaptiveSearchSeconds(f)) * time.Second
}

func adaptiveSearchSeconds(f Filters) int {
	if f.SearchSeconds <= 0 {
		return adaptiveSearchDefaultSec
	}
	return max(adaptiveSearchMinSec, min(f.SearchSeconds, adaptiveSearchMaxSec))
}

// preserveAWG3Flags переносит актуальные глобальные флаги AWG 3.0/3.1 из src
// поверх dst, не затрагивая пресет/домен сигнатуры dst.
func preserveAWG3Flags(dst, src AWGParams) AWGParams {
	dst.TimingJitter = src.TimingJitter
	dst.ContentPadding = src.ContentPadding
	dst.RandomTrailers = src.RandomTrailers
	dst.DisableCookies = src.DisableCookies
	return dst
}

// upsertHit добавляет узел или заменяет существующий с тем же Endpoint,
// если новый прошёл с меньшей положительной задержкой.
func upsertHit(hits []Hit, incoming Hit) []Hit {
	for i := range hits {
		if hits[i].Endpoint != incoming.Endpoint {
			continue
		}
		if incoming.PingMs > 0 && (hits[i].PingMs <= 0 || incoming.PingMs < hits[i].PingMs) {
			hits[i] = incoming
		}
		return hits
	}
	return append(hits, incoming)
}

// runCandidates при включённом Filters.Adaptive перебирает ограниченный набор
// вариантов обфускации AWG в рамках бюджета SearchSeconds и привязывает к каждому
// найденному эндпоинту именно ту конфигурацию AWG, которая прошла проверку.
func (s *Service) runCandidates(
	ctx context.Context,
	params ScanParams,
	base AWGParams,
	f Filters,
	nested bool,
	profile string,
	emit func(EngineEvent, *AWGParams),
) error {
	s.lastRunRaw = nil
	f = normalizeFilters(f)
	if !f.Adaptive || f.Protocol == ProtocolWG {
		return s.d.Runner.Run(ctx, params, func(e EngineEvent) { emit(e, nil) })
	}

	budget := adaptiveSearchBudget(f)
	deadline := time.Now().Add(budget)
	if parentDeadline, ok := ctx.Deadline(); ok && parentDeadline.Before(deadline) {
		deadline = parentDeadline
	}
	budgetCtx, cancel := context.WithDeadline(ctx, deadline)
	defer cancel()

	rawBase := base
	if nested {
		if opts, err := buildSwapOptions(ProtocolAWG, base, true); err == nil {
			base = opts.AWG
		}
	}

	r := newFindJunkRand()
	type trial struct {
		rawAWG   AWGParams
		awg      AWGParams
		endpoint string
	}
	trials := make([]trial, 0, 6)
	if profile != "" && s.d.Store != nil {
		seenHist := map[AWGParams]bool{}
		for _, ev := range s.d.Store.History() {
			if ev.ProfileID != profile || ev.ScanInterface != params.Ifname || !ev.OK || ev.AWG == nil {
				continue
			}
			ip := endpointIPv4(ev.NewEndpoint)
			if ip == "" || validEndpoint(ev.NewEndpoint) != nil {
				continue
			}
			if slices.Contains(params.ExcludeEndpoints, ev.NewEndpoint) || slices.Contains(params.ExcludeEndpoints, ip) {
				continue
			}
			if len(params.Ports) > 0 {
				allowed := false
				for _, port := range params.Ports {
					if ev.NewEndpoint == net.JoinHostPort(ip, strconv.Itoa(port)) {
						allowed = true
						break
					}
				}
				if !allowed {
					continue
				}
			}
			rawHist := preserveAWG3Flags(*ev.AWG, base)
			candAWG := rawHist
			if nested {
				opts, err := buildSwapOptions(ProtocolAWG, candAWG, true)
				if err != nil {
					continue
				}
				candAWG = opts.AWG
			}
			if seenHist[rawHist] {
				continue
			}
			seenHist[rawHist] = true
			trials = append(trials, trial{rawAWG: rawHist, awg: candAWG, endpoint: ev.NewEndpoint})
			if len(trials) == 2 {
				break
			}
		}
	}

	trials = append(trials, trial{rawAWG: rawBase, awg: base})
	for _, preset := range []string{signature.HostPresetRU, signature.HostPresetCDN, signature.HostPresetDefault} {
		opts := signature.GenerateOptions{}
		if pool, ok := signature.PresetDomains(preset); ok && len(pool) > 0 {
			opts.Domain = pool[r.Intn(len(pool))]
		}
		a, _, _, err := generateJunkCandidate(r, "quic_initial", opts, preset, "")
		if err != nil {
			return err
		}
		rawCand := preserveAWG3Flags(a, base)
		cand := rawCand
		if nested {
			sw, err := buildSwapOptions(ProtocolAWG, cand, true)
			if err != nil {
				return err
			}
			cand = sw.AWG
		}
		trials = append(trials, trial{rawAWG: rawCand, awg: cand})
	}

	// Недавно отказавшую обфускацию сдвигаем в конец списка на этом интерфейсе.
	if s.lastPoorIface == params.Ifname && s.lastPoorAWG != nil && s.d.Now().Before(s.lastPoorUntil) {
		good := make([]trial, 0, len(trials))
		var deferred []trial
		for _, t := range trials {
			if t.rawAWG == *s.lastPoorAWG || t.awg == *s.lastPoorAWG {
				deferred = append(deferred, t)
			} else {
				good = append(good, t)
			}
		}
		trials = append(good, deferred...)
	}

	emit(EngineEvent{Type: "start", Total: len(trials)}, nil)

	limit := max(1, params.MaxHits)
	params.Seed = int64(r.Int31()) + 1
	best := map[string]Hit{}
	var lastErr error
	baseMiss := false
	attempts := 0
	start := time.Now()

	for i, t := range trials {
		if budgetCtx.Err() != nil {
			break
		}
		p := params
		options, err := buildSwapOptions(ProtocolAWG, t.awg, nested)
		if err != nil {
			lastErr = err
			emit(EngineEvent{Type: "progress", Done: i + 1, Total: len(trials)}, nil)
			continue
		}
		a := options.AWG
		sig, err := signatureHex(a)
		if err != nil {
			lastErr = err
			emit(EngineEvent{Type: "progress", Done: i + 1, Total: len(trials)}, nil)
			continue
		}
		p.AWG = EngineAWG{Jc: a.Jc, Jmin: a.Jmin, Jmax: a.Jmax, I: sig}
		if t.endpoint != "" {
			p.Endpoints = []string{t.endpoint}
			p.Prefixes = []string{}
			p.MaxCandidates = 1
		}
		remMs := int(time.Until(deadline).Milliseconds())
		if remMs < 100 {
			break
		}
		perTrialMs := remMs / (len(trials) - i)
		if perTrialMs < adaptiveMinTrialMs {
			// Не дробим остаток бюджета на отрезки короче одного цикла durability-проверки.
			perTrialMs = min(remMs, adaptiveMinTrialMs)
		}
		p.DeadlineMs = perTrialMs
		p.MaxHits = limit
		attempts++

		var found []Hit
		err = s.d.Runner.Run(budgetCtx, p, func(e EngineEvent) {
			if e.Type != "hit" {
				return
			}
			h := e.Hit()
			if h.PingMs <= 0 || (f.MaxRTTMs > 0 && h.PingMs > f.MaxRTTMs) {
				return
			}
			if f.RequireTelegram && !h.TgOK {
				return
			}
			awgCopy := a
			h.AWG = &awgCopy
			found = append(found, h)
			prev, ok := best[h.Endpoint]
			if !ok || h.PingMs < prev.PingMs {
				best[h.Endpoint] = h
				if s.lastRunRaw == nil {
					s.lastRunRaw = map[string]AWGParams{}
				}
				s.lastRunRaw[h.Endpoint] = t.rawAWG
				emitAWG := a
				emit(EngineEvent{
					Type:        "hit",
					Endpoint:    h.Endpoint,
					PingMs:      h.PingMs,
					HandshakeMs: h.HandshakeMs,
					Colo:        h.Colo,
					Loc:         h.Loc,
					Warp:        h.Warp,
					TgOK:        h.TgOK,
				}, &emitAWG)
			}
		})
		if err != nil {
			if budgetCtx.Err() != nil {
				break
			}
			lastErr = err
			emit(EngineEvent{Type: "progress", Done: i + 1, Total: len(trials)}, nil)
			continue
		}
		if t.rawAWG == rawBase && t.endpoint == "" && len(found) == 0 {
			baseMiss = true
		}
		if baseMiss && len(found) > 0 && t.rawAWG != rawBase {
			poor := rawBase
			s.lastPoorIface = params.Ifname
			s.lastPoorAWG = &poor
			s.lastPoorUntil = s.d.Now().Add(adaptivePoorTTL)
		}
		if len(found) > 0 && s.lastPoorIface == params.Ifname && s.lastPoorAWG != nil && (t.rawAWG == *s.lastPoorAWG || t.awg == *s.lastPoorAWG) {
			s.lastPoorAWG = nil
		}
		emit(EngineEvent{Type: "progress", Done: i + 1, Total: len(trials)}, nil)
		if (t.endpoint != "" && len(found) > 0) || len(best) >= limit {
			break
		}
	}

	emit(EngineEvent{
		Type:      "done",
		Scanned:   attempts,
		Aborted:   ctx.Err() != nil,
		ElapsedMs: int(time.Since(start).Milliseconds()),
	}, nil)
	if len(best) == 0 {
		return lastErr
	}
	return nil
}
