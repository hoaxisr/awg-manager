package warpscout

import (
	"context"
	"errors"
	"sync"
	"testing"
	"time"
)

// scriptRunner отвечает по номеру вызова: находками из hitsAt, ошибкой из
// errAt, либо ждёт отмены контекста (block), как зависший сканер.
type scriptRunner struct {
	mu     sync.Mutex
	calls  []ScanParams
	hitsAt map[int]bool
	errAt  map[int]error
	block  bool
}

func (r *scriptRunner) Available() (string, bool) { return "/fake", true }

func (r *scriptRunner) Run(ctx context.Context, p ScanParams, on func(EngineEvent)) error {
	r.mu.Lock()
	n := len(r.calls)
	r.calls = append(r.calls, p)
	r.mu.Unlock()
	on(EngineEvent{Type: "start", Total: 10})
	if err := r.errAt[n]; err != nil {
		return err
	}
	if r.hitsAt[n] {
		on(EngineEvent{Type: "hit", Endpoint: "162.159.192.7:2408", PingMs: 30, Colo: "HEL", Loc: "FI", Warp: "on"})
	} else if r.block {
		<-ctx.Done()
		// Настоящий сканер на SIGTERM печатает done с aborted и выходит.
		on(EngineEvent{Type: "done", Scanned: 3, Aborted: true})
		return ctx.Err()
	}
	on(EngineEvent{Type: "done", Scanned: 10})
	return nil
}

type adaptiveRun struct {
	hits  []*AWGParams
	dones int
	done  EngineEvent
	err   error
}

func runAdaptive(t *testing.T, s *Service, ctx context.Context, f Filters, nested bool) adaptiveRun {
	t.Helper()
	var out adaptiveRun
	out.err = s.runCandidates(ctx, ScanParams{MaxHits: 3, DeadlineMs: 120000, MaxCandidates: 1500}, s.awgForUse(), f, nested, func(e EngineEvent, a *AWGParams) {
		switch e.Type {
		case "hit":
			out.hits = append(out.hits, a)
		case "done":
			out.dones++
			out.done = e
		}
	})
	return out
}

var adaptiveOn = Filters{Protocol: ProtocolAWG, Adaptive: true}

func TestAdaptive_OffWGOrNested_SingleRunWithCurrentMask(t *testing.T) {
	for _, tc := range []struct {
		name   string
		f      Filters
		nested bool
	}{
		{"off", Filters{Protocol: ProtocolAWG}, false},
		{"wireguard", Filters{Protocol: ProtocolWG, Adaptive: true}, false},
		{"nested", adaptiveOn, true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			s, _, _, _ := newTestService(t)
			r := &scriptRunner{}
			s.d.Runner = r
			got := runAdaptive(t, s, context.Background(), tc.f, tc.nested)
			if got.err != nil || len(r.calls) != 1 || got.dones != 1 {
				t.Fatalf("err=%v calls=%d dones=%d", got.err, len(r.calls), got.dones)
			}
			if adaptiveBudget(tc.f, tc.nested) != 0 {
				t.Fatal("budget must be zero when nothing is searched")
			}
		})
	}
}

func TestAdaptive_CurrentMaskWorks_NoAlternatives(t *testing.T) {
	s, _, _, _ := newTestService(t)
	r := &scriptRunner{hitsAt: map[int]bool{0: true}}
	s.d.Runner = r
	got := runAdaptive(t, s, context.Background(), adaptiveOn, false)
	if got.err != nil || len(r.calls) != 1 || len(got.hits) != 1 || got.hits[0] != nil || got.dones != 1 {
		t.Fatalf("err=%v calls=%d hits=%v dones=%d", got.err, len(r.calls), got.hits, got.dones)
	}
	if r.calls[0].DeadlineMs != 120000 || r.calls[0].MaxHits != 3 || r.calls[0].MaxCandidates != 1500 {
		t.Fatalf("current-mask pass must keep normal scan params: %+v", r.calls[0])
	}
}

