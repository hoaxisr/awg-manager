package warpscout

import (
	"context"
	"time"

	"github.com/hoaxisr/awg-manager/internal/signature"
)

const (
	adaptiveSearchDefaultSec = 30
	adaptiveSearchMinSec     = 12
	adaptiveSearchMaxSec     = 120
	adaptiveMinTrialMs       = 2500
	// adaptiveCandidatesPerSec — сколько кандидатов сканер проходит за секунду
	// (стенд KN-1810, 02.12: 139 за 6,7 с, 389 за 15,9 с, 1487 за 56 с; взято с запасом).
	// Узлы сканер отдаёт только в хвосте списка, когда кандидатов в работе
	// становится мало: пока их 48 разом с одним ключом, сессии на PoP
	// перебивают друг друга. Поэтому список прогона обязан пройти целиком за
	// его срок, иначе находок не будет даже у рабочей маскировки.
	adaptiveCandidatesPerSec = 20
	adaptiveMinCandidates    = 50
)

// adaptiveCandidates — запасные маскировки, которые перебираются, только если
// текущая не дала ни одного узла. Один кандидат на профиль.
var adaptiveCandidates = []struct{ profile, hostPreset string }{
	{"quic_initial", signature.HostPresetRU},
	{"quic_initial", signature.HostPresetDefault},
	{"dns", ""},
	{"stun", ""},
	{"dtls", ""},
	{"sip", ""},
}

func adaptiveSearchSeconds(f Filters) int {
	if f.SearchSeconds <= 0 {
		return adaptiveSearchDefaultSec
	}
	return max(adaptiveSearchMinSec, min(f.SearchSeconds, adaptiveSearchMaxSec))
}

// adaptiveBudget — сколько времени сверх обычного скана может занять перебор.
// Внутри внешнего WARP ТСПУ нет (см. buildParams), перебирать там не от чего.
func adaptiveBudget(f Filters, nested bool) time.Duration {
	f = normalizeFilters(f)
	if !f.Adaptive || nested {
		return 0
	}
	return time.Duration(f.SearchSeconds) * adaptiveSecond
}

// adaptiveSecond — единица бюджета; тесты сжимают её, чтобы не ждать секундами.
var adaptiveSecond = time.Second

// preserveAWG3Flags переносит глобальные флаги AWG 3.0/3.1 из src поверх dst,
// не затрагивая сигнатуру dst.
func preserveAWG3Flags(dst, src AWGParams) AWGParams {
	dst.TimingJitter = src.TimingJitter
	dst.ContentPadding = src.ContentPadding
	dst.RandomTrailers = src.RandomTrailers
	dst.DisableCookies = src.DisableCookies
	return dst
}

// runCandidates — скан с текущей маскировкой; при автоподборе, если она не
// дала ни одного узла, перебирает adaptiveCandidates в бюджете SearchSeconds.
// Первая маскировка с находками побеждает: её узлы приходят в emit вместе с
// ней (used != nil). Узлы текущей маскировки идут с used == nil.
func (s *Service) runCandidates(
	ctx context.Context,
	params ScanParams,
	base AWGParams,
	f Filters,
	nested bool,
	emit func(EngineEvent, *AWGParams),
) error {
	budget := adaptiveBudget(f, nested)
	if budget == 0 {
		return s.d.Runner.Run(ctx, params, func(e EngineEvent) { emit(e, nil) })
	}

	// Итоговый done отдаём один раз — от последнего прогона, но со временем
	// всего поиска; «прервано» — только по отмене снаружи, не по концу бюджета.
	started := time.Now()
	var done *EngineEvent
	run := func(ctx context.Context, p ScanParams, used *AWGParams) (bool, error) {
		found := false
		err := s.d.Runner.Run(ctx, p, func(e EngineEvent) {
			switch e.Type {
			case "done":
				done = &e
				return
			case "hit":
				found = true
			}
			if used != nil {
				a := *used
				emit(e, &a)
			} else {
				emit(e, nil)
			}
		})
		return found, err
	}
	finish := func(err error) error {
		if done != nil {
			done.Aborted = ctx.Err() != nil
			done.ElapsedMs = int(time.Since(started).Milliseconds())
			emit(*done, nil)
		}
		return err
	}

	found, err := run(ctx, params, nil)
	if found || err != nil || ctx.Err() != nil {
		return finish(err)
	}

	budgetCtx, cancel := context.WithTimeout(ctx, budget)
	defer cancel()
	deadline, _ := budgetCtx.Deadline()
	r := newFindJunkRand()
	jcs := junkCounts(r)
	for i, c := range adaptiveCandidates {
		remMs := int(time.Until(deadline).Milliseconds())
		if remMs < 100 {
			break
		}
		opts := signature.GenerateOptions{}
		if pool, ok := signature.PresetDomains(c.hostPreset); c.hostPreset != "" && ok && len(pool) > 0 {
			opts.Domain = pool[r.Intn(len(pool))]
		}
		cand, _, _, err := generateJunkCandidate(r, jcs[i%len(jcs)], c.profile, opts, c.hostPreset, "")
		if err != nil {
			return finish(err)
		}
		cand = preserveAWG3Flags(cand, base)
		sig, err := signatureHex(cand)
		if err != nil {
			return finish(err)
		}
		p := params
		p.AWG = EngineAWG{Jc: cand.Jc, Jmin: cand.Jmin, Jmax: cand.Jmax, I: sig}
		// Не дробим остаток на отрезки короче одной проверки узла на стойкость.
		p.DeadlineMs = max(remMs/(len(adaptiveCandidates)-i), min(remMs, adaptiveMinTrialMs))
		p.MaxCandidates = max(adaptiveMinCandidates, p.DeadlineMs*adaptiveCandidatesPerSec/1000)
		if params.MaxCandidates > 0 {
			p.MaxCandidates = min(p.MaxCandidates, params.MaxCandidates)
		}
		found, err := run(budgetCtx, p, &cand)
		if found {
			return finish(nil)
		}
		if err != nil {
			if budgetCtx.Err() != nil && ctx.Err() == nil {
				break // бюджет кончился — это не ошибка, просто ничего не нашли
			}
			return finish(err)
		}
	}
	return finish(nil)
}