func TestAdaptive_CurrentMaskBlocked_FirstWorkingAlternativeWins(t *testing.T) {
	s, _, _, _ := newTestService(t)
	cfg := s.d.Store.Config()
	cfg.AWG.TimingJitter, cfg.AWG.ContentPadding, cfg.AWG.RandomTrailers, cfg.AWG.DisableCookies = true, "10-100", true, true
	if err := s.d.Store.SetAWG(cfg.AWG); err != nil {
		t.Fatal(err)
	}
	r := &scriptRunner{hitsAt: map[int]bool{2: true}} // 0 — текущая, 1 — ru_whitelist, 2 — quic default
	s.d.Runner = r
	got := runAdaptive(t, s, context.Background(), adaptiveOn, false)
	if got.err != nil || len(r.calls) != 3 || len(got.hits) != 1 || got.dones != 1 {
		t.Fatalf("err=%v calls=%d hits=%d dones=%d", got.err, len(r.calls), len(got.hits), got.dones)
	}
	won := got.hits[0]
	if won == nil || won.SignatureProfile != "quic_initial" || won.SignatureHostPreset != "" || won.GeneratedDomain == "" {
		t.Fatalf("hit must carry the mask that found it: %+v", won)
	}
	if !won.TimingJitter || won.ContentPadding != "10-100" || !won.RandomTrailers || !won.DisableCookies {
		t.Fatalf("AWG 3.x flags of the current mask lost: %+v", won)
	}
	sig, err := signatureHex(*won)
	if err != nil {
		t.Fatal(err)
	}
	if p := r.calls[2]; p.AWG.I != sig || p.AWG.Jc != won.Jc || p.AWG.Jmin != won.Jmin || p.AWG.Jmax != won.Jmax {
		t.Fatalf("scanner tested %+v, but hit reports %+v", p.AWG, won)
	}
	if r.calls[1].AWG.I == r.calls[0].AWG.I || r.calls[2].AWG.I == r.calls[1].AWG.I {
		t.Fatal("alternatives must differ from each other and from the current mask")
	}
}

func TestAdaptive_AllBlocked_TriesEveryProfileWithinBudget(t *testing.T) {
	s, _, _, _ := newTestService(t)
	r := &scriptRunner{}
	s.d.Runner = r
	err := s.runCandidates(context.Background(), ScanParams{DeadlineMs: 120000, MaxCandidates: 1500}, s.awgForUse(), adaptiveOn, false, func(EngineEvent, *AWGParams) {})
	if err != nil || len(r.calls) != 1+len(adaptiveCandidates) {
		t.Fatalf("err=%v calls=%d", err, len(r.calls))
	}
	budgetMs := int(adaptiveBudget(adaptiveOn, false) / time.Millisecond)
	// Подменный раннер отвечает мгновенно, поэтому остаток почти не тает:
	// проверяем долю первого прогона и потолок каждого. Общий потолок держит budgetCtx.
	if first := r.calls[1].DeadlineMs; first > budgetMs/len(adaptiveCandidates) || first < budgetMs/len(adaptiveCandidates)-500 {
		t.Fatalf("first alternative must get 1/%d of budget %d ms, got %d", len(adaptiveCandidates), budgetMs, first)
	}
	seen := map[[5]string]bool{}
	for _, p := range r.calls[1:] {
		if p.DeadlineMs > budgetMs {
			t.Fatalf("alternative deadline %d exceeds budget %d", p.DeadlineMs, budgetMs)
		}
		// Сканер отдаёт узлы только в хвосте списка: список должен пройти за срок.
		if limit := max(adaptiveMinCandidates, p.DeadlineMs*adaptiveCandidatesPerSec/1000); p.MaxCandidates > limit {
			t.Fatalf("alternative gets %d candidates for %d ms, at most %d fit", p.MaxCandidates, p.DeadlineMs, limit)
		}
		seen[p.AWG.I] = true
	}
	if len(seen) != len(adaptiveCandidates) {
		t.Fatalf("expected %d distinct masks, got %d", len(adaptiveCandidates), len(seen))
	}
	checkJunkCounts(t, r.calls[1:])
}

func TestAdaptive_BudgetExpiry_StopsWithoutError(t *testing.T) {
	old := adaptiveSecond
	adaptiveSecond = 5 * time.Millisecond // бюджет 30 «секунд» = 150 мс
	t.Cleanup(func() { adaptiveSecond = old })
	s, _, _, _ := newTestService(t)
	// Текущая маскировка без находок завершается сама, альтернативы висят до конца бюджета.
	r := &blockAfterFirst{scriptRunner: &scriptRunner{}}
	s.d.Runner = r
	start := time.Now()
	got := runAdaptive(t, s, context.Background(), adaptiveOn, false)
	if got.err != nil || len(got.hits) != 0 || got.dones != 1 || len(r.calls) < 2 || got.done.Aborted {
		t.Fatalf("budget expiry is not an error nor an abort: err=%v hits=%d dones=%d calls=%d done=%+v", got.err, len(got.hits), got.dones, len(r.calls), got.done)
	}
	if el := time.Since(start); el > 2*time.Second {
		t.Fatalf("search ran past its budget: %v", el)
	}
}

// blockAfterFirst: первый прогон (текущая маскировка) пуст и завершается,
// остальные висят до отмены контекста.
type blockAfterFirst struct{ *scriptRunner }

func (b *blockAfterFirst) Run(ctx context.Context, p ScanParams, on func(EngineEvent)) error {
	b.mu.Lock()
	b.block = len(b.calls) > 0
	b.mu.Unlock()
	return b.scriptRunner.Run(ctx, p, on)
}

func TestAdaptive_EngineErrorOnCurrentMask_NoAlternatives(t *testing.T) {
	s, _, _, _ := newTestService(t)
	r := &scriptRunner{errAt: map[int]error{0: errors.New("engine crashed")}}
	s.d.Runner = r
	got := runAdaptive(t, s, context.Background(), adaptiveOn, false)
	if got.err == nil || len(r.calls) != 1 {
		t.Fatalf("err=%v calls=%d", got.err, len(r.calls))
	}
}

func TestAdaptive_ParentCancel_StopsSearch(t *testing.T) {
	s, _, _, _ := newTestService(t)
	ctx, cancel := context.WithCancel(context.Background())
	r := &blockAfterFirst{scriptRunner: &scriptRunner{}}
	s.d.Runner = r
	go func() {
		for {
			r.mu.Lock()
			n := len(r.calls)
			r.mu.Unlock()
			if n >= 2 {
				cancel()
				return
			}
			time.Sleep(time.Millisecond)
		}
	}()
	got := runAdaptive(t, s, ctx, adaptiveOn, false)
	if !errors.Is(got.err, context.Canceled) || len(r.calls) != 2 {
		t.Fatalf("err=%v calls=%d", got.err, len(r.calls))
	}
}

func TestNormalizeFiltersAdaptiveBounds(t *testing.T) {
	for _, tc := range []struct {
		in   Filters
		want int
	}{
		{Filters{Adaptive: true}, adaptiveSearchDefaultSec},
		{Filters{Adaptive: true, SearchSeconds: 1}, adaptiveSearchMinSec},
		{Filters{Adaptive: true, SearchSeconds: 999}, adaptiveSearchMaxSec},
		{Filters{Adaptive: false, SearchSeconds: 50}, 0},
		{Filters{Protocol: ProtocolWG, Adaptive: true, SearchSeconds: 50}, 0},
	} {
		if got := normalizeFilters(tc.in).SearchSeconds; got != tc.want {
			t.Fatalf("%+v: got %d want %d", tc.in, got, tc.want)
		}
	}
}

func TestSwap_Adaptive_AppliesWinningMask(t *testing.T) {
	s, _, tunnels, _ := newTestService(t)
	r := &scriptRunner{hitsAt: map[int]bool{1: true}} // текущая пуста, ru_whitelist находит
	s.d.Runner = r
	p := testProfile()
	p.Filters.Adaptive = true
	s.swap(context.Background(), p, tunnels.refs[key(TargetNative, "awg10")], "test", &watcherState{})
	tunnels.mu.Lock()
	defer tunnels.mu.Unlock()
	if len(tunnels.swapOpts) != 1 || tunnels.swapOpts[0].AWG.SignatureHostPreset != "ru_whitelist" {
		t.Fatalf("swap must apply the mask that found the endpoint: %+v", tunnels.swapOpts)
	}
}

func TestStartScan_Adaptive_HitCarriesMask(t *testing.T) {
	s, _, _, _ := newTestService(t)
	r := &scriptRunner{hitsAt: map[int]bool{1: true}}
	s.d.Runner = r
	if err := s.StartScan(ScanRequest{Filters: Filters{Protocol: ProtocolAWG, Adaptive: true}, MaxHits: 3}); err != nil {
		t.Fatal(err)
	}
	deadline := time.Now().Add(3 * time.Second)
	for s.ScanSnapshot().Running && time.Now().Before(deadline) {
		time.Sleep(5 * time.Millisecond)
	}
	snap := s.ScanSnapshot()
	if snap.Running || snap.Error != "" || len(snap.Hits) != 1 || snap.Hits[0].AWG == nil ||
		snap.Hits[0].AWG.SignatureHostPreset != "ru_whitelist" {
		t.Fatalf("unexpected snapshot: %+v", snap)
	}
	st := s.State()
	st.Scan.Hits[0].AWG.Jc = 99
	if s.ScanSnapshot().Hits[0].AWG.Jc == 99 {
		t.Fatal("State() aliases Hit.AWG")
	}
}
